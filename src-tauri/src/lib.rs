mod commands;
mod converter;
mod engine;
mod error;
mod models;
mod printer;

use commands::AppState;

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            commands::list_printers,
            commands::get_environment_warnings,
            commands::add_files,
            commands::add_folder,
            commands::remove_job,
            commands::move_job,
            commands::clear_jobs,
            commands::get_snapshot,
            commands::start_batch,
            commands::pause_batch,
            commands::resume_batch,
            commands::skip_cooldown,
            commands::cancel_batch,
        ])
        .run(tauri::generate_context!())
        .expect("error while running KofiPrint Batch Print");
}
