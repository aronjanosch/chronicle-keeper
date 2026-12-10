use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::models::{
    CampaignSessionInfo, CampaignUpdateRequest, CampaignsResponse, CreateCampaignRequest,
    CreateCampaignSessionRequest, NextSessionNumberResponse, RecapRequest, RecapResponse,
};
use crate::state::AppState;
use crate::store::{campaigns, sessions, tags};
use crate::summarize;

pub async fn list(State(state): State<AppState>) -> AppResult<Json<CampaignsResponse>> {
    state.with_db(|conn| {
        Ok(Json(CampaignsResponse {
            campaigns: campaigns::campaign_infos(conn)?,
            current_campaign_id: campaigns::current_campaign_id(conn)?,
        }))
    })
}

pub async fn create(
    State(state): State<AppState>,
    Json(req): Json<CreateCampaignRequest>,
) -> AppResult<Json<Value>> {
    state.with_db(|conn| {
        let campaign = campaigns::create_campaign(
            conn,
            &req.campaign_id,
            &req.name,
            req.start_session_number,
            req.vault_path.as_deref(),
            req.scaffold,
            req.adopt,
        )?;
        Ok(Json(json!({ "status": "success", "campaign": campaign })))
    })
}

/// Re-add the example world (New-World screen). 409 when it already exists.
pub async fn seed_example(State(state): State<AppState>) -> AppResult<Json<Value>> {
    state.with_db(|conn| {
        let campaign = crate::seed::seed_example(conn)?;
        Ok(Json(serde_json::to_value(campaign).unwrap()))
    })
}

pub async fn detail(
    State(state): State<AppState>,
    Path(campaign_id): Path<String>,
) -> AppResult<Json<Value>> {
    state.with_db(|conn| {
        let campaign = campaigns::get_campaign(conn, &campaign_id)?
            .ok_or_else(|| AppError::NotFound(format!("Campaign not found: {campaign_id}")))?;
        Ok(Json(serde_json::to_value(campaign).unwrap()))
    })
}

pub async fn update(
    State(state): State<AppState>,
    Path(campaign_id): Path<String>,
    Json(req): Json<CampaignUpdateRequest>,
) -> AppResult<Json<Value>> {
    state.with_db(|conn| {
        let campaign = campaigns::update_campaign(conn, &campaign_id, &req)?;
        Ok(Json(serde_json::to_value(campaign).unwrap()))
    })
}

pub async fn delete(
    State(state): State<AppState>,
    Path(campaign_id): Path<String>,
) -> AppResult<Json<Value>> {
    // Stop the watcher + drop the index connection before the folder moves to trash.
    if let Ok(root) = super::vault::vault_root(&state, &campaign_id) {
        state.evict_index(&root);
    }
    state.with_db(|conn| {
        campaigns::delete_campaign(conn, &campaign_id)?;
        Ok(Json(
            json!({ "status": "deleted", "campaign_id": campaign_id }),
        ))
    })
}

pub async fn list_sessions(
    State(state): State<AppState>,
    Path(campaign_id): Path<String>,
) -> AppResult<Json<Vec<CampaignSessionInfo>>> {
    state.with_db(|conn| Ok(Json(sessions::list_campaign_sessions(conn, &campaign_id)?)))
}

pub async fn create_session(
    State(state): State<AppState>,
    Path(campaign_id): Path<String>,
    Json(req): Json<CreateCampaignSessionRequest>,
) -> AppResult<Json<CampaignSessionInfo>> {
    state.with_db(|conn| {
        Ok(Json(sessions::create_campaign_session(
            conn,
            &campaign_id,
            req.session_number,
            req.title.as_deref(),
            req.date.as_deref(),
        )?))
    })
}

#[derive(Debug, Deserialize)]
pub struct PrologueRequest {
    #[serde(default)]
    pub text: String,
}

/// The prologue goes into the recap prompt verbatim; past this size it would
/// overrun most models' context, so ask for a condensed version instead.
const MAX_PROLOGUE_BYTES: usize = 200 * 1024;

/// Save (or clear, with empty text) the hand-written "before Chronicle Keeper" prologue.
pub async fn set_prologue(
    State(state): State<AppState>,
    Path(campaign_id): Path<String>,
    Json(req): Json<PrologueRequest>,
) -> AppResult<Json<Value>> {
    if req.text.len() > MAX_PROLOGUE_BYTES {
        return Err(AppError::BadRequest(format!(
            "That is too long for the story so far ({} KB; max {} KB). Keep the narrative here \
             and bring the rest in with Codex → Import notes with AI.",
            req.text.len() / 1024,
            MAX_PROLOGUE_BYTES / 1024,
        )));
    }
    state.with_db(|conn| campaigns::set_prologue(conn, &campaign_id, &req.text))?;
    Ok(Json(json!({ "status": "ok", "prologue": req.text.trim() })))
}

/// Generate (or regenerate) the campaign "story so far" recap. Synchronous —
/// one LLM call over the existing session summaries — then stored on the campaign.
pub async fn generate_recap(
    State(state): State<AppState>,
    Path(campaign_id): Path<String>,
    Json(req): Json<RecapRequest>,
) -> AppResult<Json<RecapResponse>> {
    Ok(Json(
        summarize::generate_recap(&state, &campaign_id, &req).await?,
    ))
}

/// Campaign tag vocabulary with usage counts (the tag-manager UI).
pub async fn list_tags(
    State(state): State<AppState>,
    Path(campaign_id): Path<String>,
) -> AppResult<Json<Value>> {
    state.with_db(|conn| {
        let tags = tags::tag_counts(conn, &campaign_id)?
            .into_iter()
            .map(|(tag, count)| json!({ "tag": tag, "count": count }))
            .collect::<Vec<_>>();
        Ok(Json(json!({ "tags": tags })))
    })
}

#[derive(Debug, Deserialize)]
pub struct RenameTagRequest {
    pub from: String,
    /// Empty target deletes the tag (merge into nothing).
    pub to: String,
}

/// Rename/merge a tag across every session in the campaign.
pub async fn rename_tag(
    State(state): State<AppState>,
    Path(campaign_id): Path<String>,
    Json(req): Json<RenameTagRequest>,
) -> AppResult<Json<Value>> {
    state.with_db(|conn| {
        let changed = tags::rename(conn, &campaign_id, &req.from, &req.to)?;
        Ok(Json(json!({ "status": "ok", "sessions_changed": changed })))
    })
}

#[derive(Debug, Deserialize)]
pub struct DeleteTagRequest {
    pub tag: String,
}

/// Drop a tag from every session in the campaign.
pub async fn delete_tag(
    State(state): State<AppState>,
    Path(campaign_id): Path<String>,
    Json(req): Json<DeleteTagRequest>,
) -> AppResult<Json<Value>> {
    state.with_db(|conn| {
        let changed = tags::delete(conn, &campaign_id, &req.tag)?;
        Ok(Json(json!({ "status": "ok", "sessions_changed": changed })))
    })
}

#[derive(Debug, Deserialize)]
pub struct NextNumberQuery {
    pub campaign_id: Option<String>,
}

pub async fn next_session_number(
    State(state): State<AppState>,
    Query(q): Query<NextNumberQuery>,
) -> AppResult<Json<NextSessionNumberResponse>> {
    state.with_db(|conn| {
        Ok(Json(NextSessionNumberResponse {
            next_session_number: campaigns::next_session_number(conn, q.campaign_id.as_deref())?,
        }))
    })
}

#[derive(Deserialize)]
pub struct ExportWorldRequest {
    #[serde(default = "default_true")]
    pub include_audio: bool,
}

fn default_true() -> bool {
    true
}

/// Zip the world folder next to it (Phase 3 "export the whole world").
pub async fn export_world(
    State(state): State<AppState>,
    Path(campaign_id): Path<String>,
    Json(req): Json<ExportWorldRequest>,
) -> AppResult<Json<Value>> {
    let root = state
        .with_db(|conn| campaigns::world_root_for_id(conn, &campaign_id))?
        .ok_or_else(|| AppError::NotFound(format!("Campaign not found: {campaign_id}")))?;
    let path =
        tokio::task::spawn_blocking(move || crate::export::export_world(&root, req.include_audio))
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("export task: {e}")))??;
    Ok(Json(json!({ "path": path })))
}
