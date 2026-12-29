mod commands;
mod converter;
mod engine;
mod error;
mod models;
mod printer;
mod profiles;
mod settings;

use commands::AppState;
use tauri::Manager;

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::new())
        .setup(|app| {
            let state = app.state::<AppState>();
            state.load_from_disk(app.handle());
            commands::open_launch_files(app.handle());
            Ok(())
        })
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
            commands::update_job_delay,
            commands::reset_batch,
            commands::sort_jobs,
            commands::get_app_version,
            commands::open_url,
            commands::get_profiles_overview,
            commands::create_profile,
            commands::switch_profile,
            commands::rename_profile,
            commands::delete_profile,
            commands::update_profile_settings,
            commands::set_profile_order,
            commands::set_multi_printer_mode,
            commands::export_workspace_profile,
            commands::import_workspace_profile,
            commands::export_portable_profile,
            commands::import_portable_profile,
            commands::start_all_profiles,
            commands::apply_profile_settings,
            commands::get_profiles_location,
            commands::set_jobs_status,
            commands::create_profile_with_files,
        ])
        .run(tauri::generate_context!())
        .expect("error while running KofiPrint Batch Print");
}
