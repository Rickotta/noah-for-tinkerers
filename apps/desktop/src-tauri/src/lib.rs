mod portable_tools;
mod portable;
pub mod agent;
mod commands;
mod dashboard_link;
pub mod debug_runner;
pub(crate) mod fleet_policy;
mod knowledge;
mod machine_context;
mod platform;
mod playbooks;
mod safety;
mod scanner;
mod system_snapshot;
pub mod ui_tools;
mod web_fetch;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, RwLock};
use tauri::menu::{MenuBuilder, PredefinedMenuItem, SubmenuBuilder};
use tauri::Manager;
use tokio::sync::{oneshot, Mutex};

use agent::llm_client::{AuthMode, LlmClient, ModelPreferences, Provider};
use agent::model_catalog::ModelCatalog;
use agent::orchestrator::{Orchestrator, PendingApprovals};
use agent::tool_router::ToolRouter;
use safety::journal;

/// Shared application state managed by Tauri.
pub struct AppState {
    pub(crate) portable: Option<portable::Portable>,
    pub(crate) portable_catalog: Option<Arc<portable_tools::Catalog>>,
    provider_keys: ProviderKeys,
    model_catalog: Arc<ModelCatalog>,
    pub orchestrator: Mutex<Orchestrator>,
    pub pending_approvals: PendingApprovals,
    pub db: Arc<Mutex<rusqlite::Connection>>,
    /// Path to the app data directory (for saving config).
    pub app_dir: PathBuf,
    /// Path to the knowledge directory (knowledge/).
    pub knowledge_dir: PathBuf,
    /// Cancellation flag — can be set without holding the orchestrator lock.
    pub cancelled: Arc<AtomicBool>,
    #[cfg(windows)]
    pub(crate) diagnostic_jobs: Arc<portable_tools::jobs::Jobs>,
    /// Scanner trigger handle — set a scan_type string to request an on-demand scan.
    pub scanner_trigger: Arc<std::sync::Mutex<Option<String>>>,
    /// Scanner pause handle — add scan_type strings to pause specific scanners.
    pub scanner_pause: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// Playbook registry — shared with ActivatePlaybookTool and reloaded after fleet checkin.
    pub playbook_registry: Arc<RwLock<playbooks::PlaybookRegistry>>,
}

impl AppState {
    fn diagnostic_config_dir(&self) -> PathBuf {
        self.portable.as_ref().map_or_else(|| self.app_dir.clone(), |portable| portable.root().join("Config"))
    }
}

#[derive(Clone, Default)]
struct ProviderKeys {
    openai: String,
    deepseek: String,
    mistral: String,
}

fn launch_key(name: &str) -> String {
    std::env::var(name).unwrap_or_default().trim().to_string()
}

/// Load auth — pure BYOK.
///   1. BYOK (api_key.txt) — the user's own Anthropic API key.
///   2. ANTHROPIC_API_KEY env var (dev fallback).
///
///   Requests always go directly to Anthropic; there is no proxy/consumer path.
// TODO(byok-ux): let users set the API key from Settings with good ergonomics,
// not by hand-editing api_key.txt
fn load_anthropic_auth(app_dir: &std::path::Path) -> AuthMode {
    // Legacy hosted-auth files are no longer used; clean them up if
    // present so old installs don't carry stale tokens.
    let _ = std::fs::remove_file(app_dir.join("proxy.json"));
    let _ = std::fs::remove_file(app_dir.join("session.txt"));
    let _ = std::fs::remove_file(app_dir.join("entitlement_cache.json"));

    let key_path = app_dir.join("api_key.txt");
    if let Ok(contents) = std::fs::read_to_string(&key_path) {
        let key = contents.trim().to_string();
        if !key.is_empty() {
            return AuthMode::ApiKey(key);
        }
    }

    AuthMode::ApiKey(std::env::var("ANTHROPIC_API_KEY").unwrap_or_default())
}

fn initialize_provider(
    db: &rusqlite::Connection,
    legacy_install: bool,
) -> anyhow::Result<Provider> {
    let provider = match journal::get_setting(db, "llm_provider")?.as_deref() {
        Some("anthropic") => return Ok(Provider::Anthropic),
        Some("openai") => return Ok(Provider::OpenAi),
        Some("deepseek") => return Ok(Provider::DeepSeek),
        Some("mistral") => return Ok(Provider::Mistral),
        _ if legacy_install => Provider::Anthropic,
        _ => Provider::default(),
    };

    // Save the initial choice before the new journal can be mistaken for a
    // legacy install on the next launch.
    journal::set_setting(db, "llm_provider", provider.setting_value())?;
    Ok(provider)
}

fn load_provider_auth(provider: Provider, app_dir: &std::path::Path, keys: &ProviderKeys) -> AuthMode {
    match provider {
        Provider::Anthropic => load_anthropic_auth(app_dir),
        Provider::OpenAi => AuthMode::OpenAi(keys.openai.clone()),
        Provider::DeepSeek => AuthMode::DeepSeek(keys.deepseek.clone()),
        Provider::Mistral => AuthMode::Mistral(keys.mistral.clone()),
    }
}

fn memory_auth(provider: Provider, key: String) -> AuthMode {
    match provider {
        Provider::Anthropic => AuthMode::ApiKey(key),
        Provider::OpenAi => AuthMode::OpenAi(key),
        Provider::DeepSeek => AuthMode::DeepSeek(key),
        Provider::Mistral => AuthMode::Mistral(key),
    }
}

fn model_setting(provider: Provider) -> String {
    format!("llm_model_{}", provider.setting_value())
}

fn load_model_preferences(
    db: &rusqlite::Connection,
    provider: Provider,
    catalog: &ModelCatalog,
) -> anyhow::Result<ModelPreferences> {
    Ok(journal::get_setting(db, &model_setting(provider))?
        .and_then(|value| serde_json::from_str::<ModelPreferences>(&value).ok())
        .filter(|preferences| preferences.valid_for(provider, catalog))
        .unwrap_or_default())
}

/// Save API key to config file.
// TODO(byok-ux): let users set the API key from Settings with good ergonomics,
// not by hand-editing api_key.txt
pub fn save_api_key(app_dir: &std::path::Path, key: &str) -> Result<(), String> {
    let key_path = app_dir.join("api_key.txt");
    std::fs::write(&key_path, key).map_err(|e| format!("Failed to save API key: {}", e))?;
    // The key is a secret; restrict the file to the owner (read/write only) on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600));
    }
    // Remove any legacy hosted-auth config left over from older builds.
    let _ = std::fs::remove_file(app_dir.join("proxy.json"));
    let _ = std::fs::remove_file(app_dir.join("session.txt"));
    let _ = std::fs::remove_file(app_dir.join("entitlement_cache.json"));
    Ok(())
}

/// Clear all auth config.
pub fn clear_auth_files(app_dir: &std::path::Path) {
    let _ = std::fs::remove_file(app_dir.join("api_key.txt"));
    let _ = std::fs::remove_file(app_dir.join("proxy.json"));
    let _ = std::fs::remove_file(app_dir.join("session.txt"));
}

/// Migrate user data from the old `com.itman.app` directory to the new location.
///
/// Tauri derives the app data dir from `identifier` in tauri.conf.json.
/// We renamed from `com.itman.app` → `app.onnoah.tinkerers`, so existing users
/// have their DB, keys, and knowledge under the old path. This function copies
/// all files from the old dir into the new dir (without overwriting), then
/// removes the old directory.
fn migrate_old_data_dir(new_dir: &std::path::Path) {
    // Build the old path by replacing the last component.
    let Some(parent) = new_dir.parent() else {
        return;
    };
    let old_dir = parent.join("com.itman.app");

    if !old_dir.is_dir() {
        return;
    }

    // If the new dir already has a journal.db, the user has already used the
    // new version — don't overwrite their data.
    if new_dir.join("journal.db").exists() {
        eprintln!(
            "[migrate] New data dir already has journal.db, skipping migration from {:?}",
            old_dir
        );
        return;
    }

    eprintln!("[migrate] Moving data from {:?} to {:?}", old_dir, new_dir);

    // Copy everything from old → new recursively.
    if let Err(e) = copy_dir_recursive(&old_dir, new_dir) {
        eprintln!("[migrate] Error copying data: {}. Old dir preserved.", e);
        return;
    }

    // Remove old dir after successful copy.
    if let Err(e) = std::fs::remove_dir_all(&old_dir) {
        eprintln!("[migrate] Could not remove old dir {:?}: {}", old_dir, e);
    } else {
        eprintln!("[migrate] Migration complete, old dir removed.");
    }
}

/// Recursively copy contents of `src` into `dst`, skipping files that already exist.
fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if !dst_path.exists() {
            std::fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn set_native_menu(app: &tauri::AppHandle, locale: &str) -> tauri::Result<()> {
    // Windows and Linux use their window manager's title bar and controls.
    if !cfg!(target_os = "macos") {
        return Ok(());
    }
    let italian = |it, en| if locale == "it" { it } else { en };
    let app_menu = SubmenuBuilder::new(app, "Noah")
        .about_with_text(italian("Informazioni su Noah", "About Noah"), None)
        .separator()
        .services_with_text(italian("Servizi", "Services"))
        .separator()
        .hide_with_text(italian("Nascondi Noah", "Hide Noah"))
        .hide_others_with_text(italian("Nascondi le altre", "Hide Others"))
        .show_all_with_text(italian("Mostra tutte", "Show All"))
        .separator()
        .quit_with_text(italian("Esci da Noah", "Quit Noah"))
        .build()?;
    let edit_menu = SubmenuBuilder::new(app, italian("Modifica", "Edit"))
        .undo_with_text(italian("Annulla", "Undo"))
        .redo_with_text(italian("Ripeti", "Redo"))
        .separator()
        .cut_with_text(italian("Taglia", "Cut"))
        .copy_with_text(italian("Copia", "Copy"))
        .paste_with_text(italian("Incolla", "Paste"))
        .select_all_with_text(italian("Seleziona tutto", "Select All"))
        .build()?;
    let view_menu = SubmenuBuilder::new(app, italian("Vista", "View"))
        .item(&PredefinedMenuItem::fullscreen(app, Some(italian("Schermo intero", "Toggle Full Screen")))?)
        .build()?;
    let window_menu = SubmenuBuilder::new(app, italian("Finestra", "Window"))
        .minimize_with_text(italian("Riduci a icona", "Minimize"))
        .item(&PredefinedMenuItem::maximize(app, Some(italian("Ingrandisci", "Zoom")))?)
        .separator()
        .close_window_with_text(italian("Chiudi finestra", "Close Window"))
        .build()?;
    let menu = MenuBuilder::new(app)
        .item(&app_menu)
        .item(&edit_menu)
        .item(&view_menu)
        .item(&window_menu)
        .build()?;
    app.set_menu(menu)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
/// Handles only Noah’s internal Windows diagnostic subprocess modes.
pub fn diagnostic_worker_entry() -> Option<i32> {
    #[cfg(windows)]
    { portable_tools::diagnostic_worker_entry() }
    #[cfg(not(windows))]
    { None }
}

pub fn run() {
    let portable = match portable::Portable::from_launch() {
        Ok(mode) => mode,
        Err(error) => {
            portable::show_launch_error(&format!("Impossibile avviare Noah Portable. / Could not start Noah Portable.\n{error:#}"));
            return;
        }
    };
    let is_portable = portable.is_some();
    let mistral_debug = !is_portable && std::env::var("NOAH_MISTRAL_DEBUG").as_deref() == Ok("1");
    let provider_keys = if is_portable {
        ProviderKeys::default()
    } else {
        ProviderKeys {
            openai: launch_key("OPENAI_API_KEY"),
            deepseek: launch_key("DEEPSEEK_API_KEY"),
            mistral: launch_key("MISTRAL_API_KEY"),
        }
    };
    // At desktop startup, before Tauri starts threads or launches child
    // processes, remove the credential from the environment they inherit.
    #[cfg(not(mobile))]
    {
        std::env::remove_var("OPENAI_API_KEY");
        std::env::remove_var("DEEPSEEK_API_KEY");
        std::env::remove_var("MISTRAL_API_KEY");
        if is_portable {
            std::env::remove_var("ANTHROPIC_API_KEY");
        }
    }

    // Disable GPU acceleration for WebKit2GTK on Linux to fix GBM/EGL errors
    // This is needed on Fedora 43 and other Linux systems with certain GPU drivers
    #[cfg(target_os = "linux")]
    {
        std::env::set_var("WEBKIT_DISABLE_COMPOSITING_MODE", "1");
        std::env::set_var("WEBKIT_DISABLE_GPU_COMPOSITING", "1");
    }

    let mut context = tauri::generate_context!();
    let mut builder = tauri::Builder::default();
    if is_portable {
        context.config_mut().app.windows[0].create = false;
        context.config_mut().app.security.csp = Some(tauri::utils::config::Csp::Policy(
            "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src ipc: http://ipc.localhost https://ipc.localhost; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'".into()
        ));
    } else {
        builder = builder.plugin(tauri_plugin_opener::init())
            .plugin(tauri_plugin_process::init())
            .plugin(tauri_plugin_deep_link::init());
    }
    let result = builder
        .setup(move |app| {
            // Cold-start deep link on Windows/Linux: when the OS launches
            // Noah by opening a noah:// URL, the URL arrives as argv[1].
            // The plugin's `onOpenUrl` event isn't emitted until we hand
            // argv to handle_cli_arguments — without this, a magic-link
            // click that launches Noah leaves the user stuck on the
            // tile-picker because the frontend's getCurrent() returns
            // empty. No-op on macOS (the plugin handles cold-start via
            // NSAppleEventManager on its own).
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            {
                use tauri_plugin_deep_link::DeepLinkExt;
                if !is_portable {
                    app.deep_link().handle_cli_arguments(std::env::args());
                }
            }

            if cfg!(target_os = "macos") {
                set_native_menu(app.handle(), "it")?;
            }

            // Initialise the journal database.
            let app_dir = match &portable {
                Some(portable) => portable.directory().to_owned(),
                None => app.path().app_data_dir()?,
            };
            std::fs::create_dir_all(&app_dir)?;
            if !is_portable && app.config().identifier == "app.onnoah.tinkerers" {
                migrate_old_data_dir(&app_dir);
            }
            let db_path = app_dir.join("journal.db");
            let legacy_install = !is_portable && (db_path.exists() || app_dir.join("api_key.txt").exists());
            let db_path_str = db_path.to_str().ok_or_else(|| anyhow::anyhow!("Invalid journal path"))?;
            let db = if is_portable {
                // In portable mode I/O errors can mean media removal or disk
                // full. Do not replace or silently reinitialize that journal.
                let db = journal::init_db(db_path_str)?;
                db.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;")?;
                db
            } else {
                match journal::init_db(db_path_str) {
                    Ok(db) => db,
                    Err(_) => {
                        let _ = std::fs::rename(&db_path, app_dir.join("journal.db.bak"));
                        eprintln!("Warning: journal.db was corrupted. Backed up to journal.db.bak and starting fresh.");
                        journal::init_db(db_path_str)?
                    }
                }
            };
            let provider = initialize_provider(&db, legacy_install)?;
            let config_dir = portable.as_ref().map_or_else(|| app_dir.clone(), |portable| portable.root().join("Config"));
            let model_catalog = Arc::new(ModelCatalog::load(&config_dir));
            let preferences = load_model_preferences(&db, provider, &model_catalog)?;

            // Wrap DB in Arc<Mutex<>> early so tools can share it.
            let db_arc = Arc::new(Mutex::new(db));

            // Initialise the knowledge directory.
            let knowledge_dir = knowledge::init_knowledge_dir(&app_dir)
                .expect("Failed to create knowledge directory");

            let portable_catalog = if let Some(portable) = &portable {
                Some(Arc::new(portable_tools::Catalog::new(portable)))
            } else if cfg!(windows) {
                portable::ensure_dir(&app_dir.join("Tools"))?;
                Some(Arc::new(portable_tools::Catalog::at_root(&app_dir)))
            } else { None };
            if let Some(catalog) = &portable_catalog {
                let startup_catalog = Arc::clone(&catalog);
                tauri::async_runtime::spawn_blocking(move || {
                    let _ = startup_catalog.discover_names();
                });
            }
            let mut router = ToolRouter::new();
            if let Some((portable, catalog)) = portable.as_ref().zip(portable_catalog.as_ref()) {
                portable_tools::register(&mut router, portable, Arc::clone(catalog));

            } else {
                let conn = db_arc.blocking_lock();
                journal::run_file_migrations(&conn, &knowledge_dir)?;
                platform::register_platform_tools(&mut router, Some(&db_path));
                router.register(Box::new(knowledge::WriteKnowledgeTool::new(knowledge_dir.clone())));
                router.register(Box::new(knowledge::KnowledgeSearchTool::new(knowledge_dir.clone())));
                router.register(Box::new(knowledge::KnowledgeReadTool::new(knowledge_dir.clone())));
                router.register(Box::new(web_fetch::WebFetchTool));
            }
            #[cfg(windows)]
            let diagnostic_jobs = Arc::new(portable_tools::jobs::Jobs::default());
            #[cfg(windows)]
            if let Some(catalog) = &portable_catalog {
                portable_tools::runner_tool::register(&mut router, Arc::clone(catalog), app_dir.join("Reports"), db_arc.clone(), diagnostic_jobs.clone());
            }
            ui_tools::register_ui_tools(&mut router);
            if is_portable {
                router.remove("write_secret");
            }

            let playbook_registry = if is_portable {
                playbooks::PlaybookRegistry { playbooks_dir: knowledge_dir.join("playbooks"), metas: Vec::new() }
            } else {
                let resources = app.path().resource_dir()?.join("playbooks");
                playbooks::PlaybookRegistry::init(&knowledge_dir, &resources)?
            };
            let playbook_registry = Arc::new(RwLock::new(playbook_registry));
            if !is_portable {
                router.register(Box::new(playbooks::ActivatePlaybookTool::new(playbook_registry.clone())));
            }
            let auth = if is_portable { memory_auth(provider, String::new()) } else { load_provider_auth(provider, &app_dir, &provider_keys) };
            let mut llm = LlmClient::with_auth(auth);
            if is_portable {
                llm.use_direct_transport();
            }
            llm.set_model_catalog(Arc::clone(&model_catalog));
            llm.set_model_preferences(preferences);
            if mistral_debug {
                llm.enable_mistral_debug(app_dir.clone(), router.tool_definitions());
            }

            let pending_approvals: PendingApprovals =
                Arc::new(Mutex::new(HashMap::<String, oneshot::Sender<bool>>::new()));

            let os_context = if is_portable {
                "Windows portable intervention. Use only the registered diagnostic operations.".into()
            } else {
                let machine = machine_context::MachineContext::load_or_gather(&app_dir).to_prompt_string();
                let snapshot = system_snapshot::SystemSnapshot::load_or_gather(&app_dir).to_prompt_string();
                if snapshot.is_empty() { machine } else { format!("{machine}\n{snapshot}") }
            };
            let mut orchestrator = Orchestrator::new(
                llm, router, os_context, pending_approvals.clone(), db_arc.clone(), knowledge_dir.clone(),
            );
            if is_portable {
                orchestrator.enable_portable();

            }
            let cancelled = orchestrator.cancelled_flag();

            // Build the scanner manager with registered scanners.
            let mut scanner_mgr = scanner::ScannerManager::new(db_arc.clone(), Some(app.handle().clone()));
            #[cfg(target_os = "macos")]
            scanner_mgr.register(Box::new(scanner::disk::DiskScanner));
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            scanner_mgr.register(Box::new(scanner::security::SecurityScanner));
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            scanner_mgr.register(Box::new(scanner::updates::UpdateScanner));
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            scanner_mgr.register(Box::new(scanner::backups::BackupScanner));
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            scanner_mgr.register(Box::new(scanner::performance::PerformanceScanner));
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            scanner_mgr.register(Box::new(scanner::network::NetworkScanner));
            let scanner_trigger = scanner_mgr.trigger_handle();
            let scanner_pause = scanner_mgr.pause_handle();

            // Clone app_dir before moving into AppState (needed for background refresh).
            let ctx_dir = app_dir.clone();
            let snap_dir = app_dir.clone();

            // Manage shared state.
            app.manage(AppState {
                portable_catalog,
                portable,
                provider_keys: provider_keys.clone(),
                model_catalog,
                orchestrator: Mutex::new(orchestrator),
                pending_approvals,
                db: db_arc.clone(),
                app_dir,
                knowledge_dir,
                cancelled,
                #[cfg(windows)]
                diagnostic_jobs,
                scanner_trigger,
                scanner_pause,
                playbook_registry,
            });

            if !is_portable {
                tauri::async_runtime::spawn(async move {
                    tokio::task::spawn_blocking(move || {
                        machine_context::MachineContext::refresh_if_stale(&ctx_dir);
                    }).await.ok();
                });
                tauri::async_runtime::spawn(async move {
                    tokio::task::spawn_blocking(move || {
                        system_snapshot::SystemSnapshot::refresh_if_stale(&snap_dir);
                    }).await.ok();
                });
            }

            // Background scanner manager is built for its trigger/pause
            // handles (stored in AppState) but is not spawned on a schedule.
            let _ = scanner_mgr;

            if is_portable {
                tauri::WebviewWindowBuilder::from_config(app, &app.config().app.windows[0])?
                    .on_navigation(|url| url.scheme() == "tauri" || matches!(
                        (url.scheme(), url.host_str()), ("http" | "https", Some("tauri.localhost"))
                    ))
                    .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
                    .on_download(|_, _| false)
                    .build()?;
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::portable::portable_info,
            commands::portable::portable_delete_case,
            commands::portable::portable_open_case,
            commands::portable::portable_catalog,
            commands::portable::portable_approve_identity,
            commands::portable::portable_import_archive,
            commands::portable::portable_preview_document,
            commands::session::create_session,
            commands::session::get_session,
            commands::session::end_session,
            commands::session::delete_session,
            commands::session::rename_session,
            commands::session::list_sessions,
            commands::session::get_session_messages,
            commands::session::get_session_summary,
            commands::session::export_session,
            commands::session::mark_resolved,
            commands::agent::send_message,
            commands::agent::send_message_v2,
            commands::agent::send_user_event,
            commands::agent::record_action_confirmation,
            commands::agent::store_secret,
            commands::agent::approve_action,
            commands::agent::deny_action,
            commands::agent::cancel_processing,
            commands::safety::get_changes,
            commands::safety::undo_change,
            commands::settings::get_llm_provider,
            commands::settings::set_llm_provider,
            commands::settings::get_llm_model,
            commands::settings::set_llm_model,
            commands::settings::has_api_key,
            commands::settings::set_api_key,
            commands::settings::get_auth_mode,
            commands::settings::clear_auth,
            commands::settings::get_app_version,
            commands::settings::get_build_commit,
            commands::settings::get_telemetry_consent,
            commands::settings::set_telemetry_consent,
            commands::settings::track_event,
            commands::settings::get_feedback_context,
            commands::settings::set_locale,
            commands::settings::set_menu_locale,
            commands::settings::set_session_mode,
            commands::settings::link_dashboard,
            commands::settings::unlink_dashboard,
            commands::settings::get_dashboard_status,
            commands::knowledge::list_knowledge,
            commands::knowledge::read_knowledge_file,
            commands::knowledge::delete_knowledge_file,
            commands::scanner::trigger_scan,
            commands::scanner::pause_scan,
            commands::scanner::resume_scan,
            commands::scanner::get_scan_jobs,
            commands::settings::get_byok_telemetry_enabled,
            commands::settings::set_byok_telemetry_enabled,
            commands::settings::notify_issue_fixed,
        ])
        .run(context);
    if let Err(error) = result {
        if is_portable {
            portable::show_launch_error(&format!("Impossibile avviare Noah Portable. / Could not start Noah Portable.\n{error}"));
        } else {
            panic!("error while running tauri application: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn new_install_defaults_to_openai_and_reuses_the_saved_choice() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("journal.db");
        let db_path = db_path.to_str().unwrap();
        let db = journal::init_db(db_path).unwrap();
        let provider = initialize_provider(&db, false).unwrap();
        let client = LlmClient::with_auth(load_provider_auth(provider, tmp.path(), &ProviderKeys { openai: "only-openai".into(), ..Default::default() }));
        assert!(matches!(client.provider(), Provider::OpenAi));
        assert!(client.has_auth());
        assert!(!tmp.path().join("api_key.txt").exists());

        drop(db);
        let reopened = journal::init_db(db_path).unwrap();
        assert!(matches!(
            initialize_provider(&reopened, true).unwrap(),
            Provider::OpenAi
        ));

        journal::set_setting(&reopened, "llm_provider", Provider::Anthropic.setting_value()).unwrap();
        assert!(matches!(
            initialize_provider(&reopened, false).unwrap(),
            Provider::Anthropic
        ));
    }

    #[test]
    fn legacy_and_openai_credentials_stay_separate() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("journal.db");
        let db_path = db_path.to_str().unwrap();
        let db = journal::init_db(db_path).unwrap();
        let keys = ProviderKeys { openai: "openai-test".into(), deepseek: "deepseek-test".into(), ..Default::default() };
        fs::write(tmp.path().join("api_key.txt"), " sk-ant-test ").unwrap();
        assert!(matches!(
            load_provider_auth(initialize_provider(&db, true).unwrap(), tmp.path(), &keys),
            AuthMode::ApiKey(key) if key == "sk-ant-test"
        ));
        journal::set_setting(&db, "llm_provider", "openai").unwrap();
        drop(db);
        let reopened = journal::init_db(db_path).unwrap();
        assert!(matches!(
            load_provider_auth(initialize_provider(&reopened, true).unwrap(), tmp.path(), &keys),
            AuthMode::OpenAi(key) if key == "openai-test"
        ));
        assert!(!LlmClient::with_auth(load_provider_auth(
            initialize_provider(&reopened, true).unwrap(), tmp.path(), &ProviderKeys::default()
        )).has_auth());
        assert_eq!(fs::read_to_string(tmp.path().join("api_key.txt")).unwrap(), " sk-ant-test ");
    }

    #[test]
    fn retired_claude_selection_uses_the_current_anthropic_default() {
        let db = journal::init_db(":memory:").unwrap();
        let catalog = ModelCatalog::default();
        journal::set_setting(&db, "llm_provider", "anthropic").unwrap();
        journal::set_setting(
            &db, &model_setting(Provider::Anthropic),
            r#"{"model":"claude-sonnet-4-20250514","reasoning":false}"#,
        ).unwrap();
        let provider = initialize_provider(&db, true).unwrap();
        let preferences = load_model_preferences(&db, provider, &catalog).unwrap();
        assert!(matches!(provider, Provider::Anthropic));
        assert!(preferences.model.is_none());
        assert_eq!(provider.default_model(), "claude-sonnet-4-6");
        assert!(catalog.selectable(provider, provider.default_model()).is_some());
    }

    #[test]
    fn deepseek_selection_and_model_preferences_are_provider_specific() {
        let tmp = tempfile::tempdir().unwrap();
        let db = journal::init_db(":memory:").unwrap();
        journal::set_setting(&db, "llm_provider", "deepseek").unwrap();
        let provider = initialize_provider(&db, true).unwrap();
        let keys = ProviderKeys { deepseek: "deepseek-test".into(), openai: "different-key".into(), ..Default::default() };
        assert!(matches!(load_provider_auth(provider, tmp.path(), &keys),
            AuthMode::DeepSeek(key) if key == "deepseek-test"));
        let preferences = ModelPreferences { model: Some("deepseek-flash".into()), reasoning: true };
        assert!(preferences.valid_for(provider, &ModelCatalog::default()));
        assert!(!preferences.valid_for(Provider::OpenAi, &ModelCatalog::default()));
        journal::set_setting(&db, &model_setting(provider), &serde_json::to_string(&preferences).unwrap()).unwrap();
        assert!(load_model_preferences(&db, provider, &ModelCatalog::default()).unwrap().reasoning);
        assert!(load_model_preferences(&db, Provider::OpenAi, &ModelCatalog::default()).unwrap().model.is_none());
    }

    #[test]
    fn test_migrate_copies_files_and_removes_old_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path();

        // Set up old dir with some files.
        let old_dir = parent.join("com.itman.app");
        fs::create_dir_all(old_dir.join("knowledge")).unwrap();
        fs::write(old_dir.join("journal.db"), b"fake-db-content").unwrap();
        fs::write(old_dir.join("api_key.txt"), b"sk-ant-test").unwrap();
        fs::write(old_dir.join("knowledge/note.md"), b"# My note").unwrap();

        // New dir exists but is empty (no journal.db).
        let new_dir = parent.join("app.onnoah.tinkerers");
        fs::create_dir_all(&new_dir).unwrap();

        migrate_old_data_dir(&new_dir);

        // Files should be in the new dir.
        assert_eq!(
            fs::read_to_string(new_dir.join("journal.db")).unwrap(),
            "fake-db-content"
        );
        assert_eq!(
            fs::read_to_string(new_dir.join("api_key.txt")).unwrap(),
            "sk-ant-test"
        );
        assert_eq!(
            fs::read_to_string(new_dir.join("knowledge/note.md")).unwrap(),
            "# My note"
        );

        // Old dir should be gone.
        assert!(!old_dir.exists());
    }

    #[test]
    fn test_migrate_skips_when_new_dir_has_journal() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path();

        // Old dir with data.
        let old_dir = parent.join("com.itman.app");
        fs::create_dir_all(&old_dir).unwrap();
        fs::write(old_dir.join("journal.db"), b"old-data").unwrap();

        // New dir already has its own journal.db.
        let new_dir = parent.join("app.onnoah.tinkerers");
        fs::create_dir_all(&new_dir).unwrap();
        fs::write(new_dir.join("journal.db"), b"new-data").unwrap();

        migrate_old_data_dir(&new_dir);

        // New data should be untouched.
        assert_eq!(
            fs::read_to_string(new_dir.join("journal.db")).unwrap(),
            "new-data"
        );
        // Old dir should still exist (not removed since migration was skipped).
        assert!(old_dir.exists());
    }

    #[test]
    fn test_migrate_noop_when_no_old_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let new_dir = tmp.path().join("app.onnoah.tinkerers");
        fs::create_dir_all(&new_dir).unwrap();

        // Should not panic or error.
        migrate_old_data_dir(&new_dir);
    }

    #[test]
    fn test_migrate_does_not_overwrite_existing_files() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path();

        let old_dir = parent.join("com.itman.app");
        fs::create_dir_all(&old_dir).unwrap();
        fs::write(old_dir.join("api_key.txt"), b"old-key").unwrap();
        fs::write(old_dir.join("journal.db"), b"old-db").unwrap();

        // New dir has api_key.txt but no journal.db → migration runs.
        let new_dir = parent.join("app.onnoah.tinkerers");
        fs::create_dir_all(&new_dir).unwrap();
        fs::write(new_dir.join("api_key.txt"), b"new-key").unwrap();

        migrate_old_data_dir(&new_dir);

        // Existing file should not be overwritten.
        assert_eq!(
            fs::read_to_string(new_dir.join("api_key.txt")).unwrap(),
            "new-key"
        );
        // But new files should be copied.
        assert_eq!(
            fs::read_to_string(new_dir.join("journal.db")).unwrap(),
            "old-db"
        );
    }
}
