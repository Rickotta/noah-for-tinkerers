use serde::Serialize;
use tauri::State;

use crate::{
    portable::CaseEntry,
    portable_tools::{Adapter, Item},
    AppState,
};

#[derive(Serialize)]
pub struct PortableInfo {
    cases: Vec<CaseEntry>,
    reports: String,
}

#[derive(Serialize)]
pub struct PortableCatalog {
    tools: Vec<Item>,
    adapters: &'static [Adapter],
}

#[tauri::command]
pub fn portable_info(state: State<'_, AppState>) -> Result<Option<PortableInfo>, String> {
    let Some(portable) = &state.portable else {
        return Ok(None);
    };
    Ok(Some(PortableInfo {
        cases: portable.cases().map_err(|error| error.to_string())?,
        reports: portable
            .directory()
            .join("Reports")
            .to_string_lossy()
            .into_owned(),
    }))
}

#[tauri::command]
pub async fn portable_catalog(state: State<'_, AppState>) -> Result<PortableCatalog, String> {
    let catalog = state
        .portable_catalog
        .as_ref()
        .cloned()
        .ok_or("Portable mode is required")?;
    tauri::async_runtime::spawn_blocking(move || {
        Ok(PortableCatalog {
            tools: catalog.refresh().map_err(|error| error.to_string())?,
            adapters: catalog.adapters(),
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub fn portable_delete_case(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state
        .portable
        .as_ref()
        .ok_or("Portable mode is required")?
        .delete_case(&id)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn portable_open_case(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    id: Option<String>,
) -> Result<(), String> {
    let portable = state.portable.as_ref().ok_or("Portable mode is required")?;
    // Refuse to switch during a running intervention instead of terminating it.
    let _orchestrator = state
        .orchestrator
        .try_lock()
        .map_err(|_| "The intervention is busy")?;
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut command = std::process::Command::new(executable);
    if let Some(id) = id {
        portable.case_path(&id).map_err(|error| error.to_string())?;
        command.args(["--noah-case", &id]);
    } else {
        command.arg("--noah-new-case");
    }
    // The credentials are process memory only. Do not copy any launch secrets.
    command
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("MISTRAL_API_KEY")
        .env_remove("DEEPSEEK_API_KEY");
    command.spawn().map_err(|error| error.to_string())?;
    app.exit(0);
    Ok(())
}

#[tauri::command]
pub async fn portable_approve_identity(
    state: State<'_, AppState>,
    path: String,
    sha256: String,
    version: String,
) -> Result<(), String> {
    let catalog = state
        .portable_catalog
        .as_ref()
        .cloned()
        .ok_or("Portable mode is required")?;
    tauri::async_runtime::spawn_blocking(move || {
        catalog
            .approve_identity(&path, &sha256, &version)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn portable_import_archive(
    state: State<'_, AppState>,
    path: String,
    sha256: String,
) -> Result<(), String> {
    let catalog = state
        .portable_catalog
        .as_ref()
        .cloned()
        .ok_or("Portable mode is required")?;
    tauri::async_runtime::spawn_blocking(move || {
        catalog
            .import_archive(&path, &sha256)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn portable_preview_document(
    state: State<'_, AppState>,
    path: String,
) -> Result<String, String> {
    let catalog = state
        .portable_catalog
        .as_ref()
        .cloned()
        .ok_or("Portable mode is required")?;
    tauri::async_runtime::spawn_blocking(move || {
        catalog
            .preview_document(&path)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}
