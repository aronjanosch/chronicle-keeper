//! Keeper agent endpoints: chat CRUD, the SSE message stream, permission
//! approve, undo, abort. SSE frames (one JSON object per `data:` line):
//!   {type:"text_delta", text}
//!   {type:"tool_start", name, args_summary, diff?}
//!   {type:"tool_result", name, summary, is_error}
//!   {type:"permission_request", request_id, name, args, diff}
//!   {type:"question", request_id, question, options}   (ask_user; reply via /answer)
//!   {type:"todos", items}
//!   {type:"turn_done"}
//!   {type:"error", message}

use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tracing::Instrument;

use axum::extract::{Path, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::Json;
use futures_util::Stream;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::agent::{
    self, attachments, brief, chats, checkpoints, memory, AskRequest, Decision, PermissionGate,
    RealLlm, TurnEvent,
};
use crate::error::{AppError, AppResult};
use crate::state::AppState;

use super::vault::world_cfg;

pub async fn list_chats(
    State(state): State<AppState>,
    Path(campaign_id): Path<String>,
) -> AppResult<Json<Value>> {
    let (root, _) = world_cfg(&state, &campaign_id)?;
    Ok(Json(json!({ "chats": chats::list_chats(&root)? })))
}

pub async fn create_chat(
    State(state): State<AppState>,
    Path(campaign_id): Path<String>,
) -> AppResult<Json<Value>> {
    let (root, _) = world_cfg(&state, &campaign_id)?;
    let meta = chats::create_chat(&root)?;
    Ok(Json(serde_json::to_value(meta).unwrap_or_default()))
}

pub async fn get_chat(
    State(state): State<AppState>,
    Path((campaign_id, chat_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let (root, _) = world_cfg(&state, &campaign_id)?;
    Ok(Json(json!({
        "events": chats::load_chat(&root, &chat_id)?,
        "undoable": checkpoints::count(&root, &chat_id),
    })))
}

pub async fn delete_chat(
    State(state): State<AppState>,
    Path((campaign_id, chat_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let (root, _) = world_cfg(&state, &campaign_id)?;
    chats::delete_chat(&root, &chat_id)?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn abort(
    State(state): State<AppState>,
    Path((_campaign_id, chat_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let aborted = {
        let runs = state.agent_runs.lock().unwrap_or_else(|e| e.into_inner());
        match runs.get(&chat_id) {
            Some(flag) => {
                flag.store(true, Ordering::Relaxed);
                true
            }
            None => false,
        }
    };
    // A run parked on a permission ask only sees the flag once the ask
    // resolves — dropping the sender resolves it as a deny.
    let mut asks = state.agent_asks.lock().unwrap_or_else(|e| e.into_inner());
    asks.retain(|_, (cid, _)| cid != &chat_id);
    drop(asks);
    let mut questions = state
        .agent_questions
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    questions.retain(|_, (cid, _)| cid != &chat_id);
    Ok(Json(json!({ "aborted": aborted })))
}

#[derive(Deserialize)]
pub struct ApproveRequest {
    pub request_id: String,
    pub decision: String,
}

pub async fn approve(
    State(state): State<AppState>,
    Path((_campaign_id, _chat_id)): Path<(String, String)>,
    Json(req): Json<ApproveRequest>,
) -> AppResult<Json<Value>> {
    let decision = match req.decision.as_str() {
        "allow_once" => Decision::AllowOnce,
        "allow_chat" => Decision::AllowChat,
        "deny" => Decision::Deny,
        other => return Err(AppError::BadRequest(format!("Unknown decision: {other}"))),
    };
    let sender = {
        let mut asks = state.agent_asks.lock().unwrap_or_else(|e| e.into_inner());
        asks.remove(&req.request_id).map(|(_, tx)| tx)
    };
    let Some(sender) = sender else {
        return Err(AppError::NotFound("No pending permission request.".into()));
    };
    let _ = sender.send(decision); // run gone = nothing to resolve
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct AnswerRequest {
    pub request_id: String,
    pub answer: String,
}

/// Resolve a parked `ask_user` with the user's answer.
pub async fn answer(
    State(state): State<AppState>,
    Path((_campaign_id, _chat_id)): Path<(String, String)>,
    Json(req): Json<AnswerRequest>,
) -> AppResult<Json<Value>> {
    let sender = {
        let mut qs = state
            .agent_questions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        qs.remove(&req.request_id).map(|(_, tx)| tx)
    };
    let Some(sender) = sender else {
        return Err(AppError::NotFound("No pending question.".into()));
    };
    let _ = sender.send(req.answer);
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct UndoRequest {
    pub scope: Option<String>,
}

pub async fn undo(
    State(state): State<AppState>,
    Path((campaign_id, chat_id)): Path<(String, String)>,
    Json(req): Json<UndoRequest>,
) -> AppResult<Json<Value>> {
    {
        let runs = state.agent_runs.lock().unwrap_or_else(|e| e.into_inner());
        if runs.contains_key(&chat_id) {
            return Err(AppError::Conflict(
                "The Keeper is working — stop it before undoing.".into(),
            ));
        }
    }
    let (root, cfg) = world_cfg(&state, &campaign_id)?;
    chats::load_chat(&root, &chat_id)?; // 404 on unknown chat
    let vault_root = cfg.codex_dir(&root);
    let all = req.scope.as_deref() == Some("all");
    let report = checkpoints::undo_report(&root, &chat_id, &vault_root, all);
    let restored = report.restored;
    for rel in &restored {
        state.note_vault_write(&vault_root, rel);
        let _ = state.with_index(&vault_root, |conn| {
            if vault_root.join(rel).is_file() {
                let _ = crate::store::index::upsert_path(conn, &vault_root, rel);
            } else {
                let _ = crate::store::index::remove_path(conn, rel);
            }
        });
    }
    Ok(Json(json!({
        "restored": restored,
        // Failed snapshots are dropped (so older undos stay reachable) and
        // reported here instead.
        "failed": report.failed,
        "remaining": checkpoints::count(&root, &chat_id),
    })))
}

pub async fn list_attachments(
    State(state): State<AppState>,
    Path((campaign_id, chat_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let (root, _) = world_cfg(&state, &campaign_id)?;
    chats::load_chat(&root, &chat_id)?;
    Ok(Json(attachments::list_json(&root, &chat_id)))
}

/// Add an attachment. A body carrying `content` is a dropped file copied into
/// the world; otherwise it is a live vault reference (`kind` = page/session/
/// transcript).
pub async fn add_attachment(
    State(state): State<AppState>,
    Path((campaign_id, chat_id)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> AppResult<Json<Value>> {
    let (root, _) = world_cfg(&state, &campaign_id)?;
    chats::load_chat(&root, &chat_id)?;
    let att = if let Some(content) = body.get("content").and_then(Value::as_str) {
        let name = body
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("attachment.txt");
        attachments::add_file(&root, &chat_id, name, content)?
    } else {
        attachments::add_ref(&root, &chat_id, &body)?
    };
    Ok(Json(serde_json::to_value(att).unwrap_or_default()))
}

pub async fn delete_attachment(
    State(state): State<AppState>,
    Path((campaign_id, chat_id, att_id)): Path<(String, String, String)>,
) -> AppResult<Json<Value>> {
    let (root, _) = world_cfg(&state, &campaign_id)?;
    chats::load_chat(&root, &chat_id)?; // validates the chat id (traversal guard)
    attachments::remove(&root, &chat_id, &att_id)?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn list_memory(
    State(state): State<AppState>,
    Path(campaign_id): Path<String>,
) -> AppResult<Json<Value>> {
    let (root, _) = world_cfg(&state, &campaign_id)?;
    Ok(Json(memory::list_json(&root)))
}

pub async fn delete_memory(
    State(state): State<AppState>,
    Path((campaign_id, name)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let (root, _) = world_cfg(&state, &campaign_id)?;
    memory::delete_memory(&root, &name).map_err(AppError::BadRequest)?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn list_skills(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let root = agent::skills::skills_root(&state);
    Ok(Json(json!({
        "path": root.to_string_lossy(),
        "skills": agent::skills::list_json(&root),
    })))
}

/// Delete a user skill (or the override of a bundled one — which restores the
/// built-in). Authoring/editing happens through the Keeper (`save_skill` tool).
pub async fn delete_skill(
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> AppResult<Json<Value>> {
    let root = agent::skills::skills_root(&state);
    agent::skills::delete(&root, &slug).map_err(AppError::BadRequest)?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct SkillBody {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub kinds: Vec<String>,
    pub body: Option<String>,
}

fn clean_kinds(kinds: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for k in kinds {
        let k = k.trim().to_lowercase().replace([',', '[', ']'], "");
        if !k.is_empty() && !out.contains(&k) {
            out.push(k);
        }
    }
    out
}

pub async fn get_skill(
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> AppResult<Json<Value>> {
    let root = agent::skills::skills_root(&state);
    agent::skills::get_one(&root, &slug)
        .map(Json)
        .map_err(AppError::NotFound)
}

pub async fn create_skill(
    State(state): State<AppState>,
    Json(req): Json<SkillBody>,
) -> AppResult<Json<Value>> {
    let root = agent::skills::skills_root(&state);
    let slug = agent::skills::create_new(
        &root,
        &req.name,
        &req.description,
        &clean_kinds(&req.kinds),
        req.body.as_deref().filter(|b| !b.trim().is_empty()),
    )
    .map_err(AppError::BadRequest)?;
    agent::skills::get_one(&root, &slug)
        .map(Json)
        .map_err(AppError::BadRequest)
}

pub async fn update_skill(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(req): Json<SkillBody>,
) -> AppResult<Json<Value>> {
    let root = agent::skills::skills_root(&state);
    let slug = agent::skills::update(
        &root,
        &slug,
        &req.name,
        &req.description,
        &clean_kinds(&req.kinds),
        req.body.as_deref().unwrap_or(""),
    )
    .map_err(AppError::BadRequest)?;
    agent::skills::get_one(&root, &slug)
        .map(Json)
        .map_err(AppError::BadRequest)
}

pub async fn duplicate_skill(
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> AppResult<Json<Value>> {
    let root = agent::skills::skills_root(&state);
    let new = agent::skills::duplicate(&root, &slug).map_err(AppError::BadRequest)?;
    agent::skills::get_one(&root, &new)
        .map(Json)
        .map_err(AppError::BadRequest)
}

pub async fn restore_skill(
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> AppResult<Json<Value>> {
    let root = agent::skills::skills_root(&state);
    agent::skills::restore(&root, &slug).map_err(AppError::BadRequest)?;
    agent::skills::get_one(&root, &slug)
        .map(Json)
        .map_err(AppError::BadRequest)
}

#[derive(Deserialize)]
pub struct SkillEnabled {
    pub enabled: bool,
}

/// Turn a skill on or off (Settings → Keeper skills). Works for system and user
/// skills alike — an off skill stays listed but leaves the Keeper's reach.
pub async fn set_skill_enabled(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(req): Json<SkillEnabled>,
) -> AppResult<Json<Value>> {
    let root = agent::skills::skills_root(&state);
    agent::skills::set_enabled(&root, &slug, req.enabled).map_err(AppError::BadRequest)?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn get_brief(
    State(state): State<AppState>,
    Path(campaign_id): Path<String>,
) -> AppResult<Json<Value>> {
    let (root, cfg) = world_cfg(&state, &campaign_id)?;
    Ok(Json(brief::status(&root, &cfg)))
}

#[derive(Deserialize)]
pub struct BriefRequest {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
}

pub async fn run_brief(
    State(state): State<AppState>,
    Path(campaign_id): Path<String>,
    Json(req): Json<BriefRequest>,
) -> AppResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let (root, cfg) = world_cfg(&state, &campaign_id)?;
    let resolved = state.with_db(|conn| {
        let app_cfg = crate::config::get_config_map(conn)?;
        crate::llm::resolve(
            conn,
            &app_cfg,
            req.provider.as_deref(),
            req.model.as_deref(),
            req.base_url.as_deref(),
        )
    })?;
    let run = claim_run(&state, &campaign_id)?;

    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
    let st = state.clone();
    tokio::spawn(async move {
        let send = |val: Value| {
            let ev = Event::default()
                .json_data(&val)
                .unwrap_or_else(|_| Event::default());
            let _ = tx.send(ev);
        };
        let llm = RealLlm { resolved };
        let cancel = run.flag.clone();
        let result = brief::run_brief(&st, &root, &cfg, &llm, &cancel, |e| match e {
            TurnEvent::TextDelta(t) => send(json!({ "type": "text_delta", "text": t })),
            TurnEvent::ToolStart { name, args_summary, diff } => {
                send(json!({ "type": "tool_start", "name": name, "args_summary": args_summary, "diff": diff }))
            }
            TurnEvent::ToolResult { name, summary, is_error } => {
                send(json!({ "type": "tool_result", "name": name, "summary": summary, "is_error": is_error }))
            }
            TurnEvent::Notice(message) => send(json!({ "type": "notice", "message": message })),
            TurnEvent::Todos(_) | TurnEvent::Question { .. } => {}
        })
        .await;
        drop(run);
        match result {
            Ok(()) => send(json!({ "type": "turn_done" })),
            Err(e) => send(json!({ "type": "error", "message": e.to_string() })),
        }
    }.in_current_span());

    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|ev| (Ok(ev), rx))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[derive(Deserialize)]
pub struct CompactRequest {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
}

/// Summarize the chat into a compact boundary, then return the reloaded events.
/// Runs a single blocking LLM call under this chat's run slot so it can't race
/// a live turn on the same chat.
pub async fn compact_chat(
    State(state): State<AppState>,
    Path((campaign_id, chat_id)): Path<(String, String)>,
    Json(req): Json<CompactRequest>,
) -> AppResult<Json<Value>> {
    let (root, _) = world_cfg(&state, &campaign_id)?;
    chats::load_chat(&root, &chat_id)?; // 404 before we start
    let resolved = state.with_db(|conn| {
        let app_cfg = crate::config::get_config_map(conn)?;
        crate::llm::resolve(
            conn,
            &app_cfg,
            req.provider.as_deref(),
            req.model.as_deref(),
            req.base_url.as_deref(),
        )
    })?;
    let run = claim_run(&state, &chat_id)?;
    let result = agent::compact::run_compact(&root, &chat_id, &resolved).await;
    drop(run);
    let summary = result?;
    Ok(Json(json!({
        "summary": summary,
        "events": chats::load_chat(&root, &chat_id)?,
    })))
}

#[derive(Deserialize)]
pub struct MessageRequest {
    pub text: String,
    pub mode: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    #[serde(default)]
    pub images: Vec<crate::llm::agent::Image>,
    /// Editor state this turn — focused page + open tabs. Ephemeral context.
    #[serde(default)]
    pub focus: Option<agent::attachments::Focus>,
}

#[derive(Deserialize)]
pub struct ModeRequest {
    pub mode: String,
}

/// Flip the mode of this chat's in-flight turn (e.g. switching into Yolo
/// mid-run) so its very next gate check picks it up. `ok:false` when the chat
/// isn't currently running — nothing to flip; the frontend's own mode picker
/// still applies to its next message either way.
pub async fn set_mode(
    State(state): State<AppState>,
    Path((_campaign_id, chat_id)): Path<(String, String)>,
    Json(req): Json<ModeRequest>,
) -> AppResult<Json<Value>> {
    let modes = state.agent_modes.lock().unwrap_or_else(|e| e.into_inner());
    let applied = match modes.get(&chat_id) {
        Some(cell) => {
            cell.store(
                agent::Mode::parse(Some(&req.mode)).to_u8(),
                Ordering::Relaxed,
            );
            true
        }
        None => false,
    };
    Ok(Json(json!({ "ok": applied })))
}

/// Production gate: emit a `permission_request` SSE frame, park on a oneshot
/// until `/approve` resolves it (or abort drains it → deny).
struct SseGate {
    state: AppState,
    chat_id: String,
    tx: tokio::sync::mpsc::UnboundedSender<Event>,
}

impl PermissionGate for SseGate {
    async fn ask(&self, req: AskRequest) -> Decision {
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let mut asks = self
                .state
                .agent_asks
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            asks.insert(req.id.clone(), (self.chat_id.clone(), tx));
        }
        let frame = json!({
            "type": "permission_request",
            "request_id": req.id,
            "name": req.name,
            "args": req.args,
            "diff": req.diff,
        });
        let ev = Event::default()
            .json_data(&frame)
            .unwrap_or_else(|_| Event::default());
        let _ = self.tx.send(ev);
        // A closed stream (window reloaded/closed) can never deliver an
        // approval — deny instead of parking the run forever.
        tokio::select! {
            r = rx => r.unwrap_or(Decision::Deny),
            _ = self.tx.closed() => {
                let mut asks = self.state.agent_asks.lock().unwrap_or_else(|e| e.into_inner());
                asks.remove(&req.id);
                Decision::Deny
            }
        }
    }

    async fn ask_user(&self, id: String, question: String, options: Vec<String>) -> Option<String> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let mut qs = self
                .state
                .agent_questions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            qs.insert(id.clone(), (self.chat_id.clone(), tx));
        }
        let frame = json!({
            "type": "question",
            "request_id": id,
            "question": question,
            "options": options,
        });
        let ev = Event::default()
            .json_data(&frame)
            .unwrap_or_else(|_| Event::default());
        let _ = self.tx.send(ev);
        tokio::select! {
            r = rx => r.ok(),
            _ = self.tx.closed() => {
                let mut qs = self.state.agent_questions.lock().unwrap_or_else(|e| e.into_inner());
                qs.remove(&id);
                None
            }
        }
    }
}

/// Claim a run slot. Keyed by chat id for chat turns/compact (so separate
/// chats in the same world run concurrently) and by campaign id for the
/// world-level Brief (which has no chat of its own). Err(Conflict) while
/// another run already holds that key.
fn claim_run(state: &AppState, key: &str) -> AppResult<RunSlot> {
    let mut runs = state.agent_runs.lock().unwrap_or_else(|e| e.into_inner());
    if runs.contains_key(key) {
        return Err(AppError::Conflict(
            "The Keeper is already working here — wait or abort first.".into(),
        ));
    }
    let flag = Arc::new(AtomicBool::new(false));
    runs.insert(key.to_string(), flag.clone());
    Ok(RunSlot {
        state: state.clone(),
        key: key.to_string(),
        flag,
    })
}

/// A held run slot; released on drop, so a panicking run can't leave the
/// chat stuck at "already working".
struct RunSlot {
    state: AppState,
    key: String,
    flag: Arc<AtomicBool>,
}

impl Drop for RunSlot {
    fn drop(&mut self) {
        let mut runs = self
            .state
            .agent_runs
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Only release our own slot, never a newer run under the same key.
        if runs
            .get(&self.key)
            .is_some_and(|f| Arc::ptr_eq(f, &self.flag))
        {
            runs.remove(&self.key);
        }
    }
}

pub async fn send_message(
    State(state): State<AppState>,
    Path((campaign_id, chat_id)): Path<(String, String)>,
    Json(req): Json<MessageRequest>,
) -> AppResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    if req.text.trim().is_empty() && req.images.is_empty() {
        return Err(AppError::BadRequest("Empty message.".into()));
    }
    let (root, cfg) = world_cfg(&state, &campaign_id)?;
    chats::load_chat(&root, &chat_id)?; // 404 before the stream starts
    let resolved = state.with_db(|conn| {
        let app_cfg = crate::config::get_config_map(conn)?;
        crate::llm::resolve(
            conn,
            &app_cfg,
            req.provider.as_deref(),
            req.model.as_deref(),
            req.base_url.as_deref(),
        )
    })?;
    // Persist the model this turn uses so reopening the chat resumes on it, and
    // remember it as the provider's last-used for seeding new chats.
    if !resolved.model.is_empty() {
        chats::append(
            &root,
            &chat_id,
            &chats::model_event(&resolved.provider, &resolved.model),
        )?;
        let _ = state
            .with_db(|conn| crate::llm::set_last_model(conn, &resolved.provider, &resolved.model));
    }
    let run = claim_run(&state, &chat_id)?;

    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
    let st = state.clone();
    tokio::spawn(async move {
        let send = |val: Value| {
            let ev = Event::default()
                .json_data(&val)
                .unwrap_or_else(|_| Event::default());
            let _ = tx.send(ev);
        };
        let llm = RealLlm { resolved };
        let cancel = run.flag.clone();
        let gate = SseGate {
            state: st.clone(),
            chat_id: chat_id.clone(),
            tx: tx.clone(),
        };
        let turn_ctx = agent::TurnCtx {
            state: &st,
            world_root: &root,
            cfg: &cfg,
            chat_id: &chat_id,
            mode: agent::Mode::parse(req.mode.as_deref()),
            focus: req.focus.as_ref(),
        };
        let result = agent::run_turn(
            &turn_ctx,
            &req.text,
            &req.images,
            &llm,
            &gate,
            &cancel,
            |e| match e {
                TurnEvent::TextDelta(t) => send(json!({ "type": "text_delta", "text": t })),
                TurnEvent::ToolStart { name, args_summary, diff } => {
                    send(json!({ "type": "tool_start", "name": name, "args_summary": args_summary, "diff": diff }))
                }
                TurnEvent::ToolResult { name, summary, is_error } => send(json!({
                    "type": "tool_result", "name": name, "summary": summary, "is_error": is_error
                })),
                TurnEvent::Notice(message) => send(json!({ "type": "notice", "message": message })),
                TurnEvent::Todos(items) => send(json!({ "type": "todos", "items": items })),
                TurnEvent::Question { id, question, options } => send(json!({
                    "type": "question", "request_id": id, "question": question, "options": options
                })),
            },
        )
        .await;
        drop(run);
        match result {
            Ok(()) => send(json!({ "type": "turn_done" })),
            Err(e) => send(json!({ "type": "error", "message": e.to_string() })),
        }
    }.in_current_span());

    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|ev| (Ok(ev), rx))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}
