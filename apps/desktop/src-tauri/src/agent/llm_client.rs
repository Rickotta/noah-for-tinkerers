use std::sync::Arc;

use super::model_catalog::{ModelCatalog, MISTRAL_DEFAULT};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const ANTHROPIC_API_URL: &str = "https://api.anthropic.com/v1/messages";
const MODEL: &str = "claude-sonnet-4-6";
const TITLE_MODEL: &str = "claude-haiku-4-5-20251001";
const API_VERSION: &str = "2023-06-01";
const MAX_TOKENS: u32 = 4096;
/// HTTP request timeout — higher for local LLMs which are slower.
fn request_timeout_secs() -> u64 {
    std::env::var("NOAH_TIMEOUT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(if env_api_url().is_some() { 300 } else { 90 })
}

/// Override API URL via NOAH_API_URL env var (e.g. "http://127.0.0.1:8082").
fn env_api_url() -> Option<String> {
    std::env::var("NOAH_API_URL").ok().filter(|s| !s.is_empty())
}

/// Override model via NOAH_MODEL env var (e.g. "local").
fn effective_model() -> String {
    std::env::var("NOAH_MODEL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| MODEL.to_string())
}

fn effective_model_or(default: &str) -> String {
    std::env::var("NOAH_MODEL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn context_summary_model() -> String {
    TITLE_MODEL.to_string()
}

// ── Diagnostic analysis result ─────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticAnalysis {
    pub noteworthy: bool,
    pub headline: String,
    pub detail: String,
}

/// Result of auto-heal triage — which playbook to run for which check.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriageResult {
    pub should_heal: bool,
    pub playbook_slug: String,
    pub check_id: String,
    pub reason: String,
}

// ── Auth mode ─────────────────────────────────────────────────────────

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Anthropic,
    #[default]
    OpenAi,
    DeepSeek,
    Mistral,
}

impl Provider {
    pub fn setting_value(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
            Self::DeepSeek => "deepseek",
            Self::Mistral => "mistral",
        }
    }
    pub fn default_model(self) -> &'static str {
        match self {
            Self::Anthropic => MODEL,
            Self::OpenAi => "gpt-5.4",
            Self::DeepSeek => chat_completions::FLASH_MODEL,
            Self::Mistral => MISTRAL_DEFAULT,
        }
    }

    pub fn allows_reasoning(self) -> bool {
        matches!(self, Self::DeepSeek | Self::Mistral)
    }
}

#[derive(Clone)]
pub enum AuthMode {
    ApiKey(String),
    OpenAi(String),
    DeepSeek(String),
    Mistral(String),
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelPreferences {
    pub model: Option<String>,
    pub reasoning: bool,
}

impl ModelPreferences {
    pub fn valid_for(&self, provider: Provider, catalog: &ModelCatalog) -> bool {
        self.model
            .as_deref()
            .is_none_or(|model| catalog.selectable(provider, model).is_some())
            && (!self.reasoning || self.supports_reasoning(provider, catalog))
    }

    pub fn supports_reasoning(&self, provider: Provider, catalog: &ModelCatalog) -> bool {
        provider.allows_reasoning()
            && catalog
                .selectable(
                    provider,
                    self.model.as_deref().unwrap_or(provider.default_model()),
                )
                .is_some_and(|entry| entry.reasoning)
    }
}

/// Provider-owned continuation fields. They never enter serialized messages or traces.
#[derive(Clone)]
pub enum ReasoningReplay {
    DeepSeek(String),
    Mistral(Vec<Value>),
}

impl ReasoningReplay {
    pub(crate) fn estimated_tokens(&self) -> usize {
        match self {
            Self::DeepSeek(text) => text.len().div_ceil(4),
            Self::Mistral(chunks) => chunks
                .iter()
                .map(|chunk| chunk.to_string().len().div_ceil(4))
                .sum(),
        }
    }
}

impl std::fmt::Debug for ReasoningReplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[Provider continuation omitted]")
    }
}

#[path = "chat_completions.rs"]
mod chat_completions;
#[path = "mistral_debug.rs"]
mod mistral_debug;
#[path = "openai.rs"]
mod openai;

// ── Request types ──────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: MessageContent,
    #[serde(skip)]
    pub reasoning: Option<ReasoningReplay>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Blocks(Vec<ContentBlock>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ContentBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "tool_use")]
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    #[serde(rename = "tool_result")]
    ToolResult {
        tool_use_id: String,
        content: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        is_error: Option<bool>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

// ── Response types ─────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub id: String,
    #[serde(rename = "type")]
    pub response_type: String,
    pub role: String,
    pub content: Vec<ResponseBlock>,
    pub model: String,
    pub stop_reason: Option<String>,
    pub usage: Usage,
    #[serde(skip)]
    pub reasoning: Option<ReasoningReplay>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ResponseBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "tool_use")]
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u32,
    pub output_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u32>,
}

// ── API request body ───────────────────────────────────────────────────

#[derive(Debug, Serialize)]
struct ApiRequest {
    model: String,
    max_tokens: u32,
    system: Vec<crate::agent::prompts::SystemBlock>,
    messages: Vec<Message>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<ToolDef>,
}

/// Wrap a plain system prompt string into a single SystemBlock (no caching).
fn system_text(s: &str) -> Vec<crate::agent::prompts::SystemBlock> {
    vec![crate::agent::prompts::SystemBlock {
        block_type: "text",
        text: s.to_string(),
        cache_control: None,
    }]
}

// ── LLM Client ─────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct LlmClient {
    auth: AuthMode,
    preferences: ModelPreferences,
    catalog: Arc<ModelCatalog>,
    client: reqwest::Client,
    direct_client: Option<reqwest::Client>,
    portable_transport: bool,
    mistral_debug: Option<Arc<mistral_debug::MistralDebug>>,
    /// Test-only base-URL override (e.g. an unreachable address to force
    /// request failures). Never set in production paths.
    #[cfg(test)]
    api_url_override: Option<String>,
}

fn contains_key(value: &Value, key: &str) -> bool {
    match value {
        Value::String(text) => text.contains(key),
        Value::Array(values) => values.iter().any(|value| contains_key(value, key)),
        Value::Object(fields) => fields
            .iter()
            .any(|(name, value)| name.contains(key) || contains_key(value, key)),
        _ => false,
    }
}

// Validate the schema constraints used in Noah's tool definitions. Domain and
// safety checks still run in the orchestrator and tools.
fn schema_matches(value: &Value, schema: &Value) -> bool {
    schema_violation(value, schema, "$").is_none()
}

fn schema_violation(value: &Value, schema: &Value, path: &str) -> Option<String> {
    let violation = |rule: &str| Some(format!("{path}: {rule}"));
    let expected = schema["type"].as_str();
    let matches_type = match expected {
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        Some("string") => value.is_string(),
        Some("integer") => value.is_i64() || value.is_u64(),
        Some("number") => value.is_number(),
        Some("boolean") => value.is_boolean(),
        None => true,
        Some(_) => false,
    };
    if !matches_type {
        let actual = match value {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(_) if value.is_i64() || value.is_u64() => "integer",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        };
        return violation(&format!("expected {}, received {actual}", expected.unwrap_or("value")));
    }
    if schema["enum"].as_array().is_some_and(|options| !options.contains(value)) {
        return violation("use a literal from the schema enum");
    }
    if let Some(fields) = value.as_object() {
        for name in schema["required"].as_array().into_iter().flatten() {
            match name.as_str() {
                Some(name) if !fields.contains_key(name) => {
                    return Some(format!("{path}.{name}: required field is missing"));
                }
                None => return violation("invalid required field definition"),
                _ => {}
            }
        }
        for (name, value) in fields {
            if let Some(property) = schema["properties"].get(name) {
                if let Some(issue) = schema_violation(value, property, &format!("{path}.{name}")) {
                    return Some(issue);
                }
            } else if schema["additionalProperties"] == false {
                // Unexpected names are model output and may contain private data.
                return violation("remove fields not declared in the schema");
            }
        }
    }
    if let Some(items) = value.as_array() {
        if let Some(bound) = bound_violation(items.len() as f64, schema, "minItems", "maxItems") {
            return violation(&bound);
        }
        if !schema["items"].is_null() {
            for (index, item) in items.iter().enumerate() {
                if let Some(issue) = schema_violation(item, &schema["items"], &format!("{path}[{index}]")) {
                    return Some(issue);
                }
            }
        }
    }
    let bound = if let Some(text) = value.as_str() {
        bound_violation(text.chars().count() as f64, schema, "minLength", "maxLength")
    } else {
        value.as_f64().and_then(|n| bound_violation(n, schema, "minimum", "maximum"))
    };
    bound.and_then(|rule| violation(&rule))
}

fn bound_violation(value: f64, schema: &Value, min: &str, max: &str) -> Option<String> {
    if let Some(bound) = schema[min].as_f64().filter(|bound| value < *bound) {
        return Some(format!("{min} is {bound}"));
    }
    schema[max].as_f64().filter(|bound| value > *bound).map(|bound| format!("{max} is {bound}"))
}

/// Strip markdown code fences (```json ... ```) from an LLM response.
fn strip_markdown_fences(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.starts_with("```") && trimmed.ends_with("```") {
        // Remove first line (```json or ```) and last line (```).
        let inner = trimmed.strip_prefix("```").unwrap_or(trimmed);
        // Skip the language tag on the first line.
        let inner = match inner.find('\n') {
            Some(pos) => &inner[pos + 1..],
            None => inner,
        };
        // Remove trailing ```.
        let inner = inner.strip_suffix("```").unwrap_or(inner);
        inner.trim().to_string()
    } else {
        trimmed.to_string()
    }
}

/// Map an HTTP status code from the Anthropic API to a user-friendly error message.
fn friendly_api_error(status: reqwest::StatusCode, body: &str) -> String {
    match status.as_u16() {
        401 => {
            "401 · Anthropic rejected your API key. Check the key in Settings.".to_string()
        }
        402 => {
            "402 · Anthropic billing is required for this API key. Check your Anthropic Console."
                .to_string()
        }
        502 => {
            "502 · Claude is temporarily unavailable through Anthropic. Please try again."
                .to_string()
        }
        403 => {
            "403 · Your API key doesn't have permission for this request. Check your Anthropic account."
                .to_string()
        }
        429 => {
            "429 · Too many requests — Claude is rate-limited. Wait a moment and try again.".to_string()
        }
        500 | 503 => {
            "Claude is having temporary issues. Please try again in a minute.".to_string()
        }
        529 => "Claude is currently overloaded. Please try again in a few minutes.".to_string(),
        _ => format!("Unexpected API error ({}): {}", status, body),
    }
}

pub fn is_context_limit_error(status: reqwest::StatusCode, body: &str) -> bool {
    if !matches!(status.as_u16(), 400 | 413) {
        return false;
    }

    let body = body.to_ascii_lowercase();
    [
        "context window",
        "context_length",
        "prompt is too long",
        "prompt too long",
        "too many tokens",
        "input is too long",
        "maximum context length",
        "context length",
    ]
    .iter()
    .any(|needle| body.contains(needle))
}

impl LlmClient {
    pub fn new(api_key: String) -> Self {
        Self::with_auth(AuthMode::ApiKey(api_key))
    }

    pub fn with_auth(auth: AuthMode) -> Self {
        // User-Agent identifies this client. Format: noah-desktop/<semver> on <os>.
        let ua = format!(
            "noah-desktop/{} ({})",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS
        );
        let client = reqwest::Client::builder()
            .user_agent(&ua)
            .timeout(std::time::Duration::from_secs(request_timeout_secs()))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let direct_client = reqwest::Client::builder()
            .user_agent(&ua)
            .timeout(std::time::Duration::from_secs(request_timeout_secs()))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .ok();
        Self {
            auth,
            preferences: ModelPreferences::default(),
            catalog: Arc::new(ModelCatalog::default()),
            direct_client,
            portable_transport: false,
            mistral_debug: None,
            client,
            #[cfg(test)]
            api_url_override: None,
        }
    }

    pub fn use_direct_transport(&mut self) {
        // Used for portable Claude as well as native direct providers.
        self.portable_transport = true;
    }

    pub fn contains_active_key(&self, text: &str) -> bool {
        let key = match &self.auth {
            AuthMode::ApiKey(key) | AuthMode::OpenAi(key) | AuthMode::DeepSeek(key) | AuthMode::Mistral(key) => key,
        };
        !key.is_empty() && text.contains(key)
    }

    pub fn enable_mistral_debug(&mut self, directory: std::path::PathBuf, tools: Vec<ToolDef>) {
        self.mistral_debug = Some(Arc::new(mistral_debug::MistralDebug::new(directory, tools)));
    }

    /// Test-only: build a client whose requests target `base_url` instead
    /// of the Anthropic endpoint (used to force fast failures in tests).
    #[cfg(test)]
    pub fn with_test_base_url(api_key: String, base_url: String) -> Self {
        Self::with_test_auth(AuthMode::ApiKey(api_key), base_url)
    }

    #[cfg(test)]
    pub(crate) fn with_test_auth(auth: AuthMode, base_url: String) -> Self {
        let mut c = Self::with_auth(auth);
        c.api_url_override = Some(base_url);
        c
    }

    pub fn set_api_key(&mut self, key: String) {
        self.auth = AuthMode::ApiKey(key);
    }

    pub fn set_auth(&mut self, auth: AuthMode) {
        self.auth = auth;
    }

    pub(crate) fn set_model_catalog(&mut self, catalog: Arc<ModelCatalog>) {
        self.catalog = catalog;
    }

    pub fn set_model_preferences(&mut self, preferences: ModelPreferences) {
        self.preferences = preferences;
    }

    pub fn has_api_key(&self) -> bool {
        self.has_auth()
    }

    pub fn has_auth(&self) -> bool {
        match &self.auth {
            AuthMode::ApiKey(key) => !key.is_empty() || env_api_url().is_some(),
            AuthMode::OpenAi(key) | AuthMode::DeepSeek(key) | AuthMode::Mistral(key) => {
                !key.is_empty()
            }
        }
    }

    pub fn auth(&self) -> &AuthMode {
        &self.auth
    }

    pub fn auth_mode_name(&self) -> &str {
        match &self.auth {
            AuthMode::ApiKey(_) => "api_key",
            AuthMode::OpenAi(_) => "openai_api_key",
            AuthMode::DeepSeek(_) => "deepseek_api_key",
            AuthMode::Mistral(_) => "mistral_api_key",
        }
    }

    pub fn provider(&self) -> Provider {
        match &self.auth {
            AuthMode::ApiKey(_) => Provider::Anthropic,
            AuthMode::OpenAi(_) => Provider::OpenAi,
            AuthMode::DeepSeek(_) => Provider::DeepSeek,
            AuthMode::Mistral(_) => Provider::Mistral,
        }
    }

    pub fn provider_name(&self) -> &'static str {
        match self.provider() {
            Provider::Anthropic => "Claude",
            Provider::OpenAi => "OpenAI",
            Provider::DeepSeek => "DeepSeek",
            Provider::Mistral => "Mistral",
        }
    }

    /// Get the API URL (env override takes priority, else Anthropic direct).
    fn api_url(&self) -> String {
        #[cfg(test)]
        if let Some(url) = &self.api_url_override {
            return format!("{}/v1/messages", url.trim_end_matches('/'));
        }
        if let Some(url) = (!self.portable_transport).then(env_api_url).flatten() {
            return format!("{}/v1/messages", url.trim_end_matches('/'));
        }
        ANTHROPIC_API_URL.to_string()
    }

    fn direct_url(&self, provider: Provider) -> String {
        let (origin, path) = match provider {
            Provider::DeepSeek => ("https://api.deepseek.com", "/chat/completions"),
            Provider::Mistral => ("https://api.mistral.ai", "/v1/chat/completions"),
            _ => ("https://api.openai.com", "/v1/responses"),
        };
        #[cfg(test)]
        let origin = self
            .api_url_override
            .as_deref()
            .unwrap_or(origin)
            .trim_end_matches('/');
        format!("{origin}{path}")
    }

    #[cfg(test)]
    pub async fn generate_title(&self, user_message: &str, locale: Option<&str>) -> Result<String> {
        let mut instructions = "Generate a short title (max 6 words) for a computer support session based on the user's message. Output only the title, nothing else. No quotes.".to_string();
        if let Some(language) = locale.and_then(crate::agent::prompts::response_language) {
            instructions.push_str(&format!(" Write the title in {language}."));
        }
        let body = ApiRequest {
            model: effective_model_or(TITLE_MODEL),
            max_tokens: 30,
            system: system_text(&instructions),
            messages: vec![Message {
                reasoning: None,
                role: "user".to_string(),
                content: MessageContent::Text(user_message.to_string()),
            }],
            tools: vec![],
        };

        let response = self.request(body, false).await?;

        let title = response
            .content
            .iter()
            .find_map(|b| match b {
                ResponseBlock::Text { text } => Some(text.trim().to_string()),
                _ => None,
            })
            .unwrap_or_else(|| user_message.chars().take(60).collect());

        Ok(title)
    }

    /// Generate a brief session summary using Haiku.
    pub async fn generate_session_summary(&self, messages_text: &str) -> Result<String> {
        let body = ApiRequest {
            model: effective_model_or(TITLE_MODEL),
            max_tokens: 200,
            system: system_text("Summarize this IT support session in 2-3 short bullet points. Focus on: what was the problem, what was done, and the outcome. Be concise. Use plain language."),
            messages: vec![Message {
                reasoning: None,
                role: "user".to_string(),
                content: MessageContent::Text(messages_text.to_string()),
            }],
            tools: vec![],
        };

        let response = self.request(body, false).await?;

        let summary = response
            .content
            .iter()
            .find_map(|b| match b {
                ResponseBlock::Text { text } => Some(text.trim().to_string()),
                _ => None,
            })
            .unwrap_or_else(|| "Session completed.".to_string());

        Ok(summary)
    }

    /// Compress earlier session history into a durable diagnostic handoff.
    pub async fn generate_context_summary(
        &self,
        existing_summary: Option<&str>,
        messages_text: &str,
    ) -> Result<String> {
        let mut prompt = String::from(
            "Compress this older IT support session history into a concise handoff for the main model.\n\
             Preserve only durable facts the assistant still needs:\n\
             - current diagnosis or strongest working theory\n\
             - notable tool findings and error messages\n\
             - actions already taken and their results\n\
             - pending user follow-up or approval state if mentioned\n\
             - dead ends worth avoiding repeating\n\
             Omit chit-chat, duplicated logs, and routine command output.\n\
             Use Markdown with these sections when relevant:\n\
             ## Current state\n\
             ## Actions taken\n\
             ## Pending / watch-outs\n\
             Keep it compact and factual.\n",
        );

        if let Some(existing) = existing_summary.filter(|s| !s.trim().is_empty()) {
            prompt.push_str("\nExisting compressed summary:\n");
            prompt.push_str(existing);
            prompt.push_str("\n\nMerge the new history into that summary and return a single updated summary.\n");
        }

        let body = ApiRequest {
            model: context_summary_model(),
            max_tokens: 500,
            system: system_text(&prompt),
            messages: vec![Message {
                reasoning: None,
                role: "user".to_string(),
                content: MessageContent::Text(messages_text.to_string()),
            }],
            tools: vec![],
        };

        let response = self.request(body, false).await?;

        let summary = response
            .content
            .iter()
            .find_map(|b| match b {
                ResponseBlock::Text { text } => Some(text.trim().to_string()),
                _ => None,
            })
            .unwrap_or_default();

        Ok(summary)
    }

    /// Analyze diagnostic tool output using Haiku to determine if it's noteworthy.
    pub async fn analyze_diagnostics(
        &self,
        category: &str,
        tool_output: &str,
    ) -> Result<DiagnosticAnalysis> {
        let system = format!(
            "You are a conservative IT health monitor analyzing {} diagnostics.\n\
             Only flag genuinely concerning issues:\n\
             - Disk usage >90% or a single reclaimable folder >5GB\n\
             - Recent crash reports (<24h) for user-facing apps\n\
             - A process consuming >90% CPU persistently\n\
             - Critically low RAM (<500MB free) while idle\n\n\
             Respond in exactly this JSON format (no markdown, no extra text):\n\
             {{\"noteworthy\": true/false, \"headline\": \"~60 char summary\", \"detail\": \"1-2 sentence explanation\"}}\n\n\
             If nothing is concerning, set noteworthy to false with empty headline and detail.",
            category
        );

        let body = ApiRequest {
            model: effective_model_or(TITLE_MODEL),
            max_tokens: 200,
            system: system_text(&system),
            messages: vec![Message {
                reasoning: None,
                role: "user".to_string(),
                content: MessageContent::Text(tool_output.to_string()),
            }],
            tools: vec![],
        };

        let response = self.request(body, false).await?;

        let text = response
            .content
            .iter()
            .find_map(|b| match b {
                ResponseBlock::Text { text } => Some(text.trim().to_string()),
                _ => None,
            })
            .unwrap_or_default();

        // Strip markdown code fences if Haiku wrapped the response.
        let cleaned = strip_markdown_fences(&text);

        // Parse the JSON response from Haiku.
        let analysis: DiagnosticAnalysis =
            serde_json::from_str(&cleaned).unwrap_or(DiagnosticAnalysis {
                noteworthy: false,
                headline: String::new(),
                detail: String::new(),
            });

        Ok(analysis)
    }

    /// Triage failing health checks and pick the best playbook to run.
    pub async fn triage_health_issues(
        &self,
        failing_checks_json: &str,
        available_playbooks_json: &str,
    ) -> Result<TriageResult> {
        let system = "You are Noah's auto-heal triage. Given failing health checks and available playbooks, \
            pick the single most impactful playbook to run. Only pick if you are confident the playbook \
            will fix the issue. Prefer safe, reversible fixes. If no playbook is a confident match, \
            set should_heal to false.\n\n\
            Respond in exactly this JSON format (no markdown, no extra text):\n\
            {\"should_heal\": true/false, \"playbook_slug\": \"slug-here\", \"check_id\": \"check.id.here\", \"reason\": \"why this playbook fixes this check\"}";

        let os_name = if cfg!(target_os = "macos") {
            "macOS"
        } else if cfg!(target_os = "windows") {
            "Windows"
        } else {
            "Linux"
        };

        let user_msg = format!(
            "Device OS: {}\n\nFailing health checks:\n{}\n\nAvailable playbooks:\n{}",
            os_name, failing_checks_json, available_playbooks_json,
        );

        let body = ApiRequest {
            model: effective_model_or(TITLE_MODEL),
            max_tokens: 300,
            system: system_text(system),
            messages: vec![Message {
                reasoning: None,
                role: "user".to_string(),
                content: MessageContent::Text(user_msg),
            }],
            tools: vec![],
        };

        let response = self.request(body, false).await?;

        let text = response
            .content
            .iter()
            .find_map(|b| match b {
                ResponseBlock::Text { text } => Some(text.trim().to_string()),
                _ => None,
            })
            .unwrap_or_default();

        let cleaned = strip_markdown_fences(&text);

        let result: TriageResult = serde_json::from_str(&cleaned).unwrap_or(TriageResult {
            should_heal: false,
            playbook_slug: String::new(),
            check_id: String::new(),
            reason: String::new(),
        });

        Ok(result)
    }

    pub async fn send_message(
        &self,
        messages: Vec<Message>,
        tools: Vec<ToolDef>,
        system: Vec<crate::agent::prompts::SystemBlock>,
        repair_budget: &mut u8,
        cancelled: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Response> {
        super::usage_meter::reserve_iteration()?;
        let mistral = self.provider() == Provider::Mistral;
        let repair_enabled = mistral
            && chat_completions::is_mistral_nano(self.preferences.model.as_deref())
            && !tools.is_empty();
        let initial_system_len = system.len();
        let model = if self.provider() == Provider::Anthropic {
            self.preferences.model.clone().unwrap_or_else(effective_model)
        } else {
            effective_model()
        };
        let mut body = ApiRequest {
            model,
            max_tokens: MAX_TOKENS,
            system,
            messages,
            tools,
        };
        let mut repairing = false;
        loop {
            let result = self.request_once(&body, true, repairing).await;
            let Err(error) = &result else { return result };
            let Some(rejection) = error.downcast_ref::<chat_completions::ToolArgumentsError>() else {
                return result;
            };
            if let Some(debug) = self.mistral_debug.as_ref().filter(|_| mistral) {
                debug.record_tool_rejection(rejection, repairing);
            }
            if !repair_enabled || *repair_budget == 0
                || cancelled.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst))
            {
                return result;
            }
            *repair_budget -= 1;
            // Do not replay rejected output or execute any part of that response.
            // Replace the previous correction so follow-ups don't accumulate tokens.
            body.system.truncate(initial_system_len);
            body.system.extend(system_text(&format!(
                "Regenerate your response for the same task. Correct the arguments for {} ({}). Follow the original tool schema.",
                rejection.tool, rejection.issue,
            )));
            repairing = true;
        }
    }

    async fn request(&self, body: ApiRequest, main: bool) -> Result<Response> {
        self.request_once(&body, main, false).await
    }

    async fn request_once(&self, body: &ApiRequest, main: bool, repairing: bool) -> Result<Response> {
        let provider = self.provider();
        let model_override = self.preferences.model.as_deref().filter(|_| main);
        let thinking = main && self.preferences.reasoning;
        let mut requested_model = body.model.clone();
        let mut diagnostic_request = None;
        let builder = match &self.auth {
            AuthMode::ApiKey(key) => (if self.portable_transport {
                self.direct_client.as_ref().context("Could not initialize direct HTTPS")?
            } else {
                &self.client
            }).post(self.api_url())
                .header("anthropic-version", API_VERSION)
                .header("x-api-key", key)
                .json(body),
            AuthMode::OpenAi(key) | AuthMode::DeepSeek(key) | AuthMode::Mistral(key) => {
                let payload = match provider {
                    Provider::DeepSeek | Provider::Mistral => {
                        let env = if provider == Provider::Mistral {
                            "MISTRAL_API_KEY"
                        } else {
                            "DEEPSEEK_API_KEY"
                        };
                        anyhow::ensure!(!key.is_empty(), "Set {env} and restart Noah.");
                        let mut payload = chat_completions::request_body(
                            provider,
                            body,
                            self.preferences.model.as_deref(),
                            thinking,
                            key,
                        )?;
                        if provider == Provider::Mistral
                            && !self.preferences.supports_reasoning(provider, &self.catalog)
                        {
                            if let Some(fields) = payload.as_object_mut() {
                                fields.remove("reasoning_effort");
                            }
                        }
                        payload
                    }
                    _ => {
                        anyhow::ensure!(!key.is_empty(), "Set OPENAI_API_KEY and restart Noah.");
                        openai::request_body(body, main, model_override, key)?
                    }
                };
                if let Some(model) = payload["model"].as_str() {
                    requested_model = model.to_string();
                }
                if provider == Provider::Mistral && self.mistral_debug.is_some() {
                    diagnostic_request = Some(payload.clone());
                }
                self.direct_client
                    .as_ref()
                    .context("Could not initialize the provider HTTP client")?
                    .post(self.direct_url(provider))
                    .bearer_auth(key)
                    .json(&payload)
            }
        };
        let record_debug = |status, response: &Value| {
            if let Some((debug, request)) = self.mistral_debug.as_ref().zip(diagnostic_request.as_ref()) {
                debug.record(request, main, status, response);
            }
        };
        let max_retries = match (provider, main && !repairing) {
            (Provider::DeepSeek | Provider::Mistral, true) => 1,
            (_, true) => 3,
            _ => 0,
        };
        let mut last_error: Option<anyhow::Error> = None;

        let request = builder.try_clone().context("Could not prepare provider request")?.build()?;
        let request_bytes = request.body().and_then(reqwest::Body::as_bytes).map_or(0, <[u8]>::len);

        for attempt in 0..=max_retries {
            if attempt > 0 {
                // Exponential backoff: 1s, 2s, 4s
                let delay = std::time::Duration::from_secs(1 << (attempt - 1));
                tokio::time::sleep(delay).await;
            }

            let reserved = super::usage_meter::reserve_request(request_bytes, body.max_tokens)?;
            let resp = match builder
                .try_clone()
                .context("Could not prepare provider request")?
                .send()
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    record_debug(None, &Value::Null);
                    let provider_name = self.provider_name();
                    let message = if error.is_timeout() {
                        format!("{provider_name} is taking too long to respond. Please try again.")
                    } else {
                        format!("Can't reach {provider_name} — check your internet connection.")
                    };
                    super::usage_meter::record(provider, &requested_model, &Value::Null, reserved);
                    if matches!(provider, Provider::DeepSeek | Provider::Mistral)
                        && !error.is_connect()
                    {
                        anyhow::bail!("{message}");
                    }
                    last_error = Some(anyhow::anyhow!(message));
                    continue;
                }
            };

            let status = resp.status();
            if status.is_success() {
                let payload = match resp.json::<Value>().await {
                    Ok(payload) => payload,
                    Err(_) => {
                        super::usage_meter::record(provider, &requested_model, &Value::Null, reserved);
                        record_debug(Some(status.as_u16()), &Value::Null);
                        anyhow::bail!("Invalid {} response JSON", self.provider_name());
                    }
                };
                record_debug(Some(status.as_u16()), &payload);
                super::usage_meter::record(provider, &requested_model, &payload, reserved);
                return match &self.auth {
                    AuthMode::OpenAi(key) => openai::parse_response(payload, body, key),
                    AuthMode::DeepSeek(key) | AuthMode::Mistral(key) => {
                        chat_completions::parse_response(provider, payload, body, thinking, key)
                    }
                    AuthMode::ApiKey(_) => serde_json::from_value(payload)
                        .context("Failed to parse Anthropic API response"),
                };
            }

            let error_body = resp.text().await.unwrap_or_default();
            let usage_payload = serde_json::from_str::<Value>(&error_body).unwrap_or(Value::Null);
            record_debug(Some(status.as_u16()), &usage_payload);
            super::usage_meter::record(provider, &requested_model, &usage_payload, reserved);

            if (main || provider != Provider::Anthropic)
                && is_context_limit_error(status, &error_body)
            {
                if provider != Provider::Anthropic {
                    anyhow::bail!(
                        "Context limit exceeded: {} rejected the input length",
                        self.provider_name()
                    );
                }
                anyhow::bail!("Context limit exceeded: {}", error_body);
            }

            let (retryable, mut friendly) = match provider {
                Provider::OpenAi => (
                    status.as_u16() == 429 || status.is_server_error(),
                    openai::api_error(status),
                ),
                Provider::DeepSeek | Provider::Mistral => (
                    matches!(status.as_u16(), 429 | 503),
                    chat_completions::api_error(provider, status),
                ),
                Provider::Anthropic => (
                    matches!(status.as_u16(), 429 | 500 | 502 | 503 | 529),
                    friendly_api_error(status, &error_body),
                ),
            };

            if provider == Provider::Mistral && matches!(status.as_u16(), 400 | 422) {
                if let Some(detail) = chat_completions::mistral_error_detail(&usage_payload) {
                    friendly.push_str(&format!(" {detail}."));
                }
                if main {
                    if self.mistral_debug.is_some() {
                        friendly.push_str(" See mistral-chat-error.json in the local app data directory.");
                    } else {
                        friendly.push_str(" Enable NOAH_MISTRAL_DEBUG=1 at launch for a local diagnostic.");
                    }
                }
            }

            if !retryable || attempt == max_retries {
                anyhow::bail!("{}", friendly);
            }

            last_error = Some(anyhow::anyhow!("{}", friendly));
        }

        Err(last_error.unwrap_or_else(|| anyhow::anyhow!("Request failed after retries")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_friendly_api_error_401() {
        let msg = friendly_api_error(reqwest::StatusCode::UNAUTHORIZED, "");
        assert!(
            msg.contains("API key"),
            "401 should mention API key: {}",
            msg
        );
        assert!(
            msg.contains("Settings"),
            "401 should point user to Settings: {}",
            msg
        );
    }

    #[test]
    fn test_friendly_api_error_401_ignores_legacy_auth_body() {
        let body = r#"{"error":"expired","reason":"token_expired","legacy_code":"NOAH-ABCD-1234"}"#;
        let msg = friendly_api_error(reqwest::StatusCode::UNAUTHORIZED, body);
        assert!(
            msg.contains("API key"),
            "401 with legacy auth body should still mention API key: {}",
            msg
        );
        assert!(
            !msg.contains("NOAH-ABCD-1234"),
            "401 should not surface legacy codes: {}",
            msg
        );
    }

    #[test]
    fn test_friendly_api_error_429() {
        let msg = friendly_api_error(reqwest::StatusCode::TOO_MANY_REQUESTS, "");
        assert!(
            msg.contains("Too many requests") || msg.contains("rate-limited"),
            "429 should mention rate limit: {}",
            msg
        );
    }

    #[test]
    fn test_friendly_api_error_500() {
        let msg = friendly_api_error(reqwest::StatusCode::INTERNAL_SERVER_ERROR, "");
        assert!(
            msg.contains("temporary issues") || msg.contains("try again"),
            "500 should be friendly: {}",
            msg
        );
    }

    #[test]
    fn test_friendly_api_error_502() {
        let msg = friendly_api_error(reqwest::StatusCode::BAD_GATEWAY, "");
        assert!(
            msg.contains("Claude") || msg.contains("temporary"),
            "502 should be friendly: {}",
            msg
        );
    }

    #[test]
    fn test_friendly_api_error_503() {
        let msg = friendly_api_error(reqwest::StatusCode::SERVICE_UNAVAILABLE, "");
        assert!(
            msg.contains("temporary issues"),
            "503 should be friendly: {}",
            msg
        );
    }

    #[test]
    fn test_friendly_api_error_529_overloaded() {
        let msg = friendly_api_error(reqwest::StatusCode::from_u16(529).unwrap(), "");
        assert!(
            msg.contains("overloaded"),
            "529 should mention overloaded: {}",
            msg
        );
    }

    #[test]
    fn test_friendly_api_error_unknown_includes_status() {
        let msg = friendly_api_error(reqwest::StatusCode::IM_A_TEAPOT, "brew coffee");
        assert!(
            msg.contains("418"),
            "Unknown error should include status code: {}",
            msg
        );
        assert!(
            msg.contains("brew coffee"),
            "Unknown error should include body: {}",
            msg
        );
    }

    #[test]
    fn test_friendly_api_error_403() {
        let msg = friendly_api_error(reqwest::StatusCode::FORBIDDEN, "");
        assert!(
            msg.contains("permission"),
            "403 should mention permission: {}",
            msg
        );
    }

    #[test]
    fn test_client_has_timeout() {
        // Verify the client is constructed with a timeout (it won't use default infinite).
        let client = LlmClient::new("test-key".to_string());
        assert!(client.has_api_key());
        // Can't introspect reqwest timeout, but at least verify construction doesn't panic.
    }

    #[test]
    fn test_client_set_and_check_api_key() {
        let mut client = LlmClient::new(String::new());
        assert!(!client.has_api_key());
        client.set_api_key("sk-ant-test".to_string());
        assert!(client.has_api_key());
    }

    // ── DiagnosticAnalysis parsing tests ──────────────────────────────

    #[test]
    fn test_diagnostic_analysis_parses_noteworthy() {
        let json = r#"{"noteworthy": true, "headline": "Disk 95% full", "detail": "Your main drive has only 12GB free."}"#;
        let analysis: DiagnosticAnalysis = serde_json::from_str(json).unwrap();
        assert!(analysis.noteworthy);
        assert_eq!(analysis.headline, "Disk 95% full");
        assert_eq!(analysis.detail, "Your main drive has only 12GB free.");
    }

    #[test]
    fn test_diagnostic_analysis_parses_not_noteworthy() {
        let json = r#"{"noteworthy": false, "headline": "", "detail": ""}"#;
        let analysis: DiagnosticAnalysis = serde_json::from_str(json).unwrap();
        assert!(!analysis.noteworthy);
        assert!(analysis.headline.is_empty());
    }

    #[test]
    fn test_diagnostic_analysis_malformed_json_fallback() {
        // The analyze_diagnostics method uses unwrap_or on parse failure.
        // Verify the fallback works.
        let bad_json = "This is not JSON at all";
        let analysis: DiagnosticAnalysis =
            serde_json::from_str(bad_json).unwrap_or(DiagnosticAnalysis {
                noteworthy: false,
                headline: String::new(),
                detail: String::new(),
            });
        assert!(!analysis.noteworthy);
    }

    #[test]
    fn test_diagnostic_analysis_missing_fields_fails() {
        // Partial JSON should fail to parse (all fields are required).
        let partial = r#"{"noteworthy": true}"#;
        let result: Result<DiagnosticAnalysis, _> = serde_json::from_str(partial);
        assert!(result.is_err());
    }

    #[test]
    fn test_diagnostic_analysis_extra_fields_ignored() {
        // Haiku might include extra fields — serde should ignore them.
        let json = r#"{"noteworthy": false, "headline": "", "detail": "", "confidence": 0.9}"#;
        let analysis: DiagnosticAnalysis = serde_json::from_str(json).unwrap();
        assert!(!analysis.noteworthy);
    }

    #[test]
    fn test_diagnostic_analysis_with_markdown_fenced_json() {
        // Haiku sometimes wraps its response in ```json ... ```.
        // Verify strip_markdown_fences handles this.
        let fenced =
            "```json\n{\"noteworthy\": true, \"headline\": \"test\", \"detail\": \"x\"}\n```";
        let cleaned = strip_markdown_fences(fenced);
        let analysis: DiagnosticAnalysis = serde_json::from_str(&cleaned).unwrap();
        assert!(analysis.noteworthy);
        assert_eq!(analysis.headline, "test");
    }

    #[test]
    fn test_strip_markdown_fences_plain_json() {
        let plain = r#"{"noteworthy": false, "headline": "", "detail": ""}"#;
        let cleaned = strip_markdown_fences(plain);
        assert_eq!(cleaned, plain);
    }

    #[test]
    fn test_strip_markdown_fences_bare_backticks() {
        let fenced = "```\n{\"noteworthy\": true, \"headline\": \"a\", \"detail\": \"b\"}\n```";
        let cleaned = strip_markdown_fences(fenced);
        let analysis: DiagnosticAnalysis = serde_json::from_str(&cleaned).unwrap();
        assert!(analysis.noteworthy);
    }

    #[test]
    fn test_strip_markdown_fences_with_whitespace() {
        let fenced =
            "  ```json\n{\"noteworthy\": false, \"headline\": \"\", \"detail\": \"\"}\n```  ";
        let cleaned = strip_markdown_fences(fenced);
        let analysis: DiagnosticAnalysis = serde_json::from_str(&cleaned).unwrap();
        assert!(!analysis.noteworthy);
    }

    #[test]
    fn test_no_raw_error_messages() {
        // All mapped status codes should NOT contain "Anthropic API error" (the old raw format).
        for status in [401u16, 403, 429, 500, 502, 503, 529] {
            let msg =
                friendly_api_error(reqwest::StatusCode::from_u16(status).unwrap(), "raw body");
            assert!(
                !msg.contains("Anthropic API error"),
                "Status {} should not show raw error: {}",
                status,
                msg
            );
        }
    }

    #[test]
    fn test_is_context_limit_error_detects_context_window_failures() {
        assert!(is_context_limit_error(
            reqwest::StatusCode::BAD_REQUEST,
            "prompt is too long for the model context window"
        ));
        assert!(is_context_limit_error(
            reqwest::StatusCode::PAYLOAD_TOO_LARGE,
            "maximum context length exceeded"
        ));
        assert!(!is_context_limit_error(
            reqwest::StatusCode::BAD_REQUEST,
            "invalid request body"
        ));
    }

    #[test]
    fn test_context_summary_model_uses_haiku() {
        assert_eq!(context_summary_model(), TITLE_MODEL);
    }
}
