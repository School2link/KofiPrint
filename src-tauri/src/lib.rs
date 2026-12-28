mod commands;
mod converter;
mod engine;
mod error;
mod models;
mod printer;
mod settings;

use commands::AppState;

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            commands::list_printers,
            commands::get_printer_capabilities,
            commands::get_environment_warnings,
            commands::add_files,
            commands::add_folder,
            commands::add_pasted_paths,
            commands::read_clipboard_files,
            commands::import_list_file,
            commands::export_list_file,
            commands::export_report,
            commands::open_job,
            commands::remove_job,
            commands::remove_jobs,
            commands::move_job,
            commands::move_jobs,
            commands::clear_jobs,
            commands::get_snapshot,
            commands::get_settings,
            commands::save_settings,
            commands::save_profile,
            commands::load_profile,
            commands::start_batch,
            commands::pause_batch,
            commands::resume_batch,
            commands::skip_cooldown,
            commands::cancel_batch,
            commands::update_job_styles,
            commands::reset_batch,
            commands::sort_jobs,
            commands::get_app_version,
            commands::open_url,
        ])
        .run(tauri::generate_context!())
        .expect("error while running KofiPrint Batch Print");
}
