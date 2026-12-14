use std::convert::Infallible;
use std::time::Instant;
use tracing::Instrument;

use axum::extract::{Path, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::Json;
use futures_util::Stream;
use serde_json::json;

use crate::error::{AppError, AppResult};
use crate::llm::{self, SavedKey};
use crate::models::{
    ExportRequest, ExportResponse, ProviderInfo, ProviderKeyUpdate, ProviderTestRequest,
    ProviderTestResult, SummarizeRequest, SummarizeResponse,
};
use crate::state::AppState;
use crate::summarize::SummaryProgress;
use crate::{export, summarize};

fn provider_info(p: &llm::Provider, saved: Option<&SavedKey>) -> ProviderInfo {
    ProviderInfo {
        id: p.id.to_string(),
        name: p.name.to_string(),
        models: p.models.iter().map(|m| m.to_string()).collect(),
        default_model: p.default_model.to_string(),
        needs_key: p.needs_key,
        default_api_base: p.default_api_base.map(str::to_string),
        has_key: saved.map(|s| !s.api_key.is_empty()).unwrap_or(false),
        has_custom_base: saved.map(|s| !s.api_base.is_empty()).unwrap_or(false),
        saved_model: saved
            .map(|s| s.default_model.clone())
            .filter(|m| !m.is_empty()),
    }
}

pub async fn list_providers(State(state): State<AppState>) -> AppResult<Json<Vec<ProviderInfo>>> {
    state.with_db(|conn| {
        let saved = llm::list_keys(conn)?;
        Ok(Json(
            llm::REGISTRY
                .iter()
                .map(|p| provider_info(p, saved.get(p.id)))
                .collect(),
        ))
    })
}

pub async fn put_provider(
    State(state): State<AppState>,
    Path(provider_id): Path<String>,
    Json(req): Json<ProviderKeyUpdate>,
) -> AppResult<Json<ProviderInfo>> {
    let p = llm::get(&provider_id)
        .ok_or_else(|| AppError::NotFound(format!("Unknown provider: {provider_id}")))?;
    state.with_db(|conn| {
        // Partial update: a null field keeps its saved value (the settings
        // modal leaves key/base blank unless the user retypes them).
        let prev = llm::get_key(conn, &provider_id)?.unwrap_or_default();
        llm::upsert_key(
            conn,
            &provider_id,
            req.api_key.as_deref().unwrap_or(&prev.api_key),
            req.api_base.as_deref().unwrap_or(&prev.api_base),
            req.default_model.as_deref().unwrap_or(&prev.default_model),
        )?;
        let saved = llm::get_key(conn, &provider_id)?;
        Ok(Json(provider_info(p, saved.as_ref())))
    })
}

// Test/ping/models must target exactly what generation will target — same
// resolution (saved key/base, config fallbacks) as summarize and the Keeper.
fn resolve_target(state: &AppState, opts: llm::ResolveOpts<'_>) -> AppResult<llm::Resolved> {
    state.with_db(|conn| {
        let cfg = crate::config::get_config_map(conn)?;
        llm::resolve_with(conn, &cfg, opts)
    })
}

/// Target for endpoint-only calls (ping, model list, pull): no model needed.
fn resolve_endpoint(state: &AppState, provider_id: &str) -> AppResult<llm::Resolved> {
    resolve_target(
        state,
        llm::ResolveOpts {
            provider: Some(provider_id),
            model_optional: true,
            ..Default::default()
        },
    )
}

pub async fn test_provider(
    State(state): State<AppState>,
    Path(provider_id): Path<String>,
    Json(req): Json<ProviderTestRequest>,
) -> AppResult<Json<ProviderTestResult>> {
    let p = llm::get(&provider_id)
        .ok_or_else(|| AppError::NotFound(format!("Unknown provider: {provider_id}")))?;
    // Test what the dialog currently shows, saved or not.
    let opts = llm::ResolveOpts {
        provider: Some(&provider_id),
        model: req.model.as_deref(),
        api_base: req.api_base.as_deref(),
        api_key: req.api_key.as_deref(),
        model_optional: false,
    };
    let resolved = match resolve_target(&state, opts) {
        Ok(r) => r,
        Err(e) => {
            return Ok(Json(ProviderTestResult {
                ok: false,
                latency_ms: 0,
                error: Some(e.to_string()),
            }))
        }
    };

    let start = Instant::now();
    let result = llm::chat(
        &llm::ChatRequest {
            provider: &provider_id,
            transport: p.transport,
            api_base: &resolved.api_base,
            api_key: &resolved.api_key,
            model: &resolved.model,
            prompt: "Hi",
            timeout_secs: 15,
            num_ctx_max: None,
            // A reachability probe must answer now, not wait out a rate limit.
            retries: 0,
        },
        false,
    )
    .await;
    let latency_ms = start.elapsed().as_millis() as i64;
    Ok(Json(match result {
        Ok(_) => ProviderTestResult {
            ok: true,
            latency_ms,
            error: None,
        },
        Err(e) => ProviderTestResult {
            ok: false,
            latency_ms,
            error: Some(llm::friendly_llm_error(&e.0)),
        },
    }))
}

/// Cheap reachability check used by the sidebar status badge. Unlike
/// `test_provider` it does not generate (no model load) — for Ollama it just
/// lists tags; for keyed providers it returns ok and relies on the key check.
pub async fn ping_provider(
    State(state): State<AppState>,
    Path(provider_id): Path<String>,
) -> AppResult<Json<ProviderTestResult>> {
    let p = llm::get(&provider_id)
        .ok_or_else(|| AppError::NotFound(format!("Unknown provider: {provider_id}")))?;
    let resolved = match resolve_endpoint(&state, &provider_id) {
        Ok(r) => r,
        Err(e) => {
            return Ok(Json(ProviderTestResult {
                ok: false,
                latency_ms: 0,
                error: Some(e.to_string()),
            }))
        }
    };
    let result = llm::ping(
        &provider_id,
        p.transport,
        &resolved.api_base,
        &resolved.api_key,
        4,
    )
    .await;
    Ok(Json(match result {
        Ok(()) => ProviderTestResult {
            ok: true,
            latency_ms: 0,
            error: None,
        },
        Err(e) => ProviderTestResult {
            ok: false,
            latency_ms: 0,
            error: Some(llm::friendly_llm_error(&e.0)),
        },
    }))
}

/// Live model list (Ollama `/api/tags`); empty for other transports.
/// `reachable: false` + `error` tell "daemon down" apart from "nothing pulled",
/// which an empty `models` alone cannot.
pub async fn list_provider_models(
    State(state): State<AppState>,
    Path(provider_id): Path<String>,
) -> AppResult<Json<serde_json::Value>> {
    let p = llm::get(&provider_id)
        .ok_or_else(|| AppError::NotFound(format!("Unknown provider: {provider_id}")))?;
    let resolved = match resolve_endpoint(&state, &provider_id) {
        Ok(r) => r,
        Err(e) => {
            return Ok(Json(
                json!({ "models": [], "reachable": false, "error": e.to_string() }),
            ))
        }
    };
    let listed = llm::list_models(
        &provider_id,
        p.transport,
        &resolved.api_base,
        &resolved.api_key,
        4,
    )
    .await;
    Ok(Json(match listed {
        Ok(models) => json!({ "models": models, "reachable": true }),
        Err(e) => json!({
            "models": [],
            "reachable": false,
            "error": llm::friendly_llm_error(&e.0),
        }),
    }))
}

#[derive(serde::Deserialize)]
pub struct PullModelRequest {
    pub model: String,
}

/// Kick off an Ollama model pull in the background; progress is polled via
/// `pull_status`. Only Ollama exposes a pull endpoint.
pub async fn pull_provider_model(
    State(state): State<AppState>,
    Path(provider_id): Path<String>,
    Json(req): Json<PullModelRequest>,
) -> AppResult<Json<serde_json::Value>> {
    if provider_id != "ollama" {
        return Err(AppError::BadRequest(
            "Only Ollama supports pulling models".into(),
        ));
    }
    let resolved = resolve_endpoint(&state, &provider_id)?;
    let model = req.model.trim().to_string();
    if model.is_empty() {
        return Err(AppError::BadRequest("Model name required".into()));
    }
    crate::state::ModelProgress::set(&state.llm_pull_progress, "pulling", 0, 0);
    let progress = state.llm_pull_progress.clone();
    tokio::spawn(
        async move {
            if let Err(e) = llm::pull_model(&resolved.api_base, &model, &progress).await {
                tracing::warn!("ollama pull of {model} failed: {}", e.0);
            }
        }
        .in_current_span(),
    );
    Ok(Json(json!({ "started": true })))
}

/// Progress of an in-flight (or last) Ollama model pull. Same shape as
/// `GET /model-status`, polled the same way by the frontend.
pub async fn pull_status(
    State(state): State<AppState>,
    Path(_provider_id): Path<String>,
) -> Json<crate::state::ModelProgress> {
    let p = state
        .llm_pull_progress
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    Json(p)
}

pub async fn summarize(
    State(state): State<AppState>,
    Json(req): Json<SummarizeRequest>,
) -> AppResult<Json<SummarizeResponse>> {
    Ok(Json(summarize::summarize_session(&state, &req).await?))
}

/// Streaming summarize over Server-Sent Events. Typed `data:` frames:
///   {stage:"reading"}                          prefill / waiting on first token
///   {stage:"writing", token:"…"}               one prose chunk
///   {stage:"metadata"}                          summary done, tag extraction running
///   {stage:"done", summary, metadata, …}        authoritative + already persisted
///   {stage:"error", message}                    failure mid-run
/// The done payload matches the blocking `/summarize` response; the frontend
/// swaps its live-built text for it (and gains the parsed metadata/tags).
pub async fn summarize_stream(
    State(state): State<AppState>,
    Json(req): Json<SummarizeRequest>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
    tokio::spawn(
        async move {
            let send = |val: serde_json::Value| {
                let ev = Event::default()
                    .json_data(&val)
                    .unwrap_or_else(|_| Event::default());
                let _ = tx.send(ev);
            };
            let result = summarize::summarize_session_streamed(&state, &req, |p| match p {
                SummaryProgress::Reading => send(json!({ "stage": "reading" })),
                SummaryProgress::Token(t) => send(json!({ "stage": "writing", "token": t })),
                SummaryProgress::Metadata => send(json!({ "stage": "metadata" })),
            })
            .await;
            match result {
                Ok(r) => send(json!({
                    "stage": "done",
                    "summary": r.summary,
                    "metadata": r.metadata,
                    "provider": r.provider,
                    "model": r.model,
                })),
                Err(e) => send(json!({ "stage": "error", "message": e.to_string() })),
            }
        }
        .in_current_span(),
    );

    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|ev| (Ok(ev), rx))
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

pub async fn export_notes(
    State(state): State<AppState>,
    Json(req): Json<ExportRequest>,
) -> AppResult<Json<ExportResponse>> {
    Ok(Json(export::export_session(&state, &req)?))
}
