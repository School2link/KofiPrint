use std::path::{Path, PathBuf};

use tauri::Manager;

use crate::error::{AppError, AppResult};
use crate::models::{AppSettings, JobStatus, MultiPrinterMode, ProfileData, ProfilesStore};

pub fn profiles_path(app: &tauri::AppHandle) -> AppResult<PathBuf> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| AppError::msg(format!("could not locate app data dir: {e}")))?;
    Ok(dir.join("profiles").join("profiles.json"))
}

pub fn default_profile_from_settings(settings: &AppSettings) -> ProfileData {
    ProfileData {
        id: "default".to_string(),
        name: "Default".to_string(),
        printer: settings.last_printer.clone(),
        timing: settings.timing.clone(),
        default_style: settings.default_style.clone(),
        recursive_folders: settings.recursive_folders,
        report_page: settings.report_page,
        remove_printed_items: settings.remove_printed_items,
        post_processing: settings.post_processing.clone(),
        jobs: Vec::new(),
        priority_order: 0,
    }
}

/// Recover interrupted jobs (e.g. after a power outage or crash) back to
/// `Queued` while preserving `Completed`, `Failed`, and `Cancelled` statuses.
pub fn recover_interrupted_jobs(store: &mut ProfilesStore) {
    for profile in &mut store.profiles {
        for job in &mut profile.jobs {
            match job.status {
                JobStatus::Converting | JobStatus::Spooling | JobStatus::WaitingCooldown => {
                    job.status = JobStatus::Queued;
                    job.spool_job_id = None;
                }
                JobStatus::Queued
                | JobStatus::Completed
                | JobStatus::Failed
                | JobStatus::Cancelled => {}
            }
        }
    }
    if store.profiles.is_empty() {
        store
            .profiles
            .push(default_profile_from_settings(&AppSettings::default()));
    }
    if !store
        .profiles
        .iter()
        .any(|p| p.id == store.active_profile_id)
    {
        store.active_profile_id = store.profiles[0].id.clone();
    }
}

/// Repair page counts persisted by older builds (notably the bogus
/// `Some(0)`): re-extract from the source file when it still exists.
/// Only the count/dimensions are healed; everything else is untouched.
pub fn heal_page_counts(store: &mut ProfilesStore) {
    for profile in &mut store.profiles {
        for job in &mut profile.jobs {
            if matches!(job.metadata.page_count, Some(0) | None) {
                let path = Path::new(&job.source_path);
                if path.exists() {
                    let fresh = crate::converter::extract_metadata(path, job.format);
                    if fresh.page_count.map(|n| n > 0).unwrap_or(false) {
                        job.metadata.page_count = fresh.page_count;
                        if job.metadata.image_width_px.is_none() {
                            job.metadata.image_width_px = fresh.image_width_px;
                        }
                        if job.metadata.image_height_px.is_none() {
                            job.metadata.image_height_px = fresh.image_height_px;
                        }
                        if job.metadata.page_width_mm.is_none() {
                            job.metadata.page_width_mm = fresh.page_width_mm;
                        }
                        if job.metadata.page_height_mm.is_none() {
                            job.metadata.page_height_mm = fresh.page_height_mm;
                        }
                    } else {
                        job.metadata.page_count = None;
                    }
                } else {
                    job.metadata.page_count = None;
                }
            }
        }
    }
}

pub fn load_profiles_store(path: &Path, fallback_settings: &AppSettings) -> ProfilesStore {
    let Ok(text) = std::fs::read_to_string(path) else {
        let def = default_profile_from_settings(fallback_settings);
        return ProfilesStore {
            version: 1,
            active_profile_id: def.id.clone(),
            multi_printer_mode: MultiPrinterMode::Parallel,
            profiles: vec![def],
        };
    };
    match serde_json::from_str::<ProfilesStore>(&text) {
        Ok(mut store) => {
            heal_page_counts(&mut store);
            recover_interrupted_jobs(&mut store);
            store
        }
        Err(e) => {
            eprintln!("warning: ignoring corrupt profiles file {}: {e}", path.display());
            let def = default_profile_from_settings(fallback_settings);
            ProfilesStore {
                version: 1,
                active_profile_id: def.id.clone(),
                multi_printer_mode: MultiPrinterMode::Parallel,
                profiles: vec![def],
            }
        }
    }
}

pub fn save_profiles_store(path: &Path, store: &ProfilesStore) -> AppResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(store)
        .map_err(|e| AppError::msg(format!("could not serialise profiles: {e}")))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{FileFormat, FileMetadata, PrintJob, PrintStyle};

    #[test]
    fn recovers_interrupted_jobs_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.json");
        let store = ProfilesStore {
            version: 1,
            active_profile_id: "p1".to_string(),
            multi_printer_mode: MultiPrinterMode::Parallel,
            profiles: vec![ProfileData {
                id: "p1".to_string(),
                name: "Invoices".to_string(),
                printer: Some("HP".to_string()),
                timing: Default::default(),
                default_style: PrintStyle::default(),
                recursive_folders: false,
                report_page: false,
                remove_printed_items: false,
                post_processing: Default::default(),
                priority_order: 0,
                jobs: vec![
                    PrintJob {
                        id: "j1".to_string(),
                        source_path: "a.pdf".to_string(),
                        file_name: "a.pdf".to_string(),
                        format: FileFormat::Pdf,
                        status: JobStatus::Completed,
                        per_job_delay_secs: None,
                        spool_job_id: None,
                        error: None,
                        warning: None,
                        metadata: FileMetadata::default(),
                        print_style: PrintStyle::default(),
                    },
                    PrintJob {
                        id: "j2".to_string(),
                        source_path: "b.pdf".to_string(),
                        file_name: "b.pdf".to_string(),
                        format: FileFormat::Pdf,
                        status: JobStatus::Spooling,
                        per_job_delay_secs: None,
                        spool_job_id: Some("42".to_string()),
                        error: None,
                        warning: None,
                        metadata: FileMetadata::default(),
                        print_style: PrintStyle::default(),
                    },
                ],
            }],
        };
        save_profiles_store(&path, &store).unwrap();
        let loaded = load_profiles_store(&path, &AppSettings::default());
        assert_eq!(loaded.profiles[0].jobs[0].status, JobStatus::Completed);
        assert_eq!(loaded.profiles[0].jobs[1].status, JobStatus::Queued);
        assert_eq!(loaded.profiles[0].jobs[1].spool_job_id, None);
    }

    #[test]
    fn heal_repairs_zero_page_counts() {
        use crate::models::PageSize;
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("heal-me.pdf");
        crate::converter::make_text_pdf(
            &pdf,
            &["line one".to_string(), "line two".to_string()],
            PageSize::A4,
        )
        .unwrap();
        let mut store = ProfilesStore {
            version: 1,
            active_profile_id: "p1".to_string(),
            multi_printer_mode: MultiPrinterMode::Parallel,
            profiles: vec![ProfileData {
                id: "p1".to_string(),
                name: "Heal".to_string(),
                printer: None,
                timing: Default::default(),
                default_style: PrintStyle::default(),
                recursive_folders: false,
                report_page: false,
                remove_printed_items: false,
                post_processing: Default::default(),
                priority_order: 0,
                jobs: vec![PrintJob {
                    id: "j1".to_string(),
                    source_path: pdf.to_string_lossy().into_owned(),
                    file_name: "heal-me.pdf".to_string(),
                    format: FileFormat::Pdf,
                    status: JobStatus::Queued,
                    per_job_delay_secs: None,
                    spool_job_id: None,
                    error: None,
                    warning: None,
                    metadata: FileMetadata {
                        page_count: Some(0),
                        ..Default::default()
                    },
                    print_style: PrintStyle::default(),
                }],
            }],
        };
        heal_page_counts(&mut store);
        assert_eq!(store.profiles[0].jobs[0].metadata.page_count, Some(1));
    }
}
