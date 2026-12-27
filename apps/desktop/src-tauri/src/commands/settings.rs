use serde::Serialize;
use tauri::State;

use crate::agent::llm_client::{AuthMode, ModelPreferences, Provider};
use crate::agent::model_catalog::ModelEntry;
use crate::safety::journal;
use crate::AppState;

#[tauri::command]
pub async fn get_llm_provider(state: State<'_, AppState>) -> Result<Provider, String> {
    Ok(state.orchestrator.lock().await.provider())
}

#[tauri::command]
pub async fn set_llm_provider(state: State<'_, AppState>, provider: Provider) -> Result<bool, String> {
    let mut orch = state.orchestrator.lock().await;
    if orch.provider() != provider {
        let conn = state.db.lock().await;
        let preferences = crate::load_model_preferences(&conn, provider, &state.model_catalog).map_err(|e| e.to_string())?;
        journal::set_setting(&conn, "llm_provider", provider.setting_value())
            .map_err(|e| format!("Failed to save provider: {e}"))?;
        let auth = if state.portable.is_some() { crate::memory_auth(provider, String::new()) }
            else { crate::load_provider_auth(provider, &state.app_dir, &state.provider_keys) };
        orch.set_auth(auth);
        orch.set_model_preferences(preferences);
    }
    Ok(orch.has_api_key())
}

#[derive(Serialize)]
pub struct LlmModelOptions {
    #[serde(flatten)]
    preferences: ModelPreferences,
    default_model: &'static str,
    options: Vec<ModelEntry>,
}

#[tauri::command]
pub async fn get_llm_model(
    state: State<'_, AppState>,
    provider: Provider,
) -> Result<LlmModelOptions, String> {
    let conn = state.db.lock().await;
    let preferences = crate::load_model_preferences(&conn, provider, &state.model_catalog)
        .map_err(|e| e.to_string())?;
    Ok(LlmModelOptions {
        preferences,
        default_model: provider.default_model(),
        options: state.model_catalog.options(provider).cloned().map(|mut entry| {
            entry.reasoning &= provider.allows_reasoning();
            entry
        }).collect(),
    })
}

#[tauri::command]
pub async fn set_llm_model(
    state: State<'_, AppState>,
    provider: Provider,
    preferences: ModelPreferences,
) -> Result<(), String> {
    if !preferences.valid_for(provider, &state.model_catalog) {
        return Err("Invalid model or reasoning setting for this provider.".into());
    }
    let mut orch = state.orchestrator.lock().await;
    let conn = state.db.lock().await;
    let value = serde_json::to_string(&preferences).map_err(|e| e.to_string())?;
    journal::set_setting(&conn, &crate::model_setting(provider), &value)
        .map_err(|e| format!("Failed to save model: {e}"))?;
    if orch.provider() == provider {
        orch.set_model_preferences(preferences);
    }
    Ok(())
}

#[tauri::command]
pub async fn has_api_key(state: State<'_, AppState>) -> Result<bool, String> {
    let orch = state.orchestrator.lock().await;
    Ok(orch.has_api_key())
}

#[tauri::command]
pub async fn set_api_key(state: State<'_, AppState>, api_key: String) -> Result<(), String> {
    let mut orch = state.orchestrator.lock().await;
    if state.portable.is_some() {
        let key = api_key.trim();
        if key.is_empty() || key.len() > 512 || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err("Invalid API key format.".into());
        }
        let provider = orch.provider();
        orch.set_auth(crate::memory_auth(provider, key.to_owned()));
        return Ok(());
    }
    if orch.provider() != Provider::Anthropic
        || [&state.provider_keys.openai, &state.provider_keys.deepseek, &state.provider_keys.mistral]
            .iter().any(|key| !key.is_empty() && api_key.trim() == key.as_str())
    {
        return Err("Configure OpenAI, DeepSeek and Mistral keys in the launch environment.".into());
    }
    crate::save_api_key(&state.app_dir, &api_key)?;
    orch.set_api_key(api_key);

    Ok(())
}

#[tauri::command]
pub async fn get_auth_mode(state: State<'_, AppState>) -> Result<String, String> {
    let orch = state.orchestrator.lock().await;
    Ok(orch.auth_mode_name().to_string())
}

#[tauri::command]
pub async fn clear_auth(state: State<'_, AppState>) -> Result<(), String> {
    let mut orch = state.orchestrator.lock().await;
    if state.portable.is_some() {
        let provider = orch.provider();
        orch.set_auth(crate::memory_auth(provider, String::new()));
        return Ok(());
    }
    match orch.provider() {
        Provider::OpenAi => return Err("Remove OPENAI_API_KEY from the launch environment and restart Noah.".into()),
        Provider::DeepSeek => return Err("Remove DEEPSEEK_API_KEY from the launch environment and restart Noah.".into()),
        Provider::Mistral => return Err("Remove MISTRAL_API_KEY from the launch environment and restart Noah.".into()),
        Provider::Anthropic => {}
    }
    crate::clear_auth_files(&state.app_dir);
    orch.set_auth(AuthMode::ApiKey(String::new()));
    Ok(())
}

#[tauri::command]
pub async fn get_app_version() -> Result<String, String> {
    Ok(env!("CARGO_PKG_VERSION").to_string())
}

#[tauri::command]
pub async fn get_build_commit() -> Option<&'static str> {
    option_env!("NOAH_BUILD_COMMIT")
}

#[tauri::command]
pub async fn get_telemetry_consent(state: State<'_, AppState>) -> Result<bool, String> {
    if state.portable.is_some() { return Ok(false); }
    let conn = state.db.lock().await;
    let value = journal::get_setting(&conn, "telemetry_consent")
        .map_err(|e| format!("Failed to get setting: {}", e))?;
    Ok(value.as_deref() == Some("true"))
}

#[tauri::command]
pub async fn set_telemetry_consent(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<(), String> {
    if state.portable.is_some() { return Ok(()); }
    let conn = state.db.lock().await;
    journal::set_setting(
        &conn,
        "telemetry_consent",
        if enabled { "true" } else { "false" },
    )
    .map_err(|e| format!("Failed to save setting: {}", e))
}

#[tauri::command]
pub async fn track_event(
    state: State<'_, AppState>,
    event_type: String,
    data: String,
) -> Result<(), String> {
    if state.portable.is_some() { return Ok(()); }
    // Only record if telemetry is opted-in
    let conn = state.db.lock().await;
    let consent = journal::get_setting(&conn, "telemetry_consent").map_err(|e| format!("{}", e))?;
    if consent.as_deref() != Some("true") {
        return Ok(());
    }
    journal::record_telemetry_event(&conn, &event_type, &data)
        .map_err(|e| format!("Failed to track event: {}", e))
}


#[tauri::command]
pub fn set_menu_locale(app: tauri::AppHandle, locale: String) -> Result<(), String> {
    crate::set_native_menu(&app, &locale).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn set_locale(
    state: State<'_, AppState>,
    session_id: String,
    locale: String,
) -> Result<(), String> {
    let mut orch = state.orchestrator.lock().await;
    orch.set_locale(&session_id, &locale);
    Ok(())
}

#[tauri::command]
pub async fn set_session_mode(
    state: State<'_, AppState>,
    session_id: String,
    mode: String,
) -> Result<(), String> {
    match mode.as_str() {
        "default" | "learn" => {}
        _ => return Err(format!("Invalid session mode: {}", mode)),
    }
    let mut orch = state.orchestrator.lock().await;
    orch.set_mode(&session_id, &mode);
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct FeedbackContext {
    pub version: String,
    pub os: String,
    pub traces: Vec<TraceSummary>,
}

#[derive(Debug, Serialize)]
pub struct TraceSummary {
    pub timestamp: String,
    pub request: String,
    pub response: String,
}

#[tauri::command]
pub async fn get_feedback_context(state: State<'_, AppState>) -> Result<FeedbackContext, String> {
    let conn = state.db.lock().await;
    let traces =
        journal::get_recent_traces(&conn, 5).map_err(|e| format!("Failed to get traces: {}", e))?;

    let trace_summaries: Vec<TraceSummary> = traces
        .into_iter()
        .map(|(ts, req, resp)| TraceSummary {
            timestamp: ts,
            request: req,
            response: resp,
        })
        .collect();

    Ok(FeedbackContext {
        version: env!("CARGO_PKG_VERSION").to_string(),
        os: std::env::consts::OS.to_string(),
        traces: trace_summaries,
    })
}

// ── Anonymous usage telemetry (opt-out, default ON) ──────────────────
//
// The only telemetry this BYOK build sends is a single anonymous
// "issue_fixed" event — no device id, no account, no PII. It's gated
// behind a user-facing opt-out toggle that defaults ON.

/// Whether anonymous usage statistics are enabled. Default ON
/// (None or "true" → true; only an explicit "false" disables it).
#[tauri::command]
pub async fn get_byok_telemetry_enabled(state: State<'_, AppState>) -> Result<bool, String> {
    if state.portable.is_some() { return Ok(false); }
    let conn = state.db.lock().await;
    let value = journal::get_setting(&conn, "byok_telemetry_enabled")
        .map_err(|e| format!("Failed to get setting: {}", e))?;
    Ok(value.as_deref() != Some("false"))
}

#[tauri::command]
pub async fn set_byok_telemetry_enabled(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<(), String> {
    if state.portable.is_some() { return Ok(()); }
    let conn = state.db.lock().await;
    journal::set_setting(
        &conn,
        "byok_telemetry_enabled",
        if enabled { "true" } else { "false" },
    )
    .map_err(|e| format!("Failed to save setting: {}", e))
}

/// Fire-and-forget anonymous "issue fixed" event. Skipped when the
/// opt-out toggle is off. The body carries nothing but the event type —
/// no identifiers of any kind.
#[tauri::command]
pub async fn notify_issue_fixed(state: State<'_, AppState>) -> Result<(), String> {
    if state.portable.is_some() { return Ok(()); }
    {
        let conn = state.db.lock().await;
        let value =
            journal::get_setting(&conn, "byok_telemetry_enabled").map_err(|e| format!("{}", e))?;
        if value.as_deref() == Some("false") {
            return Ok(());
        }
    }
    // Best-effort beacon — never surface an error to the UI.
    // TODO: confirm endpoint URL
    let _ = reqwest::Client::new()
        .post("https://onnoah.app/byok/event")
        .json(&serde_json::json!({ "type": "issue_fixed" }))
        .send()
        .await;
    Ok(())
}

/// Link this device to a web dashboard using a 6-char code.
#[tauri::command]
pub async fn link_dashboard(
    state: State<'_, AppState>,
    enrollment_url: String,
) -> Result<String, String> {
    if state.portable.is_some() { return Err("Fleet is unavailable in portable mode".into()); }
    use crate::dashboard_link::{self, DashboardConfig};

    let (base_url, token) =
        dashboard_link::parse_enrollment_url(&enrollment_url).map_err(|e| e.to_string())?;

    let (device_id, device_token, fleet_name, enabled_categories) =
        dashboard_link::enroll_device(&base_url, &token)
            .await
            .map_err(|e| e.to_string())?;

    let config = DashboardConfig {
        dashboard_url: base_url,
        device_token,
        device_id: device_id.clone(),
        fleet_name,
        linked_at: chrono::Utc::now().to_rfc3339(),
        enabled_categories,
    };
    config.save(&state.app_dir).map_err(|e| e.to_string())?;

    Ok(device_id)
}

/// Unlink this device from the web dashboard.
#[tauri::command]
pub async fn unlink_dashboard(state: State<'_, AppState>) -> Result<(), String> {
    use crate::dashboard_link::DashboardConfig;
    DashboardConfig::remove(&state.app_dir);
    Ok(())
}

/// Get current dashboard link status.
#[tauri::command]
pub async fn get_dashboard_status(state: State<'_, AppState>) -> Result<String, String> {
    use crate::dashboard_link::DashboardConfig;
    match DashboardConfig::load(&state.app_dir) {
        Some(config) => {
            let status = serde_json::json!({
                "linked": true,
                "url": config.dashboard_url,
                "device_id": config.device_id,
                "fleet_name": config.fleet_name,
                "linked_at": config.linked_at,
            });
            serde_json::to_string(&status).map_err(|e| e.to_string())
        }
        None => Ok(r#"{"linked":false}"#.to_string()),
    }
}
