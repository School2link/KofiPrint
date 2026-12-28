use std::path::{Path, PathBuf};

use tauri::Manager;

use crate::error::{AppError, AppResult};
use crate::models::AppSettings;

pub fn settings_path(app: &tauri::AppHandle) -> AppResult<PathBuf> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|e| AppError::msg(format!("could not locate app config dir: {e}")))?;
    Ok(dir.join("settings.json"))
}

/// Load settings, falling back to defaults when the file is missing or
/// corrupt (a corrupt settings file must never brick the app).
pub fn load_settings(path: &Path) -> AppSettings {
    let Ok(text) = std::fs::read_to_string(path) else {
        return AppSettings::default();
    };
    match serde_json::from_str::<AppSettings>(&text) {
        Ok(settings) => settings,
        Err(e) => {
            eprintln!("warning: ignoring corrupt settings file {}: {e}", path.display());
            AppSettings::default()
        }
    }
}

/// Persist settings atomically (write temp file, then rename over).
pub fn save_settings(path: &Path, settings: &AppSettings) -> AppResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(settings)
        .map_err(|e| AppError::msg(format!("could not serialise settings: {e}")))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_yields_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let settings = load_settings(&dir.path().join("settings.json"));
        assert_eq!(settings.version, 1);
        assert_eq!(settings.default_style.copies, Some(1));
    }

    #[test]
    fn corrupt_file_yields_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{not json").unwrap();
        let settings = load_settings(&path);
        assert_eq!(settings, AppSettings::default());
    }

    #[test]
    fn round_trip_preserves_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut settings = AppSettings::default();
        settings.timing.post_job_delay_secs = 42;
        settings.default_style.copies = Some(3);
        settings.last_printer = Some("OfficeJet".to_string());
        settings.recursive_folders = true;
        save_settings(&path, &settings).unwrap();
        let loaded = load_settings(&path);
        assert_eq!(loaded, settings);
    }
}
