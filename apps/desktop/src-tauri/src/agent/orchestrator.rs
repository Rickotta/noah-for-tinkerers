use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{oneshot, Mutex};
use uuid::Uuid;

use noah_tools::SafetyTier;

use crate::agent::llm_client::{
    is_context_limit_error, AuthMode, ContentBlock, LlmClient, Message, MessageContent, Provider,
    ResponseBlock,
};
use crate::agent::prompts;
use crate::agent::tool_router::ToolRouter;
use crate::knowledge;
use crate::playbooks::{
    content_hash, PlaybookRunTracker, PlaybookSource, PlaybookState, TriggerContext,
};
use crate::safety::journal;
use crate::ui_tools;

/// A pending approval that the frontend must accept or deny.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub approval_id: String,
    pub tool_name: String,
    pub description: String,
    pub parameters: Value,
    /// Plain-language reason from the LLM explaining why this action is needed.
    pub reason: String,
}

/// A debug event emitted to the frontend for observability.
#[derive(Debug, Clone, Serialize)]
struct DebugEvent {
    timestamp: String,
    event_type: String,
    summary: String,
    detail: Value,
}

fn emit_debug<R: tauri::Runtime>(
    app_handle: &tauri::AppHandle<R>,
    event_type: &str,
    summary: &str,
    detail: Value,
) {
    use tauri::Emitter;

    let event = DebugEvent {
        timestamp: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        event_type: event_type.to_string(),
        summary: summary.to_string(),
        detail,
    };
    let _ = app_handle.emit("debug-log", &event);
}

/// Session state kept in memory.
pub struct Session {
    pub id: String,
    pub messages: Vec<Message>,
    pub compressed_summary: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// Active playbook state for progress tracking. Set when `activate_playbook` is called.
    pub playbook: Option<PlaybookState>,
    /// Ephemeral secret store for secure_input values. Keyed by `secret_name`.
    /// Values never enter LLM context. Cleared when session ends.
    pub secrets: HashMap<String, String>,
    /// User's preferred locale (e.g. "en", "zh"). Used to hint the LLM response language.
    pub locale: Option<String>,
    /// Session mode: "default" for normal chat, "learn" for knowledge-creation flow.
    pub mode: String,
    /// Trigger context for playbook observability (set before session starts for auto-heal/fleet).
    pub trigger_context: Option<TriggerContext>,
    /// Run tracker for playbook observability. Created when activate_playbook fires.
    pub run_tracker: Option<PlaybookRunTracker>,
}

pub struct Orchestrator {
    llm: LlmClient,
    router: ToolRouter,
    sessions: HashMap<String, Session>,
    /// Pending approval channels: approval_id -> oneshot sender (true = approved).
    pending_approvals: PendingApprovals,
    os_context: String,
    db: Arc<Mutex<rusqlite::Connection>>,
    /// Path to the knowledge directory for building the live TOC (includes `playbooks/`).
    knowledge_dir: std::path::PathBuf,
    portable: bool,
    /// Set to true to cancel the current agentic loop.
    cancelled: Arc<AtomicBool>,
    /// Inspect-before-delete state: session_id -> set of inspected paths
    /// (normalised). A delete inside a protected tree is held back until the
    /// target (or an ancestor within the tree) appears here. See
    /// `docs/safety-policy.md`. Interior-mutable because `execute_tool` runs
    /// behind `&self`.
    inspected_paths: Arc<Mutex<HashMap<String, HashSet<String>>>>,
}

pub type PendingApprovals = Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>;

const ESTIMATED_MAX_CONTEXT_TOKENS: usize = 160_000;
const CONTEXT_SOFT_THRESHOLD_TOKENS: usize = ESTIMATED_MAX_CONTEXT_TOKENS * 4 / 5;
const CONTEXT_HARD_THRESHOLD_TOKENS: usize = ESTIMATED_MAX_CONTEXT_TOKENS * 9 / 10;
const RECENT_MESSAGES_TO_KEEP: usize = 6;
const MAX_SUMMARY_INPUT_CHARS: usize = 48_000;
const FALLBACK_SUMMARY_EXCERPT_CHARS: usize = 1_600;

impl Orchestrator {
    pub fn new(
        llm: LlmClient,
        router: ToolRouter,
        os_context: String,
        pending_approvals: PendingApprovals,
        db: Arc<Mutex<rusqlite::Connection>>,
        knowledge_dir: std::path::PathBuf,
    ) -> Self {
        Self {
            llm,
            router,
            sessions: HashMap::new(),
            pending_approvals,
            os_context,
            db,
            knowledge_dir,
            portable: false,
            cancelled: Arc::new(AtomicBool::new(false)),
            inspected_paths: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    // ── Session management ─────────────────────────────────────────────

    pub fn create_session(&mut self) -> String {
        let id = Uuid::new_v4().to_string();
        let session = Session {
            id: id.clone(),
            messages: Vec::new(),
            compressed_summary: None,
            created_at: chrono::Utc::now(),
            playbook: None,
            secrets: HashMap::new(),
            locale: None,
            mode: "default".to_string(),
            trigger_context: None,
            run_tracker: None,
        };
        self.sessions.insert(id.clone(), session);
        id
    }

    /// Set trigger context on a session (call before sending the activate message).
    pub fn set_trigger_context(&mut self, session_id: &str, ctx: TriggerContext) {
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.trigger_context = Some(ctx);
        }
    }

    /// Take the run tracker out of the session (consuming it for reporting).
    pub fn take_run_tracker(&mut self, session_id: &str) -> Option<PlaybookRunTracker> {
        self.sessions
            .get_mut(session_id)
            .and_then(|s| s.run_tracker.take())
    }

    /// Store a secret value from a secure_input response. Never enters LLM context.
    pub fn store_secret(&mut self, session_id: &str, name: &str, value: &str) {
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.secrets.insert(name.to_string(), value.to_string());
        }
    }

    /// Retrieve a stored secret by name (for write_secret tool).
    pub fn get_secret(&self, session_id: &str, name: &str) -> Option<String> {
        self.sessions
            .get(session_id)
            .and_then(|s| s.secrets.get(name).cloned())
    }

    pub fn enable_portable(&mut self) {
        self.portable = true;
    }

    pub fn set_locale(&mut self, session_id: &str, locale: &str) {
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.locale = Some(locale.to_string());
        }
    }

    pub fn get_locale(&self, session_id: &str) -> Option<String> {
        self.sessions.get(session_id).and_then(|s| s.locale.clone())
    }

    pub fn set_mode(&mut self, session_id: &str, mode: &str) {
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.mode = mode.to_string();
        }
    }

    pub fn get_session(&self, session_id: &str) -> Option<&Session> {
        self.sessions.get(session_id)
    }

    pub fn end_session(&mut self, session_id: &str) -> bool {
        // Drop the inspect-before-delete state for this session. `try_lock`
        // keeps this sync fn non-blocking; a momentary contention just defers
        // cleanup, which is harmless (the session id won't be reused).
        if let Ok(mut map) = self.inspected_paths.try_lock() {
            map.remove(session_id);
        }
        self.sessions.remove(session_id).is_some()
    }

    pub fn set_api_key(&mut self, key: String) {
        self.llm.set_api_key(key);
    }

    pub fn set_auth(&mut self, auth: crate::agent::llm_client::AuthMode) {
        self.llm.set_auth(auth);
    }

    pub fn set_model_preferences(&mut self, preferences: super::llm_client::ModelPreferences) {
        self.llm.set_model_preferences(preferences);
    }

    pub fn has_api_key(&self) -> bool {
        self.llm.has_auth()
    }

    pub fn auth(&self) -> &AuthMode {
        self.llm.auth()
    }

    pub fn provider(&self) -> Provider {
        self.llm.provider()
    }

    pub fn auth_mode_name(&self) -> &str {
        self.llm.auth_mode_name()
    }

    /// Get a clone of the LLM client for background tasks (e.g. title generation).
    pub fn llm_clone(&self) -> LlmClient {
        self.llm.clone()
    }

    /// Generate a session summary using Haiku.
    pub async fn generate_session_summary(&self, transcript: &str) -> anyhow::Result<String> {
        self.llm.generate_session_summary(transcript).await
    }

    // ── Approval flow ──────────────────────────────────────────────────

    /// Resolve a pending approval. Returns false if the approval_id was not found.
    pub async fn resolve_approval(&self, approval_id: &str, approved: bool) -> bool {
        let mut pending = self.pending_approvals.lock().await;
        if let Some(sender) = pending.remove(approval_id) {
            let _ = sender.send(approved);
            true
        } else {
            false
        }
    }

    /// Signal cancellation of the current agentic loop.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// Get a clone of the cancellation flag for external cancellation.
    pub fn cancelled_flag(&self) -> Arc<AtomicBool> {
        self.cancelled.clone()
    }

    #[cfg(windows)]
    pub(crate) fn share_cancelled_flag(&mut self, cancelled: Arc<AtomicBool>) {
        self.cancelled = cancelled;
    }

    pub(crate) async fn restore_session_if_needed(&mut self, session_id: &str) -> Result<()> {
        if self.sessions.contains_key(session_id) {
            return Ok(());
        }

        let conn = self.db.lock().await;
        let session_record = journal::get_session(&conn, session_id)
            .context("Failed to load session metadata from database")?;

        let Some(session_record) = session_record else {
            anyhow::bail!("Session not found: {}", session_id);
        };

        let messages = if session_record
            .compressed_summary
            .as_deref()
            .is_some_and(|summary| !summary.trim().is_empty())
        {
            journal::get_recent_messages(&conn, session_id, RECENT_MESSAGES_TO_KEEP)
                .context("Failed to load recent session messages from database")?
        } else {
            journal::get_messages(&conn, session_id)
                .context("Failed to load session messages from database")?
        };
        drop(conn);

        let restored_messages: Vec<Message> = messages
            .iter()
            .map(|record| Message {
                reasoning: None,
                role: record.role.clone(),
                content: MessageContent::Text(record.content.clone()),
            })
            .collect();

        let created_at = chrono::DateTime::parse_from_rfc3339(&session_record.created_at)
            .map(|dt| dt.with_timezone(&chrono::Utc))
            .unwrap_or_else(|_| chrono::Utc::now());

        let session = Session {
            id: session_id.to_string(),
            messages: restored_messages,
            compressed_summary: session_record.compressed_summary,
            created_at,
            playbook: None,
            secrets: HashMap::new(),
            locale: None,
            mode: "default".to_string(),
            trigger_context: None,
            run_tracker: None,
        };
        self.sessions.insert(session_id.to_string(), session);
        Ok(())
    }

    // ── Agentic loop ───────────────────────────────────────────────────

    /// Send a user message and run the agentic loop until a text response
    /// is produced. The `app_handle` is used to emit approval-request events
    /// and the `db` connection is used to record changes in the journal.
    pub async fn send_message<R: tauri::Runtime>(
        &mut self,
        session_id: &str,
        user_message: &str,
        app_handle: &tauri::AppHandle<R>,
        db: &tokio::sync::Mutex<rusqlite::Connection>,
    ) -> Result<String> {
        self.restore_session_if_needed(session_id).await?;

        // Add the user message to history.
        {
            let session = self.sessions.get_mut(session_id).unwrap();
            session.messages.push(Message {
                reasoning: None,
                role: "user".to_string(),
                content: MessageContent::Text(user_message.to_string()),
            });
        }

        let locale = self.sessions[session_id].locale.clone();
        let system = if self.portable {
            prompts::portable_prompt(locale.as_deref())
        } else {
            let knowledge = knowledge::knowledge_toc(&self.knowledge_dir).unwrap_or_default();
            prompts::system_prompt_blocks(
                &self.os_context, &knowledge, locale.as_deref(), &self.sessions[session_id].mode,
            )
        };
        let tool_defs = self.router.tool_definitions();

        // Reset cancellation flag at the start of each user message.
        self.cancelled.store(false, Ordering::SeqCst);

        // Accumulate text across all loop iterations so we don't lose text
        // from turns where the LLM returns both text AND tool calls.
        let mut all_text_parts: Vec<String> = Vec::new();
        let mut ui_protocol_retries = 0usize;
        let mut tool_repair_budget = 2;

        // Dead loop detection: track recent tool call signatures (name + input hash).
        // If the same signature appears 3 times, the LLM is stuck.
        let mut recent_tool_signatures: Vec<String> = Vec::new();

        let mut handle_ui_protocol_error = |reason: String| -> Option<String> {
            ui_protocol_retries += 1;
            if ui_protocol_retries >= 3 {
                let summary = if locale.as_deref() == Some("it") {
                    format!("La risposta del modello ha un formato non valido ({reason}). Riprova.")
                } else {
                    format!("I hit an internal response-format issue ({reason}). Please try again.")
                };
                return Some(json!({"kind": "info", "summary": summary}).to_string());
            }
            None
        };

        // Agentic loop: keep calling the LLM until we get a text-only response.
        loop {
            // Check for cancellation before each iteration.
            if self.cancelled.load(Ordering::SeqCst) {
                let stopped = if locale.as_deref() == Some("it") {
                    "[INFO] Operazione interrotta dall’utente."
                } else {
                    "[INFO] Stopped by user."
                };
                all_text_parts.push(stopped.to_string());
                return Ok(all_text_parts.join("\n"));
            }

            self.compress_session_context_if_needed(session_id, false)
                .await?;
            let messages = self.messages_for_llm(session_id);

            emit_debug(
                app_handle,
                "llm_request",
                &format!(
                    "Calling {} with {} messages, {} tools",
                    self.llm.provider_name(),
                    messages.len(),
                    tool_defs.len()
                ),
                json!({
                    "message_count": messages.len(),
                    "tool_count": tool_defs.len(),
                    "last_user_message_preview": user_message.chars().take(200).collect::<String>(),
                }),
            );

            let response = match self
                .llm
                .send_message(
                    messages.clone(),
                    tool_defs.clone(),
                    system.clone(),
                    &mut tool_repair_budget,
                    Some(&self.cancelled),
                )
                .await
            {
                Ok(response) => response,
                Err(err) => {
                    let err_text = err.to_string();
                    if err_text.starts_with("Context limit exceeded:")
                        || is_context_limit_error(reqwest::StatusCode::BAD_REQUEST, &err_text)
                    {
                        emit_debug(
                            app_handle,
                            "context_compression_retry",
                            "Context limit hit; compressing history and retrying",
                            json!({
                                "session_id": session_id,
                                "message_count": messages.len(),
                            }),
                        );
                        self.compress_session_context_if_needed(session_id, true)
                            .await?;
                        let retry_messages = self.messages_for_llm(session_id);
                        self.llm
                            .send_message(
                                retry_messages,
                                tool_defs.clone(),
                                system.clone(),
                                &mut tool_repair_budget,
                                Some(&self.cancelled),
                            )
                            .await?
                    } else {
                        return Err(err);
                    }
                }
            };

            // Save LLM trace for debugging.
            {
                let request_json = serde_json::to_string(&json!({
                    "message_count": messages.len(),
                    "tool_count": tool_defs.len(),
                }))
                .unwrap_or_default();
                let response_json = serde_json::to_string(&response).unwrap_or_default();
                let conn = self.db.lock().await;
                if let Err(e) =
                    journal::save_llm_trace(&conn, session_id, &request_json, &response_json)
                {
                    eprintln!("[warn] Failed to save LLM trace: {}", e);
                }
            }

            // Collect tool_use blocks and text blocks.
            let mut tool_uses: Vec<(String, String, Value)> = Vec::new();
            let mut text_parts: Vec<String> = Vec::new();

            for block in &response.content {
                match block {
                    ResponseBlock::Text { text } => {
                        text_parts.push(text.clone());
                    }
                    ResponseBlock::ToolUse { id, name, input } => {
                        tool_uses.push((id.clone(), name.clone(), input.clone()));
                    }
                }
            }

            emit_debug(
                app_handle,
                "llm_response",
                &format!(
                    "Response: {} text blocks, {} tool calls, stop={}",
                    text_parts.len(),
                    tool_uses.len(),
                    response.stop_reason.as_deref().unwrap_or("none"),
                ),
                json!({
                    "stop_reason": response.stop_reason,
                    "text_blocks": text_parts.len(),
                    "tool_calls": tool_uses.len(),
                    "text_preview": text_parts.join("\n").chars().take(500).collect::<String>(),
                    "usage": response.usage,
                }),
            );

            // Accumulate any text from this turn.
            all_text_parts.extend(text_parts);

            // Add the assistant message to history (as blocks).
            let assistant_blocks: Vec<ContentBlock> = response
                .content
                .iter()
                .map(|b| match b {
                    ResponseBlock::Text { text } => ContentBlock::Text { text: text.clone() },
                    ResponseBlock::ToolUse { id, name, input } => ContentBlock::ToolUse {
                        id: id.clone(),
                        name: name.clone(),
                        input: input.clone(),
                    },
                })
                .collect();

            {
                let session = self.sessions.get_mut(session_id).unwrap();
                session.messages.push(Message {
                    role: "assistant".to_string(),
                    reasoning: response.reasoning,
                    content: MessageContent::Blocks(assistant_blocks),
                });
            }

            // Intercept UI tool calls — exactly 1 ui_* call, no mixing with other tools.
            if !tool_uses.is_empty() {
                let ui_calls: Vec<&(String, String, Value)> = tool_uses
                    .iter()
                    .filter(|(_, name, _)| {
                        matches!(
                            name.as_str(),
                            "ui_spa" | "ui_user_question" | "ui_info" | "ui_done"
                        )
                    })
                    .collect();
                if !ui_calls.is_empty() {
                    if ui_calls.len() != tool_uses.len() || ui_calls.len() != 1 {
                        // Policy violation: mixed or multiple ui_* calls
                        let guard_msg = "Policy guard: do not mix ui_* tools with other tools or multiple ui_* tools in one turn. Use exactly one ui_* tool call as the final response step.";
                        let mut blocks = Vec::new();
                        for (id, _, _) in &tool_uses {
                            blocks.push(ContentBlock::ToolResult {
                                tool_use_id: id.clone(),
                                content: guard_msg.to_string(),
                                is_error: Some(true),
                            });
                        }
                        let session = self.sessions.get_mut(session_id).unwrap();
                        session.messages.push(Message {
                            reasoning: None,
                            role: "user".to_string(),
                            content: MessageContent::Blocks(blocks),
                        });
                        if let Some(fallback) =
                            handle_ui_protocol_error("mixed/multiple ui_* calls".to_string())
                        {
                            return Ok(fallback);
                        }
                        continue;
                    }
                    // Exactly one ui_* call — validate and return the payload
                    let (tool_use_id, name, input) = ui_calls[0];
                    match ui_tools::ui_payload_from_tool_call(name, input) {
                        Ok(payload) => {
                            // Inject playbook progress if active.
                            let payload = {
                                let session = self.sessions.get_mut(session_id).unwrap();
                                let payload = if let Some(ref mut pb) = session.playbook {
                                    if let Some(progress) = pb.progress_json() {
                                        let step_num =
                                            progress["step"].as_u64().unwrap_or(0) as u32;
                                        let step_label =
                                            progress["label"].as_str().unwrap_or("").to_string();
                                        // Parse, inject progress, re-serialize.
                                        let result = if let Ok(mut v) =
                                            serde_json::from_str::<Value>(&payload)
                                        {
                                            v["progress"] = progress;
                                            pb.advance();
                                            v.to_string()
                                        } else {
                                            pb.advance();
                                            payload
                                        };
                                        // Record step in run tracker.
                                        if let Some(ref mut tracker) = session.run_tracker {
                                            tracker.record_step(step_num, &step_label);
                                        }
                                        result
                                    } else {
                                        payload
                                    }
                                } else {
                                    payload
                                };
                                payload
                            };

                            let session = self.sessions.get_mut(session_id).unwrap();
                            session.messages.push(Message {
                                reasoning: None,
                                role: "user".to_string(),
                                content: MessageContent::Blocks(vec![ContentBlock::ToolResult {
                                    tool_use_id: tool_use_id.clone(),
                                    content: payload.clone(),
                                    is_error: None,
                                }]),
                            });
                            return Ok(payload);
                        }
                        Err(err) => {
                            let session = self.sessions.get_mut(session_id).unwrap();
                            session.messages.push(Message {
                                reasoning: None,
                                role: "user".to_string(),
                                content: MessageContent::Blocks(vec![ContentBlock::ToolResult {
                                    tool_use_id: tool_use_id.clone(),
                                    content: format!(
                                        "Policy guard: invalid ui_* payload: {}. Re-emit one valid ui_* tool call matching schema.",
                                        err
                                    ),
                                    is_error: Some(true),
                                }]),
                            });
                            if let Some(fallback) =
                                handle_ui_protocol_error(format!("invalid ui_* payload: {}", err))
                            {
                                return Ok(fallback);
                            }
                            continue;
                        }
                    }
                }
            }

            // If no tool calls, we're done — return all accumulated text.
            if tool_uses.is_empty() {
                return Ok(all_text_parts.join("\n"));
            }

            // Dead loop detection: check if the same tool calls keep repeating.
            {
                let mut turn_sigs: Vec<String> = Vec::new();
                for (_, name, input) in &tool_uses {
                    // Signature = tool name + compact JSON of input (deterministic).
                    let sig = format!(
                        "{}:{}",
                        name,
                        serde_json::to_string(input).unwrap_or_default()
                    );
                    turn_sigs.push(sig);
                }
                turn_sigs.sort();
                let turn_key = turn_sigs.join("|");
                recent_tool_signatures.push(turn_key.clone());

                // Check if the last 3 turns had identical tool signatures.
                let len = recent_tool_signatures.len();
                if len >= 3
                    && recent_tool_signatures[len - 1] == recent_tool_signatures[len - 2]
                    && recent_tool_signatures[len - 2] == recent_tool_signatures[len - 3]
                {
                    emit_debug(
                        app_handle,
                        "dead_loop_detected",
                        &format!(
                            "Breaking dead loop: same tool calls repeated 3 times: {}",
                            &turn_key[..turn_key.len().min(200)]
                        ),
                        json!({ "signature": turn_key }),
                    );
                    all_text_parts.push(
                        "I noticed I was repeating the same steps without making progress, so I've stopped. Could you try rephrasing your request, or let me know what specific result you're looking for?".to_string()
                    );
                    return Ok(all_text_parts.join("\n"));
                }
            }

            // Execute each tool call.
            let mut tool_result_blocks: Vec<ContentBlock> = Vec::new();

            for (tool_use_id, tool_name, tool_input) in tool_uses {
                // Check for cancellation between tool calls.
                if self.cancelled.load(Ordering::SeqCst) {
                    tool_result_blocks.push(ContentBlock::ToolResult {
                        tool_use_id,
                        content: "Cancelled by user.".to_string(),
                        is_error: Some(true),
                    });
                    continue;
                }

                let tier_label = self
                    .router
                    .find_tool(&tool_name)
                    .map(|t| format!("{:?}", t.safety_tier_for_input(&tool_input)))
                    .unwrap_or_else(|| "unknown".to_string());

                emit_debug(
                    app_handle,
                    "tool_call",
                    &format!("Calling {} [{}]", tool_name, tier_label),
                    json!({
                        "name": tool_name,
                        "input": tool_input,
                        "safety_tier": tier_label,
                    }),
                );

                let result = self
                    .execute_tool(session_id, &tool_name, &tool_input, app_handle, db)
                    .await;

                match result {
                    Ok(ref output) => {
                        // Detect activate_playbook and set up runtime state + tracker.
                        if tool_name == "activate_playbook" {
                            if let Some(pb_name) = tool_input.get("name").and_then(|v| v.as_str()) {
                                let state = PlaybookState::from_content(pb_name, output);
                                if !state.steps.is_empty() {
                                    emit_debug(
                                        app_handle,
                                        "playbook_activated",
                                        &format!(
                                            "Playbook '{}' activated with {} steps",
                                            pb_name, state.total_steps
                                        ),
                                        json!({
                                            "playbook": pb_name,
                                            "total_steps": state.total_steps,
                                            "steps": state.steps.iter().map(|s| json!({
                                                "number": s.number,
                                                "label": s.label,
                                            })).collect::<Vec<_>>(),
                                        }),
                                    );
                                }
                                let session = self.sessions.get_mut(session_id).unwrap();
                                let total = if state.steps.is_empty() {
                                    None
                                } else {
                                    Some(state.total_steps)
                                };
                                let mut tracker = PlaybookRunTracker::new(
                                    pb_name,
                                    total,
                                    session.trigger_context.as_ref(),
                                );
                                // Enrich tracker with source and content hash from the loaded content.
                                let hash = content_hash(output);
                                let source = detect_source_from_content(output);
                                tracker.set_meta(source, &hash);
                                session.run_tracker = Some(tracker);
                                session.playbook = Some(state);
                            }
                        }

                        // Record tool call in playbook run tracker.
                        if let Some(ref mut tracker) =
                            self.sessions.get_mut(session_id).unwrap().run_tracker
                        {
                            tracker.record_tool(&tool_name);
                        }

                        emit_debug(
                            app_handle,
                            "tool_result",
                            &format!("{} completed", tool_name),
                            json!({
                                "name": tool_name,
                                "output_preview": output.chars().take(500).collect::<String>(),
                            }),
                        );
                        tool_result_blocks.push(ContentBlock::ToolResult {
                            tool_use_id,
                            content: output.clone(),
                            is_error: None,
                        });
                    }
                    Err(ref e) => {
                        emit_debug(
                            app_handle,
                            "error",
                            &format!("{} failed: {}", tool_name, e),
                            json!({
                                "name": tool_name,
                                "error": format!("{}", e),
                            }),
                        );
                        tool_result_blocks.push(ContentBlock::ToolResult {
                            tool_use_id,
                            content: format!("Error: {}", e),
                            is_error: Some(true),
                        });
                    }
                }
            }

            // Add tool results as a user message.
            {
                let session = self.sessions.get_mut(session_id).unwrap();
                session.messages.push(Message {
                    reasoning: None,
                    role: "user".to_string(),
                    content: MessageContent::Blocks(tool_result_blocks),
                });
            }
        }
    }

    fn messages_for_llm(&self, session_id: &str) -> Vec<Message> {
        let session = &self.sessions[session_id];
        let mut messages = Vec::with_capacity(session.messages.len() + 1);

        if let Some(summary) = session
            .compressed_summary
            .as_ref()
            .filter(|s| !s.trim().is_empty())
        {
            messages.push(Message {
                reasoning: None,
                role: "assistant".to_string(),
                content: MessageContent::Text(format!(
                    "[Compressed session context]\n{}\n\nKeep this summary in mind, but rely on the most recent verbatim turns when they conflict.",
                    summary
                )),
            });
        }

        messages.extend(session.messages.iter().cloned());
        messages
    }

    async fn compress_session_context_if_needed(
        &mut self,
        session_id: &str,
        force: bool,
    ) -> Result<()> {
        let Some(session) = self.sessions.get(session_id) else {
            return Ok(());
        };

        if session.messages.len() <= RECENT_MESSAGES_TO_KEEP {
            return Ok(());
        }

        let estimated_tokens = estimate_messages_tokens(&session.messages)
            + session
                .compressed_summary
                .as_deref()
                .map(estimate_tokens)
                .unwrap_or_default();
        let threshold = if force {
            CONTEXT_HARD_THRESHOLD_TOKENS / 2
        } else {
            CONTEXT_SOFT_THRESHOLD_TOKENS
        };

        if estimated_tokens < threshold {
            return Ok(());
        }

        let split_at = if force {
            session.messages.len().saturating_sub(4).max(1)
        } else {
            session
                .messages
                .len()
                .saturating_sub(RECENT_MESSAGES_TO_KEEP)
        };
        let older_messages = session.messages[..split_at].to_vec();
        let existing_summary = session.compressed_summary.clone();

        let summary_input = summarized_transcript(&older_messages, MAX_SUMMARY_INPUT_CHARS);
        if summary_input.trim().is_empty() {
            return Ok(());
        }

        let updated_summary = match self
            .llm
            .generate_context_summary(existing_summary.as_deref(), &summary_input)
            .await
        {
            Ok(summary) => summary,
            Err(err) => {
                eprintln!("[warn] Context summary generation failed: {}", err);
                fallback_context_summary(existing_summary.as_deref(), &summary_input)
            }
        };

        let session = self.sessions.get_mut(session_id).unwrap();
        session.compressed_summary = Some(updated_summary);
        session.messages = session.messages.split_off(split_at);
        let persisted_summary = session.compressed_summary.clone();

        let conn = self.db.lock().await;
        journal::update_session_compressed_summary(
            &conn,
            session_id,
            persisted_summary.as_deref(),
        )?;

        Ok(())
    }

    /// Execute a single tool call, handling safety tier checks and approvals.
    async fn execute_tool<R: tauri::Runtime>(
        &self,
        session_id: &str,
        tool_name: &str,
        tool_input: &Value,
        app_handle: &tauri::AppHandle<R>,
        db: &tokio::sync::Mutex<rusqlite::Connection>,
    ) -> Result<String> {
        let tool = self
            .router
            .find_tool(tool_name)
            .context(format!("Unknown tool: {}", tool_name))?;

        // For write_secret, inject the actual secret value from the session's secret store.
        let tool_input = if tool_name == "write_secret" {
            let mut input = tool_input.clone();
            if let Some(secret_name) = input.get("secret_name").and_then(|v| v.as_str()) {
                if let Some(secret_value) = self.get_secret(session_id, secret_name) {
                    input["__secret_value__"] = json!(secret_value);
                }
            }
            input
        } else {
            tool_input.clone()
        };
        let tool_input = &tool_input;

        let prepared = match tool.prepare_execution(tool_input).await {
            Ok(prepared) => prepared,
            Err(error) => return Ok(error.to_string()),
        };
        let approved_key = prepared.as_ref().and_then(|execution| execution.approval_key.as_deref());
        let previously_approved = if let Some(key) = approved_key {
            let conn = db.lock().await;
            journal::get_setting(&conn, key)?.as_deref() == Some("approved")
        } else {
            false
        };
        let mut tier = if prepared.is_some() {
            if previously_approved { SafetyTier::SafeAction } else { SafetyTier::NeedsApproval }
        } else {
            tool.safety_tier_for_input(tool_input)
        };

        // Fleet policy override: check if admin has defined a safety rule for this tool.
        let policy_app_dir = self.knowledge_dir.parent().unwrap_or(&self.knowledge_dir);
        if let Some(policy) = (!self.portable).then(|| crate::fleet_policy::FleetPolicy::load(policy_app_dir)).flatten() {
            if let Some(effect) =
                crate::fleet_policy::resolve_safety_effect(&policy, tool_name, tool_input)
            {
                match effect {
                    crate::fleet_policy::SafetyEffect::Block => {
                        emit_debug(
                            app_handle,
                            "tool_blocked",
                            &format!("Fleet policy blocked {}", tool_name),
                            json!({ "name": tool_name, "input": tool_input }),
                        );
                        return Ok(
                            "Action blocked by fleet policy. Contact your IT administrator."
                                .to_string(),
                        );
                    }
                    crate::fleet_policy::SafetyEffect::AutoApprove if prepared.is_none() => {
                        // Override tier to skip approval below.
                        tier = SafetyTier::SafeAction;
                    }
                    crate::fleet_policy::SafetyEffect::AutoApprove => {}
                    crate::fleet_policy::SafetyEffect::RequireApproval => {
                        // Override tier to force approval below.
                        tier = SafetyTier::NeedsApproval;
                    }
                }
            }
        }

        // ── Inspect-before-delete redline gate (shell_run only) ──────────
        // The enforced safety layer. A deletion inside a protected tree is
        // held back until the target has been inspected this session; a
        // wildcard sweep over such a tree is held back outright; a small
        // hard-deny floor refuses machine-ending actions even if reaffirmed.
        // This sits in the harness (not the tool) because it needs session
        // state — mirroring Claude Code's read-before-edit. See
        // docs/safety-policy.md.
        if tool_name == "shell_run" {
            if let Some(command) = tool_input.get("command").and_then(|v| v.as_str()) {
                let home = std::env::var("HOME").unwrap_or_default();
                let decision = {
                    let map = self.inspected_paths.lock().await;
                    let empty = HashSet::new();
                    let set = map.get(session_id).unwrap_or(&empty);
                    noah_tools::safety::gate_decision(command, &home, set)
                };
                if decision.is_rejection() {
                    emit_debug(
                        app_handle,
                        "safety_gate",
                        &format!("Held back shell_run [{}]", decision.classification()),
                        json!({
                            "name": tool_name,
                            "command": command,
                            "classification": decision.classification(),
                            "gate": "rejected",
                        }),
                    );
                    // The tip is fed back to the model as the tool result, so
                    // it inspects-then-retries (or enumerates) rather than
                    // erroring out — a harness that redirects, not a wall.
                    return Ok(decision.message());
                }
            }
        }

        // For NeedsApproval tools, request approval from the frontend.
        if tier == SafetyTier::NeedsApproval {
            let reason = if prepared.is_some() || tool_name == "external_tool_run" {
                String::new()
            } else {
                tool_input.get("reason").and_then(Value::as_str).unwrap_or("").to_string()
            };

            let approved = self
                .request_approval(
                    app_handle,
                    tool_name,
                    tool.description(),
                    prepared.as_ref().map_or(tool_input, |plan| &plan.parameters),
                    &reason,
                )
                .await?;

            if !approved {
                emit_debug(
                    app_handle,
                    "tool_denied",
                    &format!("User denied {}", tool_name),
                    json!({
                        "name": tool_name,
                        "input": tool_input,
                    }),
                );
                return Ok("Action denied by user.".to_string());
            }

            if let Some(key) = approved_key {
                let conn = db.lock().await;
                journal::set_setting(&conn, key, "approved")?;
            }

            // Approval granted — record it. Closes the telemetry blind spot
            // where we only ever saw the *proposed* command, never whether
            // it was actually approved (docs/safety-policy.md, TODO #1).
            emit_debug(
                app_handle,
                "tool_approved",
                &format!("User approved {}", tool_name),
                json!({
                    "name": tool_name,
                    "input": tool_input,
                }),
            );
        }

        // Keep portable audit entries in the existing journal. Arguments,
        // report contents, and untrusted error strings are excluded.
        let execution_input = prepared.as_ref().map_or(tool_input, |plan| &plan.parameters);
        let result = tool.execute(execution_input).await;
        if matches!(tool_name, "external_tool_run" | "external_tool_import")
            || (self.portable && matches!(tool_name, "portable_health" | "external_tool_results")) {
            let status = match &result {
                Ok(result) => match result.data["status"].as_str() {
                    Some("manual_report") => "manual_report",
                    Some("detected_manual_only") => "detected_manual_only",
                    Some("unsupported_program") => "unsupported_program",
                    Some("unsupported_operation") => "unsupported_operation",
                    Some("elevation_required") => "elevation_required",
                    Some("cancelled") => "cancelled",
                    Some("timed_out") => "timed_out",
                    Some("output_limit") => "output_limit",
                    Some("launch_failed") => "launch_failed",
                    Some("report_unavailable") => "report_unavailable",
                    Some("identity_invalid") => "identity_invalid",
                    Some("confined_run_failed") => "confined_run_failed",
                    _ => "completed",
                },
                Err(_) => "rejected",
            };
            let conn = db.lock().await;
            journal::save_llm_trace(
                &conn,
                session_id,
                &json!({"local_operation":tool_name}).to_string(),
                &json!({"status":status}).to_string(),
            ).context("Could not save the portable operation audit")?;
        }
        let tool_result = result?;

        // Record successful read-class inspections (ls/du/find/stat/...) so a
        // later delete inside a protected tree can clear the gate above. Failed
        // reads (TCC denial, permissions, missing path, timeout) do not prove
        // Noah looked at the target.
        if tool_name == "shell_run" {
            if let Some(command) = tool_input.get("command").and_then(|v| v.as_str()) {
                let succeeded =
                    tool_result.data.get("exit_code").and_then(|v| v.as_i64()) == Some(0);
                if succeeded {
                    let home = std::env::var("HOME").unwrap_or_default();
                    let paths = noah_tools::safety::inspected_paths(command, &home);
                    if !paths.is_empty() {
                        let mut map = self.inspected_paths.lock().await;
                        let set = map.entry(session_id.to_string()).or_default();
                        for p in paths {
                            set.insert(p);
                        }
                    }
                }
            }
        }

        // Record any changes in the journal.
        if !tool_result.changes.is_empty() {
            let conn = db.lock().await;
            for change in &tool_result.changes {
                if let Err(e) = journal::record_change(&conn, session_id, tool_name, change) {
                    eprintln!("[warn] Failed to record change in journal: {}", e);
                }
            }
        }

        Ok(tool_result.output)
    }

    /// Emit an approval-request event to the frontend and wait for the response.
    async fn request_approval<R: tauri::Runtime>(
        &self,
        app_handle: &tauri::AppHandle<R>,
        tool_name: &str,
        description: &str,
        parameters: &Value,
        reason: &str,
    ) -> Result<bool> {
        use tauri::Emitter;

        let approval_id = Uuid::new_v4().to_string();

        let (tx, rx) = oneshot::channel::<bool>();

        // Store the sender so approve_action / deny_action can resolve it.
        {
            let mut pending = self.pending_approvals.lock().await;
            pending.insert(approval_id.clone(), tx);
        }

        let request = ApprovalRequest {
            approval_id: approval_id.clone(),
            tool_name: tool_name.to_string(),
            description: description.to_string(),
            parameters: parameters.clone(),
            reason: reason.to_string(),
        };

        app_handle
            .emit("approval-request", &request)
            .context("Failed to emit approval-request event")?;

        // Wait for the frontend to respond, with a 5-minute timeout.
        let approved = match tokio::time::timeout(std::time::Duration::from_secs(300), rx).await {
            Ok(result) => result.unwrap_or(false),
            Err(_) => {
                // Timeout expired — clean up the pending approval and auto-deny.
                {
                    let mut pending = self.pending_approvals.lock().await;
                    pending.remove(&approval_id);
                }

                emit_debug(
                    app_handle,
                    "approval_timeout",
                    &format!("Approval for {} timed out after 5 minutes", tool_name),
                    json!({
                        "approval_id": approval_id,
                        "tool_name": tool_name,
                    }),
                );

                // Emit a timeout event so the frontend can dismiss the approval modal.
                {
                    use tauri::Emitter;
                    let _ = app_handle.emit(
                        "approval-timeout",
                        json!({
                            "approval_id": approval_id,
                        }),
                    );
                }

                false
            }
        };

        Ok(approved)
    }
}

/// Detect the PlaybookSource from playbook content frontmatter.
fn detect_source_from_content(content: &str) -> PlaybookSource {
    let trimmed = content.trim_start();
    if !trimmed.starts_with("---") {
        return PlaybookSource::Local;
    }
    let after_first = &trimmed[3..];
    let Some(end) = after_first.find("\n---") else {
        return PlaybookSource::Local;
    };
    let yaml_block = &after_first[..end];

    let mut source = None;
    let mut type_field = None;
    for line in yaml_block.lines() {
        let line = line.trim();
        if let Some(val) = line.strip_prefix("source:") {
            source = Some(val.trim());
        } else if let Some(val) = line.strip_prefix("type:") {
            type_field = Some(val.trim());
        }
    }

    if let Some(s) = source {
        match s {
            "fleet" => PlaybookSource::Fleet,
            "local" => PlaybookSource::Local,
            _ => PlaybookSource::Bundled,
        }
    } else if let Some(t) = type_field {
        match t {
            "user" => PlaybookSource::Local,
            _ => PlaybookSource::Bundled,
        }
    } else {
        PlaybookSource::Local
    }
}

fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

fn estimate_message_tokens(message: &Message) -> usize {
    let role_overhead = 8;
    role_overhead + estimate_tokens(&render_message_for_summary(message))
        + message.reasoning.as_ref().map_or(0, super::llm_client::ReasoningReplay::estimated_tokens)
}

fn estimate_messages_tokens(messages: &[Message]) -> usize {
    messages.iter().map(estimate_message_tokens).sum()
}

fn render_message_for_summary(message: &Message) -> String {
    let role = match message.role.as_str() {
        "user" => "User",
        "assistant" => "Assistant",
        other => other,
    };

    match &message.content {
        MessageContent::Text(text) => format!("{}: {}", role, text),
        MessageContent::Blocks(blocks) => {
            let rendered = blocks
                .iter()
                .map(|block| match block {
                    ContentBlock::Text { text } => text.clone(),
                    ContentBlock::ToolUse { name, input, .. } => {
                        format!("Tool call `{}` with input {}", name, input)
                    }
                    ContentBlock::ToolResult {
                        content, is_error, ..
                    } => {
                        if is_error.unwrap_or(false) {
                            format!("Tool error: {}", content)
                        } else {
                            format!("Tool result: {}", content)
                        }
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            format!("{}: {}", role, rendered)
        }
    }
}

fn summarized_transcript(messages: &[Message], max_chars: usize) -> String {
    let mut sections = Vec::new();
    let mut used = 0usize;

    for message in messages.iter().rev() {
        let mut rendered = render_message_for_summary(message);
        if rendered.chars().count() > 1_500 {
            rendered = format!("{}...", rendered.chars().take(1_500).collect::<String>());
        }

        let rendered_len = rendered.chars().count();
        if used + rendered_len > max_chars {
            break;
        }

        used += rendered_len;
        sections.push(rendered);
    }

    sections.reverse();
    sections.join("\n\n")
}

fn fallback_context_summary(existing_summary: Option<&str>, messages_text: &str) -> String {
    let mut sections = Vec::new();

    if let Some(existing) = existing_summary
        .map(str::trim)
        .filter(|summary| !summary.is_empty())
    {
        sections.push(existing.to_string());
    }

    sections.push(
        "## Pending / watch-outs\n- Older session history was trimmed after automatic compression failed. Use the most recent verbatim turns for exact details."
            .to_string(),
    );

    let excerpt_chars: Vec<char> = messages_text.chars().collect();
    let start = excerpt_chars
        .len()
        .saturating_sub(FALLBACK_SUMMARY_EXCERPT_CHARS);
    let excerpt = excerpt_chars[start..].iter().collect::<String>();
    if !excerpt.trim().is_empty() {
        sections.push(format!(
            "## Recent older context excerpt\n{}",
            excerpt.trim()
        ));
    }

    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::llm_client::LlmClient;
    use crate::agent::tool_router::ToolRouter;

    fn test_orchestrator() -> Orchestrator {
        test_orchestrator_with_llm(LlmClient::new(String::new()))
    }

    fn test_orchestrator_with_llm(llm: LlmClient) -> Orchestrator {
        let router = ToolRouter::new();
        let conn = crate::safety::journal::init_db(":memory:").expect("Failed to init test DB");
        Orchestrator::new(
            llm,
            router,
            "test context".to_string(),
            Arc::new(Mutex::new(HashMap::new())),
            Arc::new(Mutex::new(conn)),
            std::path::PathBuf::from("/tmp/test-knowledge"),
        )
    }

    struct ApprovalTool;
    #[async_trait::async_trait]
    impl noah_tools::Tool for ApprovalTool {
        fn name(&self) -> &str {
            "test_approval"
        }
        fn description(&self) -> &str {
            "Test approval"
        }
        fn input_schema(&self) -> Value {
            json!({"type":"object","properties":{}})
        }
        fn safety_tier(&self) -> SafetyTier {
            SafetyTier::NeedsApproval
        }
        async fn execute(&self, _: &Value) -> Result<noah_tools::ToolResult> {
            panic!("A denied tool must never execute");
        }
    }

    #[tokio::test]
    async fn openai_tool_call_still_requires_approval() {
        use wiremock::{
            matchers::{body_string_contains, path},
            Mock, MockServer, ResponseTemplate,
        };

        let server = MockServer::start().await;
        let response = |output| {
            json!({
                "status":"completed","id":"resp_1","model":"test-model",
                "output":output,"usage":{"input_tokens":10,"output_tokens":5}
            })
        };
        Mock::given(path("/v1/responses"))
            .respond_with(ResponseTemplate::new(200).set_body_json(response(json!([{
                "type":"function_call","call_id":"call_1","name":"test_approval","arguments":"{}"
            }]))))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(path("/v1/responses"))
            .and(body_string_contains("Action denied by user."))
            .respond_with(ResponseTemplate::new(200).set_body_json(response(json!([{
                "type":"message","role":"assistant","status":"completed",
                "content":[{"type":"output_text","text":"Action stopped."}]
            }]))))
            .expect(1)
            .mount(&server)
            .await;
        let llm = LlmClient::with_test_auth(AuthMode::OpenAi("test-key".into()), server.uri());
        assert_tool_is_denied(llm).await;
    }

    #[tokio::test]
    async fn deepseek_reasoning_tool_call_still_requires_approval() {
        use wiremock::{matchers::{body_string_contains, path}, Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let response = |reason, message| json!({
            "id":"completion","model":"deepseek-flash",
            "choices":[{"finish_reason":reason,"message":message}],
            "usage":{"prompt_tokens":10,"completion_tokens":5}
        });
        Mock::given(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(response("tool_calls", json!({
                "role":"assistant","content":null,"reasoning_content":"opaque continuation",
                "tool_calls":[{"id":"call_1","type":"function","function":{"name":"test_approval","arguments":"{}"}}]
            }))))
            .up_to_n_times(1).expect(1).mount(&server).await;
        Mock::given(path("/chat/completions"))
            .and(body_string_contains("Action denied by user."))
            .and(body_string_contains(r#""reasoning_content":"opaque continuation""#))
            .and(body_string_contains(r#""tool_call_id":"call_1""#))
            .respond_with(ResponseTemplate::new(200).set_body_json(response("stop", json!({
                "role":"assistant","content":"Action stopped.","reasoning_content":"opaque second continuation"
            }))))
            .expect(1).mount(&server).await;
        let mut llm = LlmClient::with_test_auth(AuthMode::DeepSeek("mock-deepseek-key".into()), server.uri());
        llm.set_model_preferences(crate::agent::llm_client::ModelPreferences { model: None, reasoning: true });
        assert_tool_is_denied(llm).await;
    }

    #[tokio::test]
    async fn mistral_repaired_reasoning_call_still_uses_the_approval_gate() {
        use wiremock::{matchers::{body_string_contains, path}, Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let response = |reason, message| json!({
            "id":"completion","model":"mistral-5-nano",
            "choices":[{"finish_reason":reason,"message":message}],
            "usage":{"prompt_tokens":10,"completion_tokens":5}
        });
        Mock::given(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(response("tool_calls", json!({
                "role":"assistant","content":null,
                "tool_calls":[{"id":"Invalid01","function":{"name":"test_approval","arguments":"[]"}}]
            }))))
            .up_to_n_times(1).expect(1).mount(&server).await;
        Mock::given(path("/v1/chat/completions"))
            .and(body_string_contains("Regenerate your response"))
            .respond_with(ResponseTemplate::new(200).set_body_json(response("tool_calls", json!({
                "role":"assistant","content":[{"type":"thinking","thinking":[{"type":"text","text":"opaque continuation"}]}],
                "tool_calls":[{"id":"Abc123xYZ","type":"function","function":{"name":"test_approval","arguments":"{}"}}]
            }))))
            .up_to_n_times(1).expect(1).mount(&server).await;
        Mock::given(path("/v1/chat/completions"))
            .and(body_string_contains("Action denied by user."))
            .and(body_string_contains("opaque continuation"))
            .and(body_string_contains(r#""tool_call_id":"Abc123xYZ""#))
            .respond_with(ResponseTemplate::new(200).set_body_json(response("stop", json!({
                "role":"assistant","content":"Action stopped."
            }))))
            .expect(1).mount(&server).await;
        let mut llm = LlmClient::with_test_auth(AuthMode::Mistral("mock-mistral-key".into()), server.uri());
        llm.set_model_preferences(crate::agent::llm_client::ModelPreferences { model: None, reasoning: true });
        assert_tool_is_denied(llm).await;
    }

    struct PortableMetricsFixture;

    #[async_trait::async_trait]
    impl noah_tools::Tool for PortableMetricsFixture {
        fn name(&self) -> &str { "external_tool_run" }
        fn description(&self) -> &str { "Run the confined CPU diagnostic" }
        fn input_schema(&self) -> Value {
            json!({"type":"object","properties":{"name":{"type":"string","enum":["cpu-z"]},"operation":{"type":"string","enum":["cpu_summary"]}},"required":["name","operation"],"additionalProperties":false})
        }
        fn safety_tier(&self) -> SafetyTier { SafetyTier::NeedsApproval }
        async fn execute(&self, input: &Value) -> Result<noah_tools::ToolResult> {
            assert_eq!(input, &json!({"name":"cpu-z","operation":"cpu_summary"}));
            let response = json!({"status":"completed","metrics":{"cores":4,"threads":8}});
            Ok(noah_tools::ToolResult::read_only(response.to_string(), response))
        }
    }

    async fn assert_portable_cpu_chat<T>(model: &str, register: impl FnOnce(&mut Orchestrator) -> T) {
        use wiremock::{matchers::{body_string_contains, path}, Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let response = |reason, message| json!({
            "id":"completion","model":model,
            "choices":[{"finish_reason":reason,"message":message}],
            "usage":{"prompt_tokens":12,"completion_tokens":6}
        });
        Mock::given(path("/v1/chat/completions"))
            .and(body_string_contains(format!(r#""model":"{model}""#)))
            .and(body_string_contains("external_tool_run"))
            .respond_with(ResponseTemplate::new(200).set_body_json(response("tool_calls", json!({
                "role":"assistant","content":null,
                "tool_calls":[{"id":"Abc123xYZ","type":"function","function":{
                    "name":"external_tool_run","arguments":"{\"name\":\"cpu-z\",\"operation\":\"cpu_summary\"}"
                }}]
            }))))
            .up_to_n_times(1).expect(1).mount(&server).await;
        Mock::given(path("/v1/chat/completions"))
            .and(body_string_contains(r#""tool_call_id":"Abc123xYZ""#))
            .and(body_string_contains("completed"))
            .and(body_string_contains("cores"))
            .and(body_string_contains("threads"))
            .respond_with(ResponseTemplate::new(200).set_body_json(response("stop", json!({
                "role":"assistant","content":"CPU-Z ha rilevato i core e i thread."
            }))))
            .expect(1).mount(&server).await;
        let mut llm = LlmClient::with_test_auth(AuthMode::Mistral("mock-mistral-key".into()), server.uri());
        llm.set_model_preferences(crate::agent::llm_client::ModelPreferences { model: Some(model.into()), reasoning: false });
        let mut orch = test_orchestrator_with_llm(llm);
        orch.enable_portable();
        let _fixture = register(&mut orch);
        let session = orch.create_session();
        let db = orch.db.clone();
        let pending = orch.pending_approvals.clone();
        let app = tauri::test::mock_builder().build(tauri::test::mock_context(tauri::test::noop_assets())).unwrap();
        let approve = async {
            tokio::time::timeout(std::time::Duration::from_secs(8), async {
                loop {
                    {
                        let mut approvals = pending.lock().await;
                        if let Some(id) = approvals.keys().next().cloned() {
                            approvals.remove(&id).unwrap().send(true).unwrap();
                            break;
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            }).await.unwrap();
        };
        let (result, ()) = tokio::join!(
            orch.send_message(&session, "Usa CPU-Z per controllare la CPU", app.handle(), &db), approve,
        );
        assert_eq!(result.unwrap(), "CPU-Z ha rilevato i core e i thread.");
    }

    #[tokio::test]
    async fn mistral_portable_cpu_z_chat_uses_the_approval_and_report_contract() {
        for model in ["mistral-5-nano", "mistral-5-flash"] {
            assert_portable_cpu_chat(model, |orch| orch.router.register(Box::new(PortableMetricsFixture))).await;
        }
    }

    async fn assert_tool_is_denied(llm: LlmClient) {
        let mut orch = test_orchestrator_with_llm(llm);
        orch.router.register(Box::new(ApprovalTool));
        let session = orch.create_session();
        let db = orch.db.clone();
        let pending = orch.pending_approvals.clone();
        let app = tauri::test::mock_builder()
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let deny = async {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    {
                        let mut approvals = pending.lock().await;
                        if let Some(id) = approvals.keys().next().cloned() {
                            approvals.remove(&id).unwrap().send(false).unwrap();
                            break;
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
        };
        let (result, ()) = tokio::join!(
            orch.send_message(&session, "Request an approval", app.handle(), &db),
            deny,
        );
        assert_eq!(result.unwrap(), "Action stopped.");
    }

    #[test]
    fn test_create_session_returns_unique_ids() {
        let mut orch = test_orchestrator();
        let id1 = orch.create_session();
        let id2 = orch.create_session();
        assert_ne!(id1, id2);
    }

    #[test]
    fn test_get_session_works() {
        let mut orch = test_orchestrator();
        let id = orch.create_session();
        assert!(orch.get_session(&id).is_some());
        assert!(orch.get_session("nonexistent").is_none());
    }

    #[test]
    fn test_end_session_removes_it() {
        let mut orch = test_orchestrator();
        let id = orch.create_session();
        assert!(orch.end_session(&id));
        assert!(orch.get_session(&id).is_none());
        assert!(!orch.end_session(&id)); // already gone
    }

    #[tokio::test]
    async fn test_approval_resolve_approved() {
        let orch = test_orchestrator();
        let (tx, rx) = oneshot::channel::<bool>();
        {
            let mut pending = orch.pending_approvals.lock().await;
            pending.insert("req-1".to_string(), tx);
        }
        let found = orch.resolve_approval("req-1", true).await;
        assert!(found);
        assert!(rx.await.unwrap());
    }

    #[tokio::test]
    async fn test_approval_resolve_missing() {
        let orch = test_orchestrator();
        let found = orch.resolve_approval("nonexistent", true).await;
        assert!(!found);
    }

    // ── Stage 0 tests ──

    #[test]
    fn test_cancel_flag_starts_false() {
        let orch = test_orchestrator();
        assert!(!orch.cancelled.load(Ordering::SeqCst));
    }

    #[test]
    fn test_cancel_sets_flag() {
        let orch = test_orchestrator();
        orch.cancel();
        assert!(orch.cancelled.load(Ordering::SeqCst));
    }

    #[test]
    fn test_cancelled_flag_is_shared() {
        let orch = test_orchestrator();
        let flag = orch.cancelled_flag();
        assert!(!flag.load(Ordering::SeqCst));
        orch.cancel();
        assert!(flag.load(Ordering::SeqCst));
    }

    #[test]
    fn test_approval_request_json_keys() {
        // Ensures the JSON keys match the TS ApprovalRequest interface.
        let req = ApprovalRequest {
            approval_id: "req-1".to_string(),
            tool_name: "mac_kill_process".to_string(),
            description: "Kill process 1234".to_string(),
            parameters: serde_json::json!({"pid": 1234}),
            reason: "Stop a frozen application that is using too much CPU".to_string(),
        };
        let json = serde_json::to_value(&req).unwrap();
        let obj = json.as_object().unwrap();

        // TS expects: { approval_id, tool_name, description, parameters, reason }
        for key in [
            "approval_id",
            "tool_name",
            "description",
            "parameters",
            "reason",
        ] {
            assert!(obj.contains_key(key), "Missing expected key: {}", key);
        }
        assert_eq!(obj.len(), 5, "Unexpected extra fields in ApprovalRequest");
        // Must NOT have camelCase
        assert!(!obj.contains_key("approvalId"));
        assert!(!obj.contains_key("toolName"));
    }

    #[test]
    fn test_messages_for_llm_prepends_compressed_summary() {
        let mut orch = test_orchestrator();
        let id = orch.create_session();
        let session = orch.sessions.get_mut(&id).unwrap();
        session.compressed_summary = Some("## Current state\nDNS issue isolated".to_string());
        session.messages.push(Message {
            reasoning: None,
            role: "user".to_string(),
            content: MessageContent::Text("Newest message".to_string()),
        });

        let messages = orch.messages_for_llm(&id);
        assert_eq!(messages.len(), 2);
        let summary = match &messages[0].content {
            MessageContent::Text(text) => text,
            _ => panic!("expected summary text"),
        };
        assert!(summary.contains("Compressed session context"));
        assert!(summary.contains("DNS issue isolated"));
    }

    #[test]
    fn test_summarized_transcript_truncates_large_tool_output() {
        let large_output = "x".repeat(2_000);
        let transcript = summarized_transcript(
            &[Message {
                reasoning: None,
                role: "user".to_string(),
                content: MessageContent::Blocks(vec![ContentBlock::ToolResult {
                    tool_use_id: "tool-1".to_string(),
                    content: large_output,
                    is_error: None,
                }]),
            }],
            10_000,
        );

        assert!(transcript.contains("Tool result:"));
        assert!(transcript.len() < 1_700);
        assert!(transcript.ends_with("..."));
    }

    #[test]
    fn test_estimate_messages_tokens_grows_with_content() {
        let short = vec![Message {
            reasoning: None,
            role: "user".to_string(),
            content: MessageContent::Text("short".to_string()),
        }];
        let long = vec![Message {
            reasoning: None,
            role: "user".to_string(),
            content: MessageContent::Text("x".repeat(4_000)),
        }];

        assert!(estimate_messages_tokens(&long) > estimate_messages_tokens(&short));
    }

    #[test]
    fn test_fallback_context_summary_keeps_existing_and_excerpt() {
        let summary = fallback_context_summary(
            Some("## Current state\nDNS issue isolated"),
            "User: collected router logs\nAssistant: asked for modem reboot",
        );

        assert!(summary.contains("DNS issue isolated"));
        assert!(summary.contains("Older session history was trimmed"));
        assert!(summary.contains("collected router logs"));
    }

    #[tokio::test]
    async fn test_force_compression_falls_back_when_summary_request_fails() {
        // Point the BYOK client at an unreachable local address so the
        // summary request fails fast and the fallback path is exercised.
        let llm =
            LlmClient::with_test_base_url("test-key".to_string(), "http://127.0.0.1:9".to_string());
        let mut orch = test_orchestrator_with_llm(llm);
        let id = orch.create_session();
        let session = orch.sessions.get_mut(&id).unwrap();
        for idx in 0..8 {
            session.messages.push(Message {
                reasoning: None,
                role: if idx % 2 == 0 { "user" } else { "assistant" }.to_string(),
                content: MessageContent::Text(format!("message-{idx}: {}", "x".repeat(40_000))),
            });
        }

        let result = orch.compress_session_context_if_needed(&id, true).await;
        assert!(result.is_ok());

        let session = orch.sessions.get(&id).unwrap();
        assert!(session.compressed_summary.is_some());
        assert!(session.messages.len() <= 4);
        assert!(session
            .compressed_summary
            .as_deref()
            .unwrap_or_default()
            .contains("Older session history was trimmed"));
    }

    #[tokio::test]
    async fn test_restore_session_reuses_compressed_summary_and_recent_messages() {
        let mut orch = test_orchestrator();
        let session_id = "session-1";
        {
            let conn = orch.db.lock().await;
            crate::safety::journal::create_session_record(
                &conn,
                session_id,
                "2026-03-12T00:00:00Z",
            )
            .unwrap();
            crate::safety::journal::update_session_compressed_summary(
                &conn,
                session_id,
                Some("## Current state\nPreserved diagnosis"),
            )
            .unwrap();
            for idx in 0..10 {
                crate::safety::journal::save_message(
                    &conn,
                    session_id,
                    if idx % 2 == 0 { "user" } else { "assistant" },
                    &format!("message-{idx}"),
                )
                .unwrap();
            }
        }

        orch.restore_session_if_needed(session_id).await.unwrap();

        let session = orch.sessions.get(session_id).unwrap();
        assert_eq!(
            session.compressed_summary.as_deref(),
            Some("## Current state\nPreserved diagnosis")
        );
        assert_eq!(session.messages.len(), RECENT_MESSAGES_TO_KEEP);
        let restored: Vec<String> = session
            .messages
            .iter()
            .map(|message| match &message.content {
                MessageContent::Text(text) => text.clone(),
                _ => panic!("expected restored text messages"),
            })
            .collect();
        assert_eq!(
            restored,
            vec![
                "message-4".to_string(),
                "message-5".to_string(),
                "message-6".to_string(),
                "message-7".to_string(),
                "message-8".to_string(),
                "message-9".to_string()
            ]
        );
    }
}
