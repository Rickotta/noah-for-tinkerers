// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Some(code) = noah_desktop_lib::diagnostic_worker_entry() {
        std::process::exit(code);
    }
    noah_desktop_lib::run()
}
