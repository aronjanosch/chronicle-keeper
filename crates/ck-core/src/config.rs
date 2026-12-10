use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::paths::default_output_root;

/// Config keys persisted in the `config` table. Kept identical to the Python
/// backend so the existing frontend's settings screen works unchanged. Some
/// keys (`litellm_*`, `whisperx_model`) are legacy names retained for contract
/// compatibility.
fn default_config() -> Vec<(&'static str, String)> {
    vec![
        (
            "output_root",
            default_output_root().to_string_lossy().into_owned(),
        ),
        ("transcription_provider", "auto".into()),
        ("summary_provider", "ollama".into()),
        ("ollama_base_url", "http://localhost:11434".into()),
        // Legacy key, not read for model resolution (the provider registry and
        // the saved provider key decide); kept in step with the registry default.
        ("ollama_model", "gemma4:e2b".into()),
        ("ollama_timeout_seconds", "600".into()),
        // Ollama defaults num_ctx to 2048 and silently truncates longer prompts;
        // we auto-size the window per request and clamp it to this VRAM ceiling.
        ("ollama_num_ctx_max", "65536".into()),
        ("litellm_model", "gemini/gemini-2.5-flash".into()),
        ("litellm_api_key", "".into()),
        ("litellm_api_base", "".into()),
        ("litellm_timeout_seconds", "120".into()),
        // Extra attempts after a transient provider failure (429 rate limit,
        // overload). The provider's own retry interval sets the wait; 0 = fail fast.
        ("llm_retry_attempts", "3".into()),
        ("default_language", "en".into()),
        ("whisperx_model", "nemo-parakeet-tdt-0.6b-v3".into()),
        ("transcription_accelerator", "auto".into()),
        // Which on-device model runs (see asr_models). Distinct from the legacy
        // `whisperx_model` key above, which the frontend never reads.
        (
            "transcription_model",
            crate::asr_models::DEFAULT_MODEL_ID.into(),
        ),
        // Model used when `transcription_provider` names a cloud endpoint; kept
        // separate so switching engines back and forth doesn't clobber either.
        ("transcription_cloud_model", "".into()),
        // Stall watchdog, not a wall-clock cap: cancel a transcription only
        // after this many seconds without progress.
        ("transcription_timeout_seconds", "600".into()),
        ("current_campaign_id", "".into()),
        // Phase 26 capability toggles — see docs/internal/keeper-tool-toggles-spec.md.
        // Toggle = model never sees the tool (prompt size + hard guarantee); distinct
        // from per-call ask-first gating, which stays on regardless.
        ("keeper_tools_web", "false".into()),
        ("keeper_tools_foundry", "true".into()),
        ("keeper_tools_shell", "true".into()),
    ]
}

/// Native transcription provider id (replaces the old mlx-audio/onnx-asr split).
pub const NATIVE_TRANSCRIPTION_PROVIDER: &str = "sherpa";

/// Hardware backends accepted for `transcription_accelerator`. `auto` is the
/// default and picks the best provider for the host OS (see
/// [`resolve_accelerator`]); the explicit values are opt-in overrides and only
/// effective if the bundled onnxruntime was built with that execution provider
/// — otherwise the engine falls back to CPU at recognizer-create time (see
/// `transcription::mod`).
pub const ACCELERATORS: [&str; 5] = ["auto", "cpu", "coreml", "cuda", "directml"];

pub fn resolve_transcription_provider(pref: &str) -> String {
    match pref.trim() {
        "" | "auto" => NATIVE_TRANSCRIPTION_PROVIDER.to_string(),
        other => other.to_string(),
    }
}

/// Resolve `transcription_accelerator` into a concrete onnxruntime execution
/// provider. `auto` (and empty/unknown) maps to the best provider for the host
/// OS; explicit values pass through. The engine still degrades to CPU at
/// recognizer-create time if the linked onnxruntime lacks the chosen provider.
pub fn resolve_accelerator(pref: &str) -> &'static str {
    match pref.trim() {
        "cpu" => "cpu",
        "coreml" => "coreml",
        "cuda" => "cuda",
        "directml" => "directml",
        // "auto" + anything unexpected: pick per-OS. macOS keeps CPU — CoreML is
        // measurably slower than CPU for transducer ASR and ships int8-only.
        // Windows → DirectML (all DX12 GPUs). Linux → CUDA (NVIDIA). Each falls
        // back to CPU if that provider isn't in the linked onnxruntime.
        _ => {
            if cfg!(target_os = "windows") {
                "directml"
            } else if cfg!(target_os = "linux") {
                "cuda"
            } else {
                "cpu"
            }
        }
    }
}

/// Response for GET/PUT /config — mirrors the Python `ConfigResponse`.
#[derive(Debug, Serialize)]
pub struct ConfigResponse {
    pub output_root: String,
    pub summary_provider: String,
    pub ollama_base_url: String,
    pub ollama_model: String,
    pub ollama_timeout_seconds: i64,
    pub litellm_model: String,
    pub litellm_api_base: String,
    pub litellm_timeout_seconds: i64,
    pub llm_retry_attempts: i64,
    pub default_language: String,
    pub whisperx_model: String,
    pub transcription_provider: String,
    pub transcription_provider_effective: String,
    pub transcription_accelerator: String,
    pub transcription_model: String,
    pub transcription_cloud_model: String,
    /// Stall watchdog (seconds): a transcription is cancelled only after this
    /// long without progress — not a wall-clock cap.
    pub transcription_timeout_seconds: i64,
    pub has_litellm_key: bool,
    pub keeper_tools_web: bool,
    pub keeper_tools_foundry: bool,
    pub keeper_tools_shell: bool,
}

/// Partial update payload — mirrors the Python `UpdateConfigRequest`.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateConfigRequest {
    pub output_root: Option<String>,
    pub summary_provider: Option<String>,
    pub ollama_base_url: Option<String>,
    pub ollama_model: Option<String>,
    pub ollama_timeout_seconds: Option<i64>,
    pub litellm_model: Option<String>,
    pub litellm_api_key: Option<String>,
    pub litellm_api_base: Option<String>,
    pub litellm_timeout_seconds: Option<i64>,
    pub llm_retry_attempts: Option<i64>,
    pub default_language: Option<String>,
    pub whisperx_model: Option<String>,
    pub transcription_provider: Option<String>,
    pub transcription_accelerator: Option<String>,
    pub transcription_model: Option<String>,
    pub transcription_cloud_model: Option<String>,
    pub transcription_timeout_seconds: Option<i64>,
    pub keeper_tools_web: Option<bool>,
    pub keeper_tools_foundry: Option<bool>,
    pub keeper_tools_shell: Option<bool>,
}

fn ensure_defaults(conn: &Connection) -> AppResult<()> {
    for (key, value) in default_config() {
        conn.execute(
            "INSERT OR IGNORE INTO config (key, value) VALUES (?1, ?2)",
            (key, value),
        )?;
    }
    Ok(())
}

pub fn get_config_map(conn: &Connection) -> AppResult<HashMap<String, String>> {
    ensure_defaults(conn)?;
    let mut stmt = conn.prepare("SELECT key, value FROM config")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut map = HashMap::new();
    for row in rows {
        let (k, v) = row?;
        map.insert(k, v);
    }
    Ok(map)
}

/// Read a single config value by key (None if unset/empty).
pub fn get_value(conn: &Connection, key: &str) -> AppResult<Option<String>> {
    let v: Option<String> = conn
        .query_row("SELECT value FROM config WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(v.filter(|s| !s.is_empty()))
}

/// Upsert a single config value by key.
pub fn set_value(conn: &Connection, key: &str, value: &str) -> AppResult<()> {
    conn.execute(
        "INSERT INTO config (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        (key, value),
    )?;
    Ok(())
}

fn get_str(map: &HashMap<String, String>, key: &str) -> String {
    map.get(key).cloned().unwrap_or_default()
}

fn get_int(map: &HashMap<String, String>, key: &str) -> i64 {
    map.get(key).and_then(|v| v.parse().ok()).unwrap_or(0)
}

fn get_bool(map: &HashMap<String, String>, key: &str, default: bool) -> bool {
    map.get(key).map(|v| v == "true").unwrap_or(default)
}

/// Which optional Keeper tool groups are enabled — see
/// `docs/internal/keeper-tool-toggles-spec.md`. Toggle off means the group
/// never enters the tool registry (distinct from per-call ask-first gating,
/// which always applies regardless of this setting).
#[derive(Debug, Clone, Copy)]
pub struct KeeperToolsConfig {
    pub web: bool,
    pub foundry: bool,
    pub shell: bool,
}

pub fn keeper_tools(map: &HashMap<String, String>) -> KeeperToolsConfig {
    KeeperToolsConfig {
        web: get_bool(map, "keeper_tools_web", false),
        foundry: get_bool(map, "keeper_tools_foundry", true),
        shell: get_bool(map, "keeper_tools_shell", true),
    }
}

pub fn to_response(map: &HashMap<String, String>) -> ConfigResponse {
    let pref = get_str(map, "transcription_provider");
    ConfigResponse {
        output_root: get_str(map, "output_root"),
        summary_provider: get_str(map, "summary_provider"),
        ollama_base_url: get_str(map, "ollama_base_url"),
        ollama_model: get_str(map, "ollama_model"),
        ollama_timeout_seconds: get_int(map, "ollama_timeout_seconds"),
        litellm_model: get_str(map, "litellm_model"),
        litellm_api_base: get_str(map, "litellm_api_base"),
        litellm_timeout_seconds: get_int(map, "litellm_timeout_seconds"),
        llm_retry_attempts: map
            .get("llm_retry_attempts")
            .and_then(|v| v.parse().ok())
            .unwrap_or(3),
        default_language: get_str(map, "default_language"),
        whisperx_model: get_str(map, "whisperx_model"),
        transcription_provider_effective: resolve_transcription_provider(&pref),
        transcription_provider: pref,
        transcription_accelerator: {
            let a = get_str(map, "transcription_accelerator");
            // Empty behaves like "auto" in resolve_accelerator; report it that way.
            if a.is_empty() {
                "auto".into()
            } else {
                a
            }
        },
        transcription_model: {
            let m = get_str(map, "transcription_model");
            crate::asr_models::resolve(&m).id.to_string()
        },
        transcription_cloud_model: get_str(map, "transcription_cloud_model"),
        transcription_timeout_seconds: {
            let t = get_int(map, "transcription_timeout_seconds");
            if t > 0 {
                t
            } else {
                600
            }
        },
        has_litellm_key: !get_str(map, "litellm_api_key").is_empty(),
        keeper_tools_web: get_bool(map, "keeper_tools_web", false),
        keeper_tools_foundry: get_bool(map, "keeper_tools_foundry", true),
        keeper_tools_shell: get_bool(map, "keeper_tools_shell", true),
    }
}

pub fn apply_update(conn: &Connection, req: &UpdateConfigRequest) -> AppResult<()> {
    if let Some(v) = &req.transcription_provider {
        let v = v.trim().to_lowercase();
        let cloud = crate::asr_models::cloud_provider(&v).is_some();
        if !cloud && !matches!(v.as_str(), "auto" | NATIVE_TRANSCRIPTION_PROVIDER) {
            return Err(AppError::BadRequest(format!(
                "transcription_provider must be auto, {NATIVE_TRANSCRIPTION_PROVIDER}, or a cloud \
                 provider ({})",
                crate::asr_models::CLOUD_PROVIDERS
                    .iter()
                    .map(|p| p.id)
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
    }
    if let Some(v) = &req.transcription_model {
        let v = v.trim();
        if !v.is_empty() && crate::asr_models::find(v).is_none() {
            return Err(AppError::BadRequest(format!(
                "transcription_model must be one of: {}",
                crate::asr_models::ids().join(", ")
            )));
        }
    }
    if let Some(v) = &req.transcription_accelerator {
        let v = v.trim().to_lowercase();
        if !ACCELERATORS.contains(&v.as_str()) {
            return Err(AppError::BadRequest(format!(
                "transcription_accelerator must be one of: {}",
                ACCELERATORS.join(", ")
            )));
        }
    }
    let set = |key: &str, val: Option<String>| -> AppResult<()> {
        if let Some(v) = val {
            conn.execute(
                "INSERT INTO config (key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                (key, v),
            )?;
        }
        Ok(())
    };
    set("output_root", req.output_root.clone())?;
    set(
        "summary_provider",
        req.summary_provider
            .as_ref()
            .map(|s| s.trim().to_lowercase()),
    )?;
    set("ollama_base_url", req.ollama_base_url.clone())?;
    set("ollama_model", req.ollama_model.clone())?;
    set(
        "ollama_timeout_seconds",
        req.ollama_timeout_seconds.map(|n| n.to_string()),
    )?;
    set("litellm_model", req.litellm_model.clone())?;
    set("litellm_api_key", req.litellm_api_key.clone())?;
    set("litellm_api_base", req.litellm_api_base.clone())?;
    set(
        "litellm_timeout_seconds",
        req.litellm_timeout_seconds.map(|n| n.to_string()),
    )?;
    set(
        "llm_retry_attempts",
        req.llm_retry_attempts.map(|n| n.clamp(0, 10).to_string()),
    )?;
    set("default_language", req.default_language.clone())?;
    set("whisperx_model", req.whisperx_model.clone())?;
    set(
        "transcription_provider",
        req.transcription_provider
            .as_ref()
            .map(|s| s.trim().to_lowercase()),
    )?;
    set(
        "transcription_accelerator",
        req.transcription_accelerator
            .as_ref()
            .map(|s| s.trim().to_lowercase()),
    )?;
    set(
        "transcription_model",
        req.transcription_model
            .as_ref()
            .map(|s| s.trim().to_string()),
    )?;
    set(
        "transcription_cloud_model",
        req.transcription_cloud_model
            .as_ref()
            .map(|s| s.trim().to_string()),
    )?;
    set(
        "transcription_timeout_seconds",
        req.transcription_timeout_seconds.map(|n| n.to_string()),
    )?;
    set(
        "keeper_tools_web",
        req.keeper_tools_web.map(|b| b.to_string()),
    )?;
    set(
        "keeper_tools_foundry",
        req.keeper_tools_foundry.map(|b| b.to_string()),
    )?;
    set(
        "keeper_tools_shell",
        req.keeper_tools_shell.map(|b| b.to_string()),
    )?;
    Ok(())
}
