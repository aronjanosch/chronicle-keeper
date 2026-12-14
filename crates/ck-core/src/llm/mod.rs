//! LLM provider registry + clients. Replaces the Python litellm layer with
//! native transports: Ollama (`/api/chat`), a generic OpenAI-compatible
//! `/chat/completions` client (covers openai/groq/deepseek/mistral/together/
//! perplexity/minimax + Gemini's OpenAI-compat endpoint), and Anthropic's
//! native Messages API (`/v1/messages`). Cohere is still a follow-up.

pub mod agent;

use std::collections::HashMap;
use std::time::Duration;

use chrono::Utc;
use futures_util::StreamExt;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Transport {
    Ollama,
    OpenAiCompat,
    /// Anthropic native Messages API (`/v1/messages`).
    Anthropic,
    /// Listed for parity but not yet wired (native client pending).
    Unsupported,
}

pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    pub needs_key: bool,
    pub default_api_base: Option<&'static str>,
    pub models: &'static [&'static str],
    pub default_model: &'static str,
    pub transport: Transport,
}

pub static REGISTRY: &[Provider] = &[
    Provider {
        id: "ollama",
        name: "Ollama (local)",
        needs_key: false,
        default_api_base: Some("http://localhost:11434"),
        models: &[
            "gemma4:e2b",
            "gemma4:e4b",
            "gemma4",
            "llama3.3",
            "llama3.2",
            "llama3.1",
            "mistral",
            "mixtral",
            "gemma3",
            "gemma2",
            "phi4",
            "qwen3",
            "qwen2.5",
            "deepseek-r1",
            "command-r",
        ],
        default_model: "gemma4:e2b",
        transport: Transport::Ollama,
    },
    Provider {
        id: "ollama-cloud",
        name: "Ollama Cloud",
        needs_key: true,
        default_api_base: Some("https://ollama.com"),
        // No baked-in suggestions: the cloud catalogue changes often, so the
        // model is a free-text field (type the exact id from ollama.com).
        models: &[],
        default_model: "",
        transport: Transport::Ollama,
    },
    Provider {
        id: "openai",
        name: "OpenAI",
        needs_key: true,
        default_api_base: Some("https://api.openai.com/v1"),
        // Only gpt-6-luna can call the Keeper's tools over chat/completions
        // (with reasoning_effort "none"); terra/sol/astra require the
        // Responses API for tools, so the Keeper falls back to grounded mode.
        models: &[
            "gpt-6-luna",
            "gpt-6.1-terra",
            "gpt-6.2-sol",
            "gpt-6.2-astra",
        ],
        default_model: "gpt-6-luna",
        transport: Transport::OpenAiCompat,
    },
    Provider {
        id: "anthropic",
        name: "Anthropic",
        needs_key: true,
        default_api_base: Some("https://api.anthropic.com"),
        models: &[
            "claude-sonnet-5-5",
            "claude-opus-5-5",
            "claude-haiku-5-5",
            "claude-fable-5-2",
            "claude-opus-4-8",
        ],
        default_model: "claude-sonnet-5-5",
        transport: Transport::Anthropic,
    },
    Provider {
        id: "openrouter",
        name: "OpenRouter",
        needs_key: true,
        default_api_base: Some("https://openrouter.ai/api/v1"),
        // OpenRouter proxies the entire vendor-prefixed catalogue and adds new
        // models constantly, so no baked-in list: type any id from
        // openrouter.ai/models (free-text field).
        models: &[],
        default_model: "",
        transport: Transport::OpenAiCompat,
    },
    Provider {
        id: "gemini",
        name: "Google Gemini",
        needs_key: true,
        default_api_base: Some("https://generativelanguage.googleapis.com/v1beta/openai"),
        models: &[
            "gemini-4-neon",
            "gemini-4-carbon",
            "gemini-4-hydrogen",
            "gemini-3.5-flash-lite",
        ],
        default_model: "gemini-4-neon",
        transport: Transport::OpenAiCompat,
    },
    Provider {
        id: "minimax",
        name: "MiniMax",
        needs_key: true,
        default_api_base: Some("https://api.minimax.io/v1"),
        models: &["MiniMax-M4", "MiniMax-M3.1-Flash"],
        default_model: "MiniMax-M4",
        transport: Transport::OpenAiCompat,
    },
    Provider {
        id: "groq",
        name: "Groq",
        needs_key: true,
        default_api_base: Some("https://api.groq.com/openai/v1"),
        models: &["openai/gpt-oss-120b", "openai/gpt-oss-20b"],
        default_model: "openai/gpt-oss-120b",
        transport: Transport::OpenAiCompat,
    },
    Provider {
        id: "mistral",
        name: "Mistral",
        needs_key: true,
        default_api_base: Some("https://api.mistral.ai/v1"),
        models: &["mistral-large-4-0", "mistral-small-latest"],
        default_model: "mistral-large-4-0",
        transport: Transport::OpenAiCompat,
    },
    Provider {
        id: "deepseek",
        name: "DeepSeek",
        needs_key: true,
        default_api_base: Some("https://api.deepseek.com/v1"),
        models: &["deepseek-flash", "deepseek-v4-pro"],
        default_model: "deepseek-flash",
        transport: Transport::OpenAiCompat,
    },
    Provider {
        id: "together",
        name: "Together AI",
        needs_key: true,
        default_api_base: Some("https://api.together.xyz/v1"),
        // Qwen ids on Together are passthrough models that need zero data
        // retention off and streaming, so none are suggested here.
        models: &[
            "zai-org/GLM-5.3-Flash",
            "deepseek-ai/DeepSeek-V4.1-Flash",
            "MiniMaxAI/MiniMax-M3.1-Flash",
            "zai-org/GLM-5.3",
            "moonshotai/Kimi-K3.1-Pro",
        ],
        default_model: "zai-org/GLM-5.3-Flash",
        transport: Transport::OpenAiCompat,
    },
    Provider {
        id: "perplexity",
        name: "Perplexity",
        needs_key: true,
        default_api_base: Some("https://api.perplexity.ai"),
        models: &[
            "sonar-pro",
            "sonar",
            "sonar-reasoning-pro",
            "sonar-reasoning",
        ],
        default_model: "sonar-pro",
        transport: Transport::OpenAiCompat,
    },
];

pub fn get(id: &str) -> Option<&'static Provider> {
    REGISTRY.iter().find(|p| p.id == id)
}

pub fn registry_ids() -> Vec<&'static str> {
    REGISTRY.iter().map(|p| p.id).collect()
}

// ---- provider_keys storage ----

#[derive(Default, Clone)]
pub struct SavedKey {
    pub api_key: String,
    pub api_base: String,
    pub default_model: String,
}

pub fn get_key(conn: &Connection, id: &str) -> AppResult<Option<SavedKey>> {
    let row = conn
        .query_row(
            "SELECT api_key, api_base, default_model FROM provider_keys WHERE provider_id = ?1",
            params![id],
            |r| {
                Ok(SavedKey {
                    api_key: r.get(0)?,
                    api_base: r.get(1)?,
                    default_model: r.get(2)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

pub fn upsert_key(
    conn: &Connection,
    id: &str,
    api_key: &str,
    api_base: &str,
    default_model: &str,
) -> AppResult<()> {
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO provider_keys (provider_id, api_key, api_base, default_model, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT(provider_id) DO UPDATE SET \
            api_key = excluded.api_key, api_base = excluded.api_base, \
            default_model = excluded.default_model, updated_at = excluded.updated_at",
        params![id, api_key, api_base, default_model, now],
    )?;
    Ok(())
}

/// Remember the last model used for a provider (Keeper chats seed new sessions
/// from this). Touches only `default_model`, preserving any saved key/base.
pub fn set_last_model(conn: &Connection, id: &str, model: &str) -> AppResult<()> {
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO provider_keys (provider_id, default_model, updated_at) \
         VALUES (?1, ?2, ?3) \
         ON CONFLICT(provider_id) DO UPDATE SET \
            default_model = excluded.default_model, updated_at = excluded.updated_at",
        params![id, model, now],
    )?;
    Ok(())
}

pub fn list_keys(conn: &Connection) -> AppResult<HashMap<String, SavedKey>> {
    let mut stmt =
        conn.prepare("SELECT provider_id, api_key, api_base, default_model FROM provider_keys")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            SavedKey {
                api_key: r.get(1)?,
                api_base: r.get(2)?,
                default_model: r.get(3)?,
            },
        ))
    })?;
    let mut map = HashMap::new();
    for r in rows {
        let (id, k) = r?;
        map.insert(id, k);
    }
    Ok(map)
}

// ---- provider resolution ----

/// A fully-resolved LLM target for one generation call.
pub struct Resolved {
    pub provider: String,
    pub transport: Transport,
    pub api_base: String,
    pub api_key: String,
    pub model: String,
    pub timeout: u64,
    pub needs_key: bool,
    pub num_ctx_max: Option<u32>,
    /// Extra attempts after a transient failure (rate limit / overload). 0 = fail fast.
    pub retries: u32,
}

impl Resolved {
    /// A one-shot chat request against this target. Callers only supply the prompt.
    pub fn chat_req<'a>(&'a self, prompt: &'a str) -> ChatRequest<'a> {
        ChatRequest {
            provider: &self.provider,
            transport: self.transport,
            api_base: &self.api_base,
            api_key: &self.api_key,
            model: &self.model,
            prompt,
            timeout_secs: self.timeout,
            num_ctx_max: self.num_ctx_max,
            retries: self.retries,
        }
    }
}

/// Per-call overrides for [`resolve_with`]. An empty string counts as unset.
#[derive(Default, Clone, Copy)]
pub struct ResolveOpts<'a> {
    pub provider: Option<&'a str>,
    pub model: Option<&'a str>,
    pub api_base: Option<&'a str>,
    /// A key typed but not yet saved (the provider dialog's Test button).
    pub api_key: Option<&'a str>,
    /// Endpoint-only callers (ping, model listing, pulls) never generate, so a
    /// provider without a chosen model is still a valid target for them.
    pub model_optional: bool,
}

/// Resolve provider/model/base/timeout for a call, layering per-request overrides
/// over the saved provider key over config defaults. Shared by summarization,
/// recap, and codex import so they all pick the same target the same way.
pub fn resolve(
    conn: &Connection,
    cfg: &HashMap<String, String>,
    provider_override: Option<&str>,
    model_override: Option<&str>,
    base_override: Option<&str>,
) -> AppResult<Resolved> {
    resolve_with(
        conn,
        cfg,
        ResolveOpts {
            provider: provider_override,
            model: model_override,
            api_base: base_override,
            ..Default::default()
        },
    )
}

pub fn resolve_with(
    conn: &Connection,
    cfg: &HashMap<String, String>,
    opts: ResolveOpts<'_>,
) -> AppResult<Resolved> {
    let ResolveOpts {
        provider: provider_override,
        model: model_override,
        api_base: base_override,
        api_key: key_override,
        model_optional,
    } = opts;
    let provider = provider_override
        .map(str::to_string)
        .unwrap_or_else(|| {
            cfg.get("summary_provider")
                .cloned()
                .unwrap_or_else(|| "ollama".into())
        })
        .to_lowercase();
    let p = get(&provider)
        .ok_or_else(|| AppError::BadRequest(format!("Unknown provider: {provider}")))?;
    let saved = get_key(conn, &provider)?.unwrap_or_default();

    let api_key = key_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| saved.api_key.clone());
    if p.needs_key && api_key.is_empty() {
        return Err(AppError::BadRequest(format!(
            "No API key saved for {}. Add it in Settings → LLM providers.",
            p.name
        )));
    }

    let api_base = base_override
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .or_else(|| Some(saved.api_base.clone()).filter(|s| !s.is_empty()))
        // Legacy config key points at the local daemon — it must not hijack
        // other Ollama-transport providers (ollama-cloud has its own base).
        .or_else(|| {
            (p.id == "ollama")
                .then(|| cfg.get("ollama_base_url").cloned())
                .flatten()
        })
        .or_else(|| p.default_api_base.map(str::to_string))
        .unwrap_or_default();

    let model = model_override
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .or_else(|| Some(saved.default_model.clone()).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| p.default_model.to_string());
    // Providers without a sensible default (Ollama Cloud, OpenRouter) would
    // otherwise send `model: ""` and get an opaque 400 back.
    if model.trim().is_empty() && !model_optional {
        return Err(AppError::BadRequest(format!(
            "Pick a model for {} in Settings → LLM providers.",
            p.name
        )));
    }

    let timeout_key = if p.transport == Transport::Ollama {
        "ollama_timeout_seconds"
    } else {
        "litellm_timeout_seconds"
    };
    let timeout = cfg
        .get(timeout_key)
        .and_then(|s| s.parse().ok())
        .unwrap_or(120);

    let num_ctx_max = (p.transport == Transport::Ollama)
        .then(|| cfg.get("ollama_num_ctx_max").and_then(|s| s.parse().ok()))
        .flatten();

    let retries = cfg
        .get("llm_retry_attempts")
        .and_then(|s| s.parse().ok())
        .unwrap_or(3u32)
        .min(10);

    Ok(Resolved {
        provider,
        transport: p.transport,
        api_base,
        api_key,
        model,
        timeout,
        needs_key: p.needs_key,
        num_ctx_max,
        retries,
    })
}

/// Rough token estimate. ~3 chars/token is conservative for German + lots of
/// proper names (English averages ~4); undershooting here silently truncates.
fn approx_tokens(chars: usize) -> usize {
    chars / 3
}

/// Size the Ollama context window to the prompt: enough to hold the whole
/// prompt plus room to generate, rounded up to a common bucket, clamped to the
/// caller's memory ceiling. Below 2048 Ollama silently truncates long prompts.
fn fit_num_ctx(prompt_chars: usize, max: u32) -> u32 {
    let needed = approx_tokens(prompt_chars) as u32 + 2048;
    for bucket in [4096u32, 8192, 16384, 32768, 65536, 131072] {
        if bucket >= needed {
            return bucket.min(max);
        }
    }
    max
}

// ---- chat client ----

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct LlmError(pub String);

/// Where a request was headed, so a failure can name the provider and address
/// instead of leaking reqwest's "error sending request for url (…)".
#[derive(Clone, Copy)]
pub(crate) struct ErrCtx<'a> {
    pub provider: &'a str,
    pub api_base: &'a str,
    pub timeout_secs: u64,
}

impl ErrCtx<'_> {
    fn name(&self) -> &str {
        get(self.provider).map(|p| p.name).unwrap_or(self.provider)
    }

    fn base(&self) -> &str {
        if self.api_base.is_empty() {
            get(self.provider)
                .and_then(|p| p.default_api_base)
                .unwrap_or("")
        } else {
            self.api_base
        }
    }

    /// A request that never produced a response (refused, DNS, timeout, reset).
    pub(crate) fn transport(&self, e: &reqwest::Error) -> LlmError {
        let raw = e.to_string();
        LlmError(if e.is_connect() {
            self.unreachable()
        } else if e.is_timeout() {
            self.timed_out()
        } else {
            raw
        })
    }

    fn unreachable(&self) -> String {
        let base = self.base();
        if self.provider == "ollama" {
            format!(
                "Ollama isn't reachable at {base}. Start Ollama (install it from ollama.com), \
                 or check the address in Settings → LLM providers."
            )
        } else {
            format!(
                "Can't reach {} at {base}. Check your internet connection and the API base \
                 in Settings → LLM providers.",
                self.name()
            )
        }
    }

    fn timed_out(&self) -> String {
        let key = match get(self.provider).map(|p| p.transport) {
            Some(Transport::Ollama) => "ollama_timeout_seconds",
            _ => "litellm_timeout_seconds",
        };
        format!(
            "{} didn't respond within {} seconds. Try a smaller or faster model, or raise \
             the {key} setting.",
            self.name(),
            self.timeout_secs
        )
    }

    /// A non-2xx response. Auth and rate-limit failures get a plain instruction;
    /// everything else keeps "HTTP <status>: <body>" so `friendly_llm_error` can
    /// still recognise provider bodies such as Ollama's "model 'x' not found".
    pub(crate) fn status(&self, status: reqwest::StatusCode, body: &str) -> LlmError {
        let body = body.trim();
        LlmError(match status.as_u16() {
            401 | 403 => format!(
                "The API key for {} was rejected — check it in Settings → LLM providers.",
                self.name()
            ),
            429 => format!(
                "{} is rate-limiting requests (HTTP 429) and retries ran out. Wait a moment \
                 and try again, or check your plan's quota. Provider said: {}",
                self.name(),
                provider_message(body)
            ),
            _ => format!("HTTP {status}: {body}"),
        })
    }
}

/// The human part of a provider error body: `error.message` (OpenAI/Anthropic),
/// a bare `error` string (Ollama), else the body itself, capped.
fn provider_message(body: &str) -> String {
    let from_json = serde_json::from_str::<Value>(body).ok().and_then(|v| {
        let e = v.get("error")?;
        e.get("message")
            .and_then(Value::as_str)
            .or_else(|| e.as_str())
            .map(str::to_string)
    });
    let msg = from_json.unwrap_or_else(|| body.to_string());
    if msg.chars().count() > 300 {
        format!("{}…", msg.chars().take(300).collect::<String>())
    } else {
        msg
    }
}

/// Client for streamed responses. A total `.timeout()` would cut a long but
/// healthy generation off mid-stream, so bound the connect and each read
/// instead: the stream may run as long as tokens keep arriving.
fn streaming_client(timeout_secs: u64) -> Result<reqwest::Client, LlmError> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(timeout_secs.min(30)))
        .read_timeout(Duration::from_secs(timeout_secs))
        .build()
        .map_err(|e| LlmError(e.to_string()))
}

pub struct ChatRequest<'a> {
    /// Registry id; only used to name the provider in error messages.
    pub provider: &'a str,
    pub transport: Transport,
    pub api_base: &'a str,
    pub api_key: &'a str,
    pub model: &'a str,
    pub prompt: &'a str,
    pub timeout_secs: u64,
    pub num_ctx_max: Option<u32>,
    pub retries: u32,
}

/// `chat` that gives up as soon as `cancel` is set. Dropping the in-flight
/// future aborts the HTTP request and any rate-limit wait with it.
pub async fn chat_cancellable(
    req: &ChatRequest<'_>,
    json_mode: bool,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<String, LlmError> {
    let call = chat(req, json_mode);
    tokio::pin!(call);
    loop {
        tokio::select! {
            r = &mut call => return r,
            _ = tokio::time::sleep(std::time::Duration::from_millis(200)) => {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(LlmError("cancelled".into()));
                }
            }
        }
    }
}

/// One chat completion. Returns the assistant message text.
pub async fn chat(req: &ChatRequest<'_>, json_mode: bool) -> Result<String, LlmError> {
    use tracing::Instrument;
    let span = tracing::info_span!(
        "llm.chat",
        gen_ai.request.model = req.model,
        transport = ?req.transport,
        json_mode,
    );
    async {
        tracing::trace!(target: crate::telemetry::LLM_TRACE, prompt = req.prompt, "llm prompt");
        let result = chat_once(req, json_mode).await;
        match &result {
            Ok(text) => {
                tracing::trace!(target: crate::telemetry::LLM_TRACE, response = text.as_str(), "llm response")
            }
            Err(e) => tracing::warn!(error = %e.0, "llm chat failed"),
        }
        result
    }
    .instrument(span)
    .await
}

async fn chat_once(req: &ChatRequest<'_>, json_mode: bool) -> Result<String, LlmError> {
    let ChatRequest {
        provider,
        transport,
        api_base,
        api_key,
        model,
        prompt,
        timeout_secs,
        num_ctx_max,
        retries,
    } = req;
    let ctx = ErrCtx {
        provider,
        api_base,
        timeout_secs: *timeout_secs,
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(*timeout_secs))
        .build()
        .map_err(|e| LlmError(e.to_string()))?;

    match transport {
        Transport::Ollama => {
            let mut body = json!({
                "model": model,
                "messages": [{ "role": "user", "content": prompt }],
                "stream": false,
            });
            if json_mode {
                body["format"] = json!("json");
            }
            // num_ctx is a local-inference parameter — cloud-backed Ollama models
            // (e.g. "gemma4:31b-cloud") proxy to an upstream API that ignores or
            // rejects it, so skip for any model whose name contains "cloud".
            let is_local = !model.to_lowercase().contains("cloud");
            let num_ctx = if is_local {
                num_ctx_max.map(|max| fit_num_ctx(prompt.len(), max))
            } else {
                None
            };
            if let Some(n) = num_ctx {
                body["options"] = json!({ "num_ctx": n });
            }
            tracing::info!(
                model,
                prompt_chars = prompt.len(),
                approx_prompt_tokens = approx_tokens(prompt.len()),
                num_ctx,
                num_ctx_max,
                json_mode,
                "ollama chat request"
            );
            let url = format!("{}/api/chat", api_base.trim_end_matches('/'));
            // Local Ollama needs no auth (empty key → no header); Ollama Cloud
            // (ollama.com) authenticates with a Bearer key.
            let mut req = client.post(url).json(&body);
            if !api_key.is_empty() {
                req = req.bearer_auth(api_key);
            }
            let resp = send_retrying(req, *retries, ctx).await?;
            let v: Value = resp.json().await.map_err(|e| ctx.transport(&e))?;
            let prompt_eval_count = v.get("prompt_eval_count").and_then(Value::as_u64);
            let eval_count = v.get("eval_count").and_then(Value::as_u64);
            let done_reason = v.get("done_reason").and_then(Value::as_str);
            tracing::info!(
                prompt_eval_count,
                eval_count,
                done_reason,
                "ollama chat response"
            );
            if let (Some(sent), Some(n)) = (prompt_eval_count, num_ctx) {
                if sent >= u64::from(n) {
                    tracing::warn!(
                        prompt_eval_count = sent,
                        num_ctx = n,
                        "prompt hit the context ceiling — transcript truncated; raise ollama_num_ctx_max if VRAM allows"
                    );
                }
            }
            Ok(v.get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string())
        }
        Transport::OpenAiCompat => {
            let mut body = json!({
                "model": model,
                "messages": [{ "role": "user", "content": prompt }],
            });
            if json_mode {
                body["response_format"] = json!({ "type": "json_object" });
            }
            let url = format!("{}/chat/completions", api_base.trim_end_matches('/'));
            let mut req = client.post(url).json(&body);
            if !api_key.is_empty() {
                req = req.bearer_auth(api_key);
            }
            let resp = send_retrying(req, *retries, ctx).await?;
            let v: Value = resp.json().await.map_err(|e| ctx.transport(&e))?;
            Ok(extract_openai_content(&v))
        }
        Transport::Anthropic => {
            // Native Messages API. There is no `response_format`. We can't prefill
            // the assistant turn to force JSON — newer models reject prefill
            // ("does not support assistant message prefill") — so we instruct via
            // the user turn and let callers parse leniently.
            let base = if api_base.is_empty() {
                "https://api.anthropic.com"
            } else {
                api_base
            };
            let content = if json_mode {
                format!("{prompt}\n\nRespond with only the raw JSON, no prose or code fences.")
            } else {
                prompt.to_string()
            };
            let body = json!({
                "model": model,
                "max_tokens": 8192,
                "messages": [{ "role": "user", "content": content }],
            });
            let url = format!("{}/v1/messages", base.trim_end_matches('/'));
            let req = client
                .post(url)
                .header("x-api-key", *api_key)
                .header("anthropic-version", "2023-06-01")
                .json(&body);
            let resp = send_retrying(req, *retries, ctx).await?;
            let v: Value = resp.json().await.map_err(|e| ctx.transport(&e))?;
            Ok(extract_anthropic_content(&v))
        }
        Transport::Unsupported => Err(LlmError(
            "This provider's native client is not yet available in this build.".into(),
        )),
    }
}

/// One streamed line yields zero or more text chunks plus an end-of-stream flag.
struct LineOutcome {
    token: Option<String>,
    done: bool,
}

/// Parse a single decoded transport line into a text chunk / done signal.
/// Ollama emits bare JSON objects per line; OpenAI-compat and Anthropic use SSE
/// `data:` framing. Returns `Err` on an explicit error event in the stream.
fn parse_stream_line(transport: Transport, line: &str) -> Result<LineOutcome, LlmError> {
    let none = LineOutcome {
        token: None,
        done: false,
    };
    match transport {
        Transport::Ollama => {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                return Ok(none);
            };
            if let Some(err) = v.get("error").and_then(Value::as_str) {
                return Err(LlmError(err.to_string()));
            }
            let token = v
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let done = v.get("done").and_then(Value::as_bool).unwrap_or(false);
            Ok(LineOutcome { token, done })
        }
        Transport::OpenAiCompat | Transport::Anthropic => {
            // SSE: ignore everything but `data:` lines; `event:`/comment/blank skipped.
            let Some(data) = line.strip_prefix("data:") else {
                return Ok(none);
            };
            let data = data.trim();
            // OpenAI terminates the stream with a literal `[DONE]` sentinel.
            if data == "[DONE]" {
                return Ok(LineOutcome {
                    token: None,
                    done: true,
                });
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                return Ok(none);
            };
            if transport == Transport::OpenAiCompat {
                let token = v
                    .get("choices")
                    .and_then(|c| c.get(0))
                    .and_then(|c| c.get("delta"))
                    .and_then(|d| d.get("content"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                Ok(LineOutcome { token, done: false })
            } else {
                // Anthropic typed events. Text arrives as content_block_delta /
                // text_delta; message_stop ends it; an error event aborts.
                match v.get("type").and_then(Value::as_str) {
                    Some("error") => {
                        let msg = v
                            .get("error")
                            .and_then(|e| e.get("message"))
                            .and_then(Value::as_str)
                            .unwrap_or("Anthropic stream error");
                        Err(LlmError(msg.to_string()))
                    }
                    Some("message_stop") => Ok(LineOutcome {
                        token: None,
                        done: true,
                    }),
                    Some("content_block_delta") => {
                        let token = v
                            .get("delta")
                            .filter(|d| d.get("type").and_then(Value::as_str) == Some("text_delta"))
                            .and_then(|d| d.get("text"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        Ok(LineOutcome { token, done: false })
                    }
                    _ => Ok(none),
                }
            }
        }
        Transport::Unsupported => Ok(none),
    }
}

/// Streaming chat completion. Calls `on_token` with each text chunk as it
/// arrives and returns the full accumulated text. All transports stream
/// incrementally: Ollama via NDJSON (`stream:true`), OpenAI-compat and Anthropic
/// via their native SSE deltas. Never used for JSON-mode calls — partial JSON is
/// unparseable, so the metadata pass stays on the blocking `chat`.
pub async fn chat_stream<F: FnMut(&str)>(
    req: &ChatRequest<'_>,
    mut on_token: F,
) -> Result<String, LlmError> {
    let ChatRequest {
        provider,
        transport,
        api_base,
        api_key,
        model,
        prompt,
        timeout_secs,
        num_ctx_max,
        retries,
    } = req;
    if *transport == Transport::Unsupported {
        return Err(LlmError(
            "This provider's native client is not yet available in this build.".into(),
        ));
    }

    let ctx = ErrCtx {
        provider,
        api_base,
        timeout_secs: *timeout_secs,
    };
    let client = streaming_client(*timeout_secs)?;

    // Build the per-transport streaming request.
    let is_local_ollama =
        *transport == Transport::Ollama && !model.to_lowercase().contains("cloud");
    let num_ctx = if is_local_ollama {
        num_ctx_max.map(|max| fit_num_ctx(prompt.len(), max))
    } else {
        None
    };
    let req = match transport {
        Transport::Ollama => {
            let mut body = json!({
                "model": model,
                "messages": [{ "role": "user", "content": prompt }],
                "stream": true,
            });
            if let Some(n) = num_ctx {
                body["options"] = json!({ "num_ctx": n });
            }
            tracing::info!(
                model,
                prompt_chars = prompt.len(),
                approx_prompt_tokens = approx_tokens(prompt.len()),
                num_ctx,
                num_ctx_max,
                "ollama chat stream request"
            );
            let url = format!("{}/api/chat", api_base.trim_end_matches('/'));
            let mut req = client.post(url).json(&body);
            if !api_key.is_empty() {
                req = req.bearer_auth(api_key);
            }
            req
        }
        Transport::OpenAiCompat => {
            let body = json!({
                "model": model,
                "messages": [{ "role": "user", "content": prompt }],
                "stream": true,
            });
            let url = format!("{}/chat/completions", api_base.trim_end_matches('/'));
            let mut req = client.post(url).json(&body);
            if !api_key.is_empty() {
                req = req.bearer_auth(api_key);
            }
            req
        }
        Transport::Anthropic => {
            let base = if api_base.is_empty() {
                "https://api.anthropic.com"
            } else {
                api_base
            };
            let body = json!({
                "model": model,
                "max_tokens": 8192,
                "stream": true,
                "messages": [{ "role": "user", "content": prompt }],
            });
            let url = format!("{}/v1/messages", base.trim_end_matches('/'));
            client
                .post(url)
                .header("x-api-key", *api_key)
                .header("anthropic-version", "2023-06-01")
                .json(&body)
        }
        Transport::Unsupported => unreachable!(),
    };

    let resp = send_retrying(req, *retries, ctx).await?;

    let mut stream = resp.bytes_stream();
    // Chunks split anywhere, so buffer raw bytes and only decode a line once it's
    // complete (keeps multibyte UTF-8 intact across chunk boundaries). Both NDJSON
    // and SSE are newline-delimited, so a line-oriented reader serves all three.
    let mut buf: Vec<u8> = Vec::new();
    let mut full = String::new();
    'outer: while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| ctx.transport(&e))?;
        buf.extend_from_slice(&chunk);
        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let outcome = parse_stream_line(*transport, line)?;
            if let Some(tok) = outcome.token {
                full.push_str(&tok);
                on_token(&tok);
            }
            if outcome.done {
                if let Some(n) = num_ctx {
                    warn_if_context_full(line, n);
                }
                break 'outer;
            }
        }
    }
    Ok(full.trim().to_string())
}

/// Ollama's final stream line reports how many prompt tokens it actually read.
/// Reaching the window means the front of the transcript was silently dropped.
fn warn_if_context_full(final_line: &str, num_ctx: u32) {
    let Some(sent) = serde_json::from_str::<Value>(final_line)
        .ok()
        .and_then(|v| v.get("prompt_eval_count").and_then(Value::as_u64))
    else {
        return;
    };
    if sent >= u64::from(num_ctx) {
        tracing::warn!(
            prompt_eval_count = sent,
            num_ctx,
            "prompt hit the context ceiling — transcript truncated; raise ollama_num_ctx_max if VRAM allows"
        );
    }
}

/// Cheap reachability probe. For Ollama we hit `/api/tags` (instant, no model
/// load or generation). Other transports have no keyless probe, so we report
/// reachable and lean on the saved-key check instead.
pub async fn ping(
    provider: &str,
    transport: Transport,
    api_base: &str,
    api_key: &str,
    timeout_secs: u64,
) -> Result<(), LlmError> {
    list_models(provider, transport, api_base, api_key, timeout_secs)
        .await
        .map(|_| ())
}

/// Installed models, live from the provider. Only Ollama exposes a keyless
/// listing (`/api/tags`); other transports return empty and the UI falls back
/// to the static suggestions.
pub async fn list_models(
    provider: &str,
    transport: Transport,
    api_base: &str,
    api_key: &str,
    timeout_secs: u64,
) -> Result<Vec<String>, LlmError> {
    if transport != Transport::Ollama {
        return Ok(Vec::new());
    }
    let base = if api_base.is_empty() {
        "http://localhost:11434"
    } else {
        api_base
    };
    let ctx = ErrCtx {
        provider,
        api_base: base,
        timeout_secs,
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .map_err(|e| LlmError(e.to_string()))?;
    let url = format!("{}/api/tags", base.trim_end_matches('/'));
    let mut req = client.get(url);
    if !api_key.is_empty() {
        req = req.bearer_auth(api_key);
    }
    let resp = req.send().await.map_err(|e| ctx.transport(&e))?;
    let v: Value = error_for_status(resp, ctx)
        .await?
        .json()
        .await
        .map_err(|e| ctx.transport(&e))?;
    let mut models: Vec<String> = v
        .get("models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    models.sort();
    Ok(models)
}

/// Turn a raw transport error into something the user can act on. Provider 400s
/// are JSON blobs; the common ones (no image support, missing model) become a
/// plain instruction instead of leaking HTTP noise into the chat.
pub fn friendly_llm_error(raw: &str) -> String {
    let m = raw.to_lowercase();
    if m.contains("image") && (m.contains("support") || m.contains("not allowed")) {
        "This model can't accept images. Remove the image, or pick a vision-capable \
         model in Settings, then try again."
            .into()
    } else if m.contains("not found") && m.contains("model") {
        // Ollama's 404 body looks like: {"error":"model 'llama3.2' not found"} —
        // pull the quoted name out so the message can name the exact pull command.
        let name = raw.split('\'').nth(1);
        match name {
            Some(name) => format!(
                "Model \"{name}\" isn't pulled in Ollama yet. Pull it from Settings → \
                 LLM providers, or run \"ollama pull {name}\" in a terminal."
            ),
            None => {
                "That model wasn't found at the provider. Check the model name in Settings.".into()
            }
        }
    } else {
        raw.to_string()
    }
}

/// Pull an Ollama model, reporting progress into `progress` (mirrors the
/// transcription-model download so the frontend can reuse the same poll +
/// progress-bar UI). Ollama streams NDJSON lines like
/// `{"status":"pulling ...","total":123,"completed":45}`, ending with
/// `{"status":"success"}`.
pub async fn pull_model(
    api_base: &str,
    model: &str,
    progress: &std::sync::Arc<std::sync::Mutex<crate::state::ModelProgress>>,
) -> Result<(), LlmError> {
    use crate::state::ModelProgress;

    // Every failure must land in `progress`: the frontend polls it and would
    // otherwise show "Pulling… 0 MB" forever.
    let result = pull_model_inner(api_base, model, progress).await;
    match &result {
        Ok(()) => ModelProgress::set(progress, "ready", 0, 0),
        Err(e) => ModelProgress::set_error(progress, friendly_llm_error(&e.0)),
    }
    result
}

async fn pull_model_inner(
    api_base: &str,
    model: &str,
    progress: &std::sync::Arc<std::sync::Mutex<crate::state::ModelProgress>>,
) -> Result<(), LlmError> {
    use crate::state::ModelProgress;

    let ctx = ErrCtx {
        provider: "ollama",
        api_base,
        timeout_secs: 10,
    };
    // No overall .timeout(): a large model pull can run for many minutes; only
    // bound the initial connect so an unreachable daemon fails fast.
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| LlmError(e.to_string()))?;
    let url = format!("{}/api/pull", api_base.trim_end_matches('/'));
    let body = json!({ "model": model, "stream": true });
    let resp = client
        .post(url)
        .json(&body)
        .send()
        .await
        .map_err(|e| ctx.transport(&e))?;
    let resp = error_for_status(resp, ctx).await?;

    ModelProgress::set(progress, "pulling", 0, 0);
    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| ctx.transport(&e))?;
        buf.extend_from_slice(&chunk);
        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let Some(err) = v.get("error").and_then(Value::as_str) {
                return Err(LlmError(err.to_string()));
            }
            let status = v.get("status").and_then(Value::as_str).unwrap_or("");
            let total = v.get("total").and_then(Value::as_u64).unwrap_or(0);
            let completed = v.get("completed").and_then(Value::as_u64).unwrap_or(0);
            if total > 0 {
                ModelProgress::set(progress, "pulling", completed, total);
            }
            if status == "success" {
                return Ok(());
            }
        }
    }
    Err(LlmError(
        "Ollama closed the connection before confirming the pull finished.".into(),
    ))
}

async fn error_for_status(
    resp: reqwest::Response,
    ctx: ErrCtx<'_>,
) -> Result<reqwest::Response, LlmError> {
    if resp.status().is_success() {
        return Ok(resp);
    }
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    Err(ctx.status(status, &body))
}

// ---- transient-failure retry ----

/// Longest single wait we'll honour. A provider hint above this means the budget
/// is gone for minutes, not seconds — surface it instead of hanging the run.
const MAX_WAIT_SECS: f64 = 60.0;

/// A rate limit (429) or provider overload is a wait-and-retry condition, not a
/// user error. Everything else (bad key, unknown model, malformed request) is
/// deterministic and must fail on the first try.
fn is_transient(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 429 | 502 | 503 | 504 | 529)
}

/// Parse a wait hint into seconds: `Retry-After` is bare seconds, OpenAI's
/// headers and prose use Go-style durations (`2.192s`, `20ms`, `1m30s`).
fn parse_wait_secs(raw: &str) -> Option<f64> {
    let s = raw.trim().to_ascii_lowercase();
    let mut rest = s.as_str();
    let mut total = 0.0;
    let mut matched = false;
    while !rest.is_empty() {
        let after_digits = rest.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
        let split = rest.len() - after_digits.len();
        if split == 0 {
            break;
        }
        // Trailing punctuation ("2.192s.") lands here as an unparseable chunk.
        let Ok(value) = rest[..split].parse::<f64>() else {
            break;
        };
        rest = after_digits;
        let (mult, unit_len) = if rest.starts_with("ms") {
            (0.001, 2)
        } else if rest.starts_with('s') {
            (1.0, 1)
        } else if rest.starts_with('m') {
            (60.0, 1)
        } else if rest.starts_with('h') {
            (3600.0, 1)
        } else {
            (1.0, 0)
        };
        total += value * mult;
        matched = true;
        rest = &rest[unit_len..];
    }
    matched.then_some(total)
}

/// How long the provider wants us to wait, in its own words. Headers first
/// (`Retry-After`, then OpenAI's per-bucket reset), else the message body, where
/// OpenAI puts the only precise figure: "Please try again in 2.192s."
fn wait_hint(headers: &reqwest::header::HeaderMap, body: &str) -> Option<f64> {
    for name in [
        "retry-after",
        "x-ratelimit-reset-tokens",
        "x-ratelimit-reset-requests",
    ] {
        if let Some(secs) = headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_wait_secs)
        {
            return Some(secs);
        }
    }
    let lower = body.to_ascii_lowercase();
    let at = lower.find("try again in ")? + "try again in ".len();
    let token: String = lower[at..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '.')
        .collect();
    parse_wait_secs(&token)
}

/// Send a request, waiting out transient rate limits. Honours the provider's own
/// retry interval when it gives one, else backs off exponentially. Returns the
/// first successful response, or the last failure's status + body.
async fn send_retrying(
    req: reqwest::RequestBuilder,
    retries: u32,
    ctx: ErrCtx<'_>,
) -> Result<reqwest::Response, LlmError> {
    let mut pending = req;
    let mut attempt = 0u32;
    loop {
        // Cloning must happen before send() consumes the builder; a streamed
        // body can't be cloned, and then there is nothing to retry with.
        let next = pending.try_clone();
        let resp = pending.send().await.map_err(|e| ctx.transport(&e))?;
        if resp.status().is_success() {
            return Ok(resp);
        }
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp.text().await.unwrap_or_default();
        if attempt >= retries || !is_transient(status) || next.is_none() {
            return Err(ctx.status(status, &body));
        }
        let wait = wait_hint(&headers, &body);
        // Without a hint: 1s, 2s, 4s… A hint gets a small cushion, since the
        // provider's own figure is the earliest moment the budget frees up.
        let wait = match wait {
            Some(s) => s + 0.25,
            None => f64::from(1u32 << attempt.min(5)),
        };
        if wait > MAX_WAIT_SECS {
            return Err(ctx.status(status, &body));
        }
        attempt += 1;
        tracing::warn!(
            %status,
            attempt,
            retries,
            wait_secs = wait,
            "transient LLM failure — waiting and retrying"
        );
        tokio::time::sleep(Duration::from_secs_f64(wait)).await;
        pending = next.expect("checked above");
    }
}

fn extract_anthropic_content(v: &Value) -> String {
    let Some(blocks) = v.get("content").and_then(Value::as_array) else {
        return String::new();
    };
    blocks
        .iter()
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("")
        .trim()
        .to_string()
}

fn extract_openai_content(v: &Value) -> String {
    let Some(content) = v
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
    else {
        return String::new();
    };
    match content {
        Value::String(s) => s.trim().to_string(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("")
            .trim()
            .to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn tok(transport: Transport, line: &str) -> Option<String> {
        parse_stream_line(transport, line).unwrap().token
    }
    fn done(transport: Transport, line: &str) -> bool {
        parse_stream_line(transport, line).unwrap().done
    }

    #[test]
    fn ollama_stream_line() {
        let mid = r#"{"message":{"role":"assistant","content":"Hallo"},"done":false}"#;
        assert_eq!(tok(Transport::Ollama, mid).as_deref(), Some("Hallo"));
        assert!(!done(Transport::Ollama, mid));
        let end = r#"{"message":{"content":""},"done":true,"done_reason":"stop"}"#;
        assert_eq!(tok(Transport::Ollama, end), None);
        assert!(done(Transport::Ollama, end));
    }

    #[test]
    fn openai_stream_line() {
        let chunk = r#"data: {"choices":[{"delta":{"content":"Hi"}}]}"#;
        assert_eq!(tok(Transport::OpenAiCompat, chunk).as_deref(), Some("Hi"));
        // Role-only opening chunk carries no content.
        let role = r#"data: {"choices":[{"delta":{"role":"assistant"}}]}"#;
        assert_eq!(tok(Transport::OpenAiCompat, role), None);
        // Terminator.
        assert!(done(Transport::OpenAiCompat, "data: [DONE]"));
        assert!(!done(Transport::OpenAiCompat, chunk));
    }

    #[test]
    fn anthropic_stream_line() {
        let delta = r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hello"}}"#;
        assert_eq!(tok(Transport::Anthropic, delta).as_deref(), Some("Hello"));
        // Non-text deltas (e.g. input_json_delta) are not summary text.
        let json_delta = r#"data: {"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{"}}"#;
        assert_eq!(tok(Transport::Anthropic, json_delta), None);
        // message_stop ends the stream; event:/ping/blank lines are inert.
        assert!(done(
            Transport::Anthropic,
            r#"data: {"type":"message_stop"}"#
        ));
        assert!(!done(Transport::Anthropic, "event: message_stop"));
        assert_eq!(tok(Transport::Anthropic, r#"data: {"type":"ping"}"#), None);
    }

    #[test]
    fn parses_wait_hints() {
        assert_eq!(parse_wait_secs("3"), Some(3.0));
        assert_eq!(parse_wait_secs("2.192s"), Some(2.192));
        assert_eq!(parse_wait_secs("20ms"), Some(0.02));
        assert_eq!(parse_wait_secs("1m30s"), Some(90.0));
        assert_eq!(parse_wait_secs("6m0s"), Some(360.0));
        assert_eq!(parse_wait_secs(""), None);
        assert_eq!(parse_wait_secs("soon"), None);
    }

    #[test]
    fn wait_hint_prefers_header_then_body() {
        use reqwest::header::{HeaderMap, HeaderValue};
        let openai_429 = "Rate limit reached for gpt-5 ... Limit 500000 TPM, Used 436092, \
                          Requested 82181. Please try again in 2.192s. Visit …";
        let empty = HeaderMap::new();
        assert_eq!(wait_hint(&empty, openai_429), Some(2.192));
        let mut h = HeaderMap::new();
        h.insert("x-ratelimit-reset-tokens", HeaderValue::from_static("1.5s"));
        assert_eq!(wait_hint(&h, openai_429), Some(1.5));
        h.insert("retry-after", HeaderValue::from_static("7"));
        assert_eq!(wait_hint(&h, openai_429), Some(7.0));
        assert_eq!(wait_hint(&empty, "invalid api key"), None);
    }

    #[test]
    fn only_rate_limits_and_overload_retry() {
        use reqwest::StatusCode;
        assert!(is_transient(StatusCode::TOO_MANY_REQUESTS));
        assert!(is_transient(StatusCode::SERVICE_UNAVAILABLE));
        assert!(!is_transient(StatusCode::UNAUTHORIZED));
        assert!(!is_transient(StatusCode::BAD_REQUEST));
        assert!(!is_transient(StatusCode::NOT_FOUND));
    }

    /// A fake OpenAI-compatible endpoint that rejects its first `fail` calls with
    /// 429, then answers. Returns (base url, hit counter).
    async fn rate_limited_server(
        fail: usize,
        status: u16,
    ) -> (String, std::sync::Arc<AtomicUsize>) {
        use axum::response::IntoResponse;
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        let app = axum::Router::new().route(
            "/chat/completions",
            axum::routing::post(move || {
                let h = h.clone();
                async move {
                    if h.fetch_add(1, Ordering::SeqCst) < fail {
                        (
                            axum::http::StatusCode::from_u16(status).unwrap(),
                            [("retry-after", "0")],
                            "Rate limit reached for gpt-5. Please try again in 0.01s.",
                        )
                            .into_response()
                    } else {
                        axum::Json(json!({"choices":[{"message":{"content":"ok"}}]}))
                            .into_response()
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), hits)
    }

    fn req_to<'a>(base: &'a str, retries: u32) -> ChatRequest<'a> {
        ChatRequest {
            provider: "openai",
            transport: Transport::OpenAiCompat,
            api_base: base,
            api_key: "",
            model: "m",
            prompt: "hi",
            timeout_secs: 5,
            num_ctx_max: None,
            retries,
        }
    }

    #[tokio::test]
    async fn retries_a_rate_limit_then_succeeds() {
        let (base, hits) = rate_limited_server(2, 429).await;
        assert_eq!(chat(&req_to(&base, 3), false).await.unwrap(), "ok");
        assert_eq!(hits.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn gives_up_after_the_configured_attempts() {
        let (base, hits) = rate_limited_server(usize::MAX, 429).await;
        let err = chat(&req_to(&base, 1), false).await.unwrap_err();
        assert!(err.0.contains("429"), "{}", err.0);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn does_not_retry_a_permanent_error() {
        let (base, hits) = rate_limited_server(usize::MAX, 401).await;
        assert!(chat(&req_to(&base, 3), false).await.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn anthropic_stream_error_propagates() {
        let err =
            r#"data: {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#;
        let res = parse_stream_line(Transport::Anthropic, err);
        assert!(matches!(res, Err(LlmError(m)) if m == "Overloaded"));
    }

    fn ctx(provider: &'static str, api_base: &'static str) -> ErrCtx<'static> {
        ErrCtx {
            provider,
            api_base,
            timeout_secs: 120,
        }
    }

    #[test]
    fn rejected_key_names_the_provider() {
        use reqwest::StatusCode;
        for status in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
            let e = ctx("openai", "").status(status, r#"{"error":{"message":"bad key"}}"#);
            assert_eq!(
                e.0,
                "The API key for OpenAI was rejected — check it in Settings → LLM providers."
            );
        }
    }

    #[test]
    fn rate_limit_keeps_the_provider_reason() {
        let body = r#"{"error":{"message":"You exceeded your current quota."}}"#;
        let e = ctx("openai", "").status(reqwest::StatusCode::TOO_MANY_REQUESTS, body);
        assert!(
            e.0.starts_with("OpenAI is rate-limiting requests (HTTP 429)"),
            "{}",
            e.0
        );
        assert!(e.0.ends_with("You exceeded your current quota."), "{}", e.0);
    }

    #[test]
    fn other_statuses_keep_the_body_for_friendly_mapping() {
        let e = ctx("ollama", "http://localhost:11434").status(
            reqwest::StatusCode::NOT_FOUND,
            r#"{"error":"model 'llama3.2' not found"}"#,
        );
        assert!(e.0.starts_with("HTTP 404"), "{}", e.0);
        assert!(friendly_llm_error(&e.0).contains("ollama pull llama3.2"));
    }

    #[test]
    fn unreachable_ollama_points_at_install_and_settings() {
        let local = ctx("ollama", "http://localhost:11434").unreachable();
        assert!(local.starts_with("Ollama isn't reachable at http://localhost:11434."));
        assert!(local.contains("ollama.com"));
        // Cloud providers name themselves and fall back to their default base.
        let cloud = ctx("anthropic", "").unreachable();
        assert!(
            cloud.starts_with("Can't reach Anthropic at https://api.anthropic.com."),
            "{cloud}"
        );
    }

    /// A base URL nothing listens on: bind a port, then release it.
    async fn closed_port_base() -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        drop(l);
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn refused_connection_becomes_unreachable_message() {
        let base = closed_port_base().await;
        let mut req = req_to(&base, 0);
        req.provider = "ollama";
        req.transport = Transport::Ollama;
        let err = chat(&req, false).await.unwrap_err();
        assert!(
            err.0
                .starts_with(&format!("Ollama isn't reachable at {base}")),
            "{}",
            err.0
        );
    }

    #[tokio::test]
    async fn silent_server_becomes_timeout_message() {
        // Accepts connections but never answers.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = listener.accept().await {
                held.push(sock);
            }
        });
        let mut req = req_to(&base, 0);
        req.timeout_secs = 1;
        let err = chat(&req, false).await.unwrap_err();
        assert!(
            err.0.starts_with("OpenAI didn't respond within 1 seconds"),
            "{}",
            err.0
        );
    }

    #[tokio::test]
    async fn stream_outlives_the_timeout_while_tokens_keep_coming() {
        // Three chunks 600 ms apart: 1.8 s in total, but never 1 s of silence.
        let app = axum::Router::new().route(
            "/chat/completions",
            axum::routing::post(|| async {
                let chunks = futures_util::stream::unfold(0u8, |i| async move {
                    if i > 0 {
                        tokio::time::sleep(Duration::from_millis(600)).await;
                    }
                    let line = match i {
                        0..=2 => format!(
                            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"t{i}\"}}}}]}}\n\n"
                        ),
                        3 => "data: [DONE]\n\n".to_string(),
                        _ => return None,
                    };
                    Some((Ok::<_, std::convert::Infallible>(line), i + 1))
                });
                axum::body::Body::from_stream(chunks)
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut req = req_to(&base, 0);
        req.timeout_secs = 1;
        assert_eq!(chat_stream(&req, |_| {}).await.unwrap(), "t0t1t2");
    }

    #[test]
    fn empty_model_is_rejected_unless_optional() {
        let conn = crate::db::open_in_memory().unwrap();
        upsert_key(&conn, "openrouter", "sk-test", "", "").unwrap();
        let cfg = HashMap::new();
        let err = resolve(&conn, &cfg, Some("openrouter"), None, None)
            .err()
            .expect("empty model must not resolve");
        assert!(
            err.to_string().contains("Pick a model for OpenRouter"),
            "{err}"
        );
        let ok = resolve_with(
            &conn,
            &cfg,
            ResolveOpts {
                provider: Some("openrouter"),
                model_optional: true,
                ..Default::default()
            },
        );
        assert!(ok.is_ok());
    }

    #[test]
    fn typed_key_overrides_the_saved_one() {
        let conn = crate::db::open_in_memory().unwrap();
        let cfg = HashMap::new();
        let r = resolve_with(
            &conn,
            &cfg,
            ResolveOpts {
                provider: Some("openai"),
                api_key: Some("sk-typed"),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r.api_key, "sk-typed");
    }
}
