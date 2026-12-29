use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::mpsc;

use crate::engine::BatchEngine;
use crate::models::{
    AddResult, AppSettings, BatchPhase, BatchState, ControlCommand, FileFormat, JobStatus,
    MultiPrinterMode, PageSize, PortableProfile, PostProcessingSettings, PrintJob, PrintStyle,
    ProfileData, ProfileSummary, ProfilesStore, ProgressEvent, StartConfig, TimingConfig,
};
use crate::printer::PlatformBackend;
use crate::profiles;
use crate::settings;

pub struct ProfileEntry {
    pub data: ProfileData,
    pub batch: Arc<Mutex<BatchState>>,
    pub control_tx: Option<mpsc::UnboundedSender<ControlCommand>>,
}

impl ProfileEntry {
    fn from_data(mut data: ProfileData) -> Self {
        let jobs = std::mem::take(&mut data.jobs);
        let batch = BatchState {
            profile_id: data.id.clone(),
            jobs,
            phase: BatchPhase::Idle,
            is_paused: false,
        };
        ProfileEntry {
            data,
            batch: Arc::new(Mutex::new(batch)),
            control_tx: None,
        }
    }

    fn to_data(&self) -> ProfileData {
        let guard = self.batch.lock().expect("batch state mutex poisoned");
        let mut d = self.data.clone();
        d.jobs = guard.jobs.clone();
        d
    }

    fn to_summary(&self) -> ProfileSummary {
        let guard = self.batch.lock().expect("batch state mutex poisoned");
        ProfileSummary {
            id: self.data.id.clone(),
            name: self.data.name.clone(),
            printer: self.data.printer.clone(),
            priority_order: self.data.priority_order,
            phase: guard.phase,
            is_paused: guard.is_paused,
            queued_count: guard
                .jobs
                .iter()
                .filter(|j| j.status == JobStatus::Queued)
                .count(),
            completed_count: guard
                .jobs
                .iter()
                .filter(|j| j.status == JobStatus::Completed)
                .count(),
            total_count: guard.jobs.len(),
            default_style: self.data.default_style.clone(),
            timing: self.data.timing.clone(),
            recursive_folders: self.data.recursive_folders,
            report_page: self.data.report_page,
            remove_printed_items: self.data.remove_printed_items,
            post_processing: self.data.post_processing.clone(),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ProfilesOverview {
    pub profiles: Vec<ProfileSummary>,
    pub active_profile_id: String,
    pub multi_printer_mode: MultiPrinterMode,
}

pub struct AppState {
    pub profiles: Arc<Mutex<Vec<ProfileEntry>>>,
    pub active_profile_id: Arc<Mutex<String>>,
    pub multi_printer_mode: Arc<Mutex<MultiPrinterMode>>,
}

impl AppState {
    pub fn new() -> Self {
        let def = profiles::default_profile_from_settings(&AppSettings::default());
        let def_id = def.id.clone();
        AppState {
            profiles: Arc::new(Mutex::new(vec![ProfileEntry::from_data(def)])),
            active_profile_id: Arc::new(Mutex::new(def_id)),
            multi_printer_mode: Arc::new(Mutex::new(MultiPrinterMode::Parallel)),
        }
    }

    pub fn load_from_disk(&self, app: &AppHandle) {
        let fallback = settings::settings_path(app)
            .map(|p| settings::load_settings(&p))
            .unwrap_or_default();
        let Ok(path) = profiles::profiles_path(app) else {
            return;
        };
        let store = profiles::load_profiles_store(&path, &fallback);
        let mut entries: Vec<ProfileEntry> = store
            .profiles
            .into_iter()
            .map(ProfileEntry::from_data)
            .collect();
        entries.sort_by_key(|e| e.data.priority_order);
        for (i, e) in entries.iter_mut().enumerate() {
            e.data.priority_order = i;
        }
        *self.profiles.lock().expect("profiles mutex poisoned") = entries;
        *self
            .active_profile_id
            .lock()
            .expect("active profile mutex poisoned") = store.active_profile_id;
        *self
            .multi_printer_mode
            .lock()
            .expect("multi_printer_mode mutex poisoned") = store.multi_printer_mode;
    }

    pub fn persist(&self, app: &AppHandle) {
        persist_store(
            app,
            &self.profiles,
            &self.active_profile_id,
            &self.multi_printer_mode,
        );
    }

    fn active_id(&self) -> String {
        self.active_profile_id
            .lock()
            .expect("active profile mutex poisoned")
            .clone()
    }

    fn active_batch(&self) -> Arc<Mutex<BatchState>> {
        let id = self.active_id();
        let guard = self.profiles.lock().expect("profiles mutex poisoned");
        guard
            .iter()
            .find(|p| p.data.id == id)
            .unwrap_or(&guard[0])
            .batch
            .clone()
    }

    pub fn snapshot(&self) -> ProgressEvent {
        let batch = self.active_batch();
        let guard = batch.lock().expect("batch state mutex poisoned");
        guard.snapshot(None, None, None)
    }

    pub fn overview(&self) -> ProfilesOverview {
        let guard = self.profiles.lock().expect("profiles mutex poisoned");
        let mut summaries: Vec<ProfileSummary> = guard.iter().map(|p| p.to_summary()).collect();
        summaries.sort_by_key(|s| s.priority_order);
        ProfilesOverview {
            profiles: summaries,
            active_profile_id: self.active_id(),
            multi_printer_mode: *self
                .multi_printer_mode
                .lock()
                .expect("multi_printer_mode mutex poisoned"),
        }
    }

    fn is_running(&self) -> bool {
        self.active_batch()
            .lock()
            .expect("batch state mutex poisoned")
            .is_running()
    }

    fn is_paused(&self) -> bool {
        self.active_batch()
            .lock()
            .expect("batch state mutex poisoned")
            .is_paused
    }

    fn send_control(&self, cmd: ControlCommand) -> Result<(), String> {
        let id = self.active_id();
        self.send_control_to(&id, cmd)
    }

    fn send_control_to(&self, profile_id: &str, cmd: ControlCommand) -> Result<(), String> {
        let guard = self.profiles.lock().expect("profiles mutex poisoned");
        let entry = guard
            .iter()
            .find(|p| p.data.id == profile_id)
            .ok_or_else(|| "profile not found".to_string())?;
        let Some(tx) = entry.control_tx.as_ref() else {
            return Err("no batch is running".to_string());
        };
        tx.send(cmd).map_err(|_| "no batch is running".to_string())
    }
}

fn persist_store(
    app: &AppHandle,
    profiles: &Arc<Mutex<Vec<ProfileEntry>>>,
    active_profile_id: &Arc<Mutex<String>>,
    multi_printer_mode: &Arc<Mutex<MultiPrinterMode>>,
) {
    let Ok(path) = profiles::profiles_path(app) else {
        return;
    };
    let store = {
        let guard = profiles.lock().expect("profiles mutex poisoned");
        let active_id = active_profile_id
            .lock()
            .expect("active profile mutex poisoned")
            .clone();
        let mode = *multi_printer_mode
            .lock()
            .expect("multi_printer_mode mutex poisoned");
        ProfilesStore {
            version: 1,
            active_profile_id: active_id,
            multi_printer_mode: mode,
            profiles: guard.iter().map(|e| e.to_data()).collect(),
        }
    };
    if let Err(e) = profiles::save_profiles_store(&path, &store) {
        eprintln!("warning: could not save profiles: {e}");
    }
}

fn validate_queue_editable(state: &AppState) -> Result<(), String> {
    if state.is_running() && !state.is_paused() {
        return Err("pause printing before modifying the queue".to_string());
    }
    Ok(())
}

fn job_from_path(path: &Path) -> Result<PrintJob, String> {
    if !path.exists() {
        return Err(format!("{}: file not found", path.display()));
    }
    if !path.is_file() {
        return Err(format!("{}: not a file", path.display()));
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let format = FileFormat::from_extension(ext).ok_or_else(|| {
        format!(
            "{}: unsupported format (supported: pdf, docx, png, jpg, jpeg)",
            path.display()
        )
    })?;
    let mut job = PrintJob::new(path).map_err(|e| e.to_string())?;
    job.metadata = crate::converter::extract_metadata(path, format);
    Ok(job)
}

/// Collect supported files from a directory, sorted by file name.
/// `recursive` descends into subfolders; otherwise exactly one level.
fn collect_supported_files(dir: &Path, recursive: bool, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort_by(|a, b| {
        a.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
            .cmp(&b.file_name().unwrap_or_default().to_string_lossy().to_lowercase())
    });
    for path in paths {
        if path.is_file() {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if FileFormat::from_extension(ext).is_some() {
                out.push(path);
            }
        } else if path.is_dir() && recursive {
            collect_supported_files(&path, recursive, out);
        }
    }
}

/// Turn a mixed list of file/folder paths (picker, drag‑drop, paste, list
/// import) into queued jobs + rejection reasons.
fn jobs_from_inputs(inputs: &[String], recursive: bool, rejected: &mut Vec<String>) -> Vec<PrintJob> {
    let mut files: Vec<PathBuf> = Vec::new();
    for raw in inputs {
        let path = Path::new(raw.trim().trim_matches('"'));
        if path.is_dir() {
            collect_supported_files(path, recursive, &mut files);
        } else {
            match job_from_path(path) {
                Ok(_job) => files.push(path.to_path_buf()),
                Err(reason) => rejected.push(reason),
            }
        }
    }
    let mut jobs = Vec::new();
    for file in files {
        match job_from_path(&file) {
            Ok(job) => jobs.push(job),
            Err(reason) => rejected.push(reason),
        }
    }
    jobs
}

fn add_jobs(app: &AppHandle, state: &AppState, jobs: Vec<PrintJob>, rejected: Vec<String>) -> AddResult {
    let batch = state.active_batch();
    let snapshot = {
        let mut guard = batch.lock().expect("batch state mutex poisoned");
        guard.jobs.extend(jobs);
        guard.snapshot(None, None, None)
    };
    state.persist(app);
    AddResult { snapshot, rejected }
}

#[tauri::command]
pub async fn list_printers() -> Result<Vec<crate::models::PrinterInfo>, String> {
    PlatformBackend
        .list_printers()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_printer_capabilities(
    printer: String,
) -> Result<crate::models::PrinterCapabilities, String> {
    use crate::printer::PrintBackend as _;
    match PlatformBackend.capabilities(&printer).await {
        Ok(mut caps) => {
            if caps.printer.is_empty() {
                caps.printer = printer;
            }
            Ok(caps)
        }
        Err(_) => Ok(crate::models::PrinterCapabilities {
            printer,
            ..Default::default()
        }),
    }
}

#[tauri::command]
pub async fn get_environment_warnings() -> Vec<String> {
    let mut warnings = Vec::new();
    if crate::converter::find_libreoffice().is_none() {
        if crate::converter::word_automation_available().await {
            warnings.push(
                "LibreOffice was not found: .docx files will be converted with Microsoft Word automation (Windows)."
                    .to_string(),
            );
        } else {
            warnings.push(
                ".docx printing unavailable: neither LibreOffice nor Microsoft Word was found. Install one of them or remove .docx files from the queue."
                    .to_string(),
            );
        }
    }
    #[cfg(target_os = "windows")]
    if crate::printer::find_sumatra_pdf().is_none() {
        warnings.push(
            "SumatraPDF not found: Windows PDF printing will use the shell print fallback (may open your default PDF app, and print styles cannot be applied). Install SumatraPDF for silent printing."
                .to_string(),
        );
    }
    warnings
}

#[tauri::command]
pub fn add_files(app: AppHandle, state: State<'_, AppState>, paths: Vec<String>) -> Result<AddResult, String> {
    validate_queue_editable(&state)?;
    let mut rejected = Vec::new();
    let jobs = jobs_from_inputs(&paths, false, &mut rejected);
    Ok(add_jobs(&app, &state, jobs, rejected))
}

#[tauri::command]
pub fn add_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    recursive: bool,
) -> Result<AddResult, String> {
    validate_queue_editable(&state)?;
    let dir = Path::new(&path);
    if !dir.is_dir() {
        return Err(format!("folder not found: {path}"));
    }
    let mut rejected = Vec::new();
    let jobs = jobs_from_inputs(&[path], recursive, &mut rejected);
    Ok(add_jobs(&app, &state, jobs, rejected))
}

/// Paths copied in the OS file manager (Explorer/Finder/Nautilus), pasted
/// in the app. Windows reads the native CF_HDROP file list; other platforms
/// rely on the frontend's text/uri‑list fallback, so this returns empty.
#[tauri::command]
pub fn read_clipboard_files() -> Result<Vec<String>, String> {
    #[cfg(windows)]
    {
        let files = clipboard_win::get_clipboard::<Vec<String>, _>(
            clipboard_win::formats::FileList,
        )
        .map_err(|e| format!("could not read copied files from clipboard: {e}"))?;
        Ok(files)
    }
    #[cfg(not(windows))]
    {
        Ok(Vec::new())
    }
}

#[tauri::command]
pub fn add_pasted_paths(
    app: AppHandle,
    state: State<'_, AppState>,
    paths: Vec<String>,
    recursive: bool,
) -> Result<AddResult, String> {
    validate_queue_editable(&state)?;
    let mut rejected = Vec::new();
    let jobs = jobs_from_inputs(&paths, recursive, &mut rejected);
    Ok(add_jobs(&app, &state, jobs, rejected))
}

#[tauri::command]
pub fn import_list_file(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    recursive: bool,
) -> Result<AddResult, String> {
    validate_queue_editable(&state)?;
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("could not read list file {path}: {e}"))?;
    let lines: Vec<String> = text.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    let mut rejected = Vec::new();
    let jobs = jobs_from_inputs(&lines, recursive, &mut rejected);
    Ok(add_jobs(&app, &state, jobs, rejected))
}

#[tauri::command]
pub fn export_list_file(state: State<'_, AppState>, path: String) -> Result<usize, String> {
    let batch = state.active_batch();
    let guard = batch.lock().expect("batch state mutex poisoned");
    let mut out = String::new();
    for job in &guard.jobs {
        out.push_str(&job.source_path);
        out.push('\n');
    }
    let count = guard.jobs.len();
    drop(guard);
    std::fs::write(&path, out).map_err(|e| format!("could not write list file {path}: {e}"))?;
    Ok(count)
}

fn csv_escape(field: &str) -> String {
    if field.contains(',') || field.contains('"') || field.contains('\n') {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

#[tauri::command]
pub fn export_report(state: State<'_, AppState>, path: String) -> Result<usize, String> {
    let batch = state.active_batch();
    let guard = batch.lock().expect("batch state mutex poisoned");
    let mut out = String::from("filename,format,status,pages,size_bytes,copies,error,warning\n");
    for job in &guard.jobs {
        let pages = job.metadata.page_count.map(|n| n.to_string()).unwrap_or_default();
        let copies = job
            .print_style
            .copies
            .map(|n| n.to_string())
            .unwrap_or_default();
        let row = [
            job.file_name.clone(),
            job.format.as_str().to_string(),
            format!("{:?}", job.status).to_ascii_lowercase(),
            pages,
            job.metadata.file_size_bytes.to_string(),
            copies,
            job.error.clone().unwrap_or_default(),
            job.warning.clone().unwrap_or_default(),
        ];
        out.push_str(&row.iter().map(|f| csv_escape(f)).collect::<Vec<_>>().join(","));
        out.push('\n');
    }
    let count = guard.jobs.len();
    drop(guard);
    std::fs::write(&path, out).map_err(|e| format!("could not write report file {path}: {e}"))?;
    Ok(count)
}

/// Open a queued file in its default application. The path is looked up from
/// the queue by job id (never taken from the frontend), and must exist.
#[tauri::command]
pub fn open_job(app: AppHandle, state: State<'_, AppState>, id: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let path = {
        let batch = state.active_batch();
        let guard = batch.lock().expect("batch state mutex poisoned");
        let job = guard
            .jobs
            .iter()
            .find(|j| j.id == id)
            .ok_or_else(|| "job not found".to_string())?;
        job.path()
    };
    if !path.exists() {
        return Err(format!("file no longer exists: {}", path.display()));
    }
    app.opener()
        .open_path(path.display().to_string(), None::<&str>)
        .map_err(|e| format!("could not open file: {e}"))
}

#[tauri::command]
pub fn remove_job(app: AppHandle, state: State<'_, AppState>, id: String) -> Result<ProgressEvent, String> {
    validate_queue_editable(&state)?;
    let paused = state.is_running() && state.is_paused();
    let batch = state.active_batch();
    let snap = {
        let mut guard = batch.lock().expect("batch state mutex poisoned");
        guard.jobs.retain(|j| j.id != id || (paused && j.status != JobStatus::Queued));
        guard.snapshot(None, None, None)
    };
    state.persist(&app);
    Ok(snap)
}

#[tauri::command]
pub fn remove_jobs(app: AppHandle, state: State<'_, AppState>, ids: Vec<String>) -> Result<ProgressEvent, String> {
    validate_queue_editable(&state)?;
    let paused = state.is_running() && state.is_paused();
    let id_set: HashSet<String> = ids.into_iter().collect();
    let batch = state.active_batch();
    let snap = {
        let mut guard = batch.lock().expect("batch state mutex poisoned");
        guard.jobs.retain(|j| !id_set.contains(&j.id) || (paused && j.status != JobStatus::Queued));
        guard.snapshot(None, None, None)
    };
    state.persist(&app);
    Ok(snap)
}

#[tauri::command]
pub fn move_job(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    direction: String,
) -> Result<ProgressEvent, String> {
    validate_queue_editable(&state)?;
    let paused = state.is_running() && state.is_paused();
    let batch = state.active_batch();
    let snap = {
        let mut guard = batch.lock().expect("batch state mutex poisoned");
        let Some(pos) = guard.jobs.iter().position(|j| j.id == id) else {
            return Err("job not found".to_string());
        };
        if paused && guard.jobs[pos].status != JobStatus::Queued {
            return Err("only unprinted (queued) files can be reordered while paused".to_string());
        }
        let target = match direction.as_str() {
            "up" => {
                if paused {
                    (0..pos).rev().find(|&i| guard.jobs[i].status == JobStatus::Queued)
                } else {
                    pos.checked_sub(1)
                }
            }
            "down" => {
                if paused {
                    ((pos + 1)..guard.jobs.len()).find(|&i| guard.jobs[i].status == JobStatus::Queued)
                } else {
                    Some(pos + 1).filter(|t| *t < guard.jobs.len())
                }
            }
            other => return Err(format!("unknown direction: {other}")),
        };
        if let Some(target) = target {
            guard.jobs.swap(pos, target);
        }
        guard.snapshot(None, None, None)
    };
    state.persist(&app);
    Ok(snap)
}

/// Compute the new ordering after moving the selected indices one step as a
/// block (relative order preserved). `None` when already at the boundary.
/// Non‑contiguous selections move as one block anchored at their span.
fn reorder_indexes(len: usize, selected: &HashSet<usize>, up: bool) -> Option<Vec<usize>> {
    if selected.is_empty() {
        return None;
    }
    let mut selected_sorted: Vec<usize> = selected.iter().copied().filter(|i| *i < len).collect();
    selected_sorted.sort_unstable();
    if selected_sorted.is_empty() {
        return None;
    }
    let rest: Vec<usize> = (0..len).filter(|i| !selected.contains(i)).collect();
    let insert_at = if up {
        let first = selected_sorted[0];
        if first == 0 {
            return None;
        }
        first - 1
    } else {
        let last = *selected_sorted.last().unwrap();
        if last + 1 >= len {
            return None;
        }
        // In rest coordinates, the element after the block sits at index
        // (last + 1 - selected_count); insert after it.
        last - selected_sorted.len() + 2
    };
    let mut order: Vec<usize> = Vec::with_capacity(len);
    order.extend_from_slice(&rest[..insert_at.min(rest.len())]);
    order.extend_from_slice(&selected_sorted);
    order.extend_from_slice(&rest[insert_at.min(rest.len())..]);
    Some(order)
}

#[tauri::command]
pub fn move_jobs(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
    direction: String,
) -> Result<ProgressEvent, String> {
    validate_queue_editable(&state)?;
    let paused = state.is_running() && state.is_paused();
    let up = match direction.as_str() {
        "up" => true,
        "down" => false,
        other => return Err(format!("unknown direction: {other}")),
    };
    let batch = state.active_batch();
    let snap = {
        let mut guard = batch.lock().expect("batch state mutex poisoned");
        let id_set: HashSet<&str> = ids.iter().map(|s| s.as_str()).collect();
        if paused {
            let queued_indices: Vec<usize> = guard
                .jobs
                .iter()
                .enumerate()
                .filter(|(_, j)| j.status == JobStatus::Queued)
                .map(|(i, _)| i)
                .collect();
            let selected_in_queued: HashSet<usize> = queued_indices
                .iter()
                .enumerate()
                .filter(|(_, &orig_i)| id_set.contains(guard.jobs[orig_i].id.as_str()))
                .map(|(qi, _)| qi)
                .collect();
            if let Some(order) = reorder_indexes(queued_indices.len(), &selected_in_queued, up) {
                let queued_jobs: Vec<PrintJob> =
                    order.iter().map(|&qi| guard.jobs[queued_indices[qi]].clone()).collect();
                for (qi, &orig_i) in queued_indices.iter().enumerate() {
                    guard.jobs[orig_i] = queued_jobs[qi].clone();
                }
            }
        } else {
            let selected: HashSet<usize> = guard
                .jobs
                .iter()
                .enumerate()
                .filter(|(_, job)| id_set.contains(job.id.as_str()))
                .map(|(i, _)| i)
                .collect();
            if let Some(order) = reorder_indexes(guard.jobs.len(), &selected, up) {
                let old = guard.jobs.clone();
                guard.jobs = order.iter().map(|i| old[*i].clone()).collect();
            }
        }
        guard.snapshot(None, None, None)
    };
    state.persist(&app);
    Ok(snap)
}

#[tauri::command]
pub fn clear_jobs(app: AppHandle, state: State<'_, AppState>) -> Result<ProgressEvent, String> {
    validate_queue_editable(&state)?;
    let paused = state.is_running() && state.is_paused();
    let batch = state.active_batch();
    let snap = {
        let mut guard = batch.lock().expect("batch state mutex poisoned");
        if paused {
            guard.jobs.retain(|j| j.status != JobStatus::Queued);
        } else {
            guard.jobs.clear();
        }
        guard.snapshot(None, None, None)
    };
    state.persist(&app);
    Ok(snap)
}

#[tauri::command]
pub fn get_snapshot(state: State<'_, AppState>) -> ProgressEvent {
    state.snapshot()
}

#[tauri::command]
pub fn get_settings(app: AppHandle) -> Result<AppSettings, String> {
    let path = settings::settings_path(&app).map_err(|e| e.to_string())?;
    Ok(settings::load_settings(&path))
}

#[tauri::command]
pub fn save_settings(app: AppHandle, settings: AppSettings) -> Result<AppSettings, String> {
    let path = settings::settings_path(&app).map_err(|e| e.to_string())?;
    crate::settings::save_settings(&path, &settings).map_err(|e| e.to_string())?;
    Ok(settings)
}

/// Export the current settings object to a user‑chosen profile file.
#[tauri::command]
pub fn save_profile(path: String, settings: AppSettings) -> Result<(), String> {
    crate::settings::save_settings(Path::new(&path), &settings).map_err(|e| e.to_string())
}

/// Import a settings profile previously written by `save_profile`.
#[tauri::command]
pub fn load_profile(path: String) -> Result<AppSettings, String> {
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("could not read profile {path}: {e}"))?;
    serde_json::from_str::<AppSettings>(&text)
        .map_err(|e| format!("invalid settings profile {path}: {e}"))
}

/// Export the active profile's (possibly unsaved dialog) settings as a
/// shareable package to a user-chosen path. This is the *only* profile
/// flow that opens a file dialog; internal profiles auto-save in the app
/// profiles folder.
#[tauri::command]
pub fn export_portable_profile(
    state: State<'_, AppState>,
    profile_id: String,
    settings: AppSettings,
    path: String,
) -> Result<(), String> {
    let (name, printer) = {
        let guard = state.profiles.lock().expect("profiles mutex poisoned");
        let entry = guard
            .iter()
            .find(|p| p.data.id == profile_id)
            .ok_or_else(|| "profile not found".to_string())?;
        (entry.data.name.clone(), entry.data.printer.clone())
    };
    let portable = PortableProfile::from_settings(name, printer, &settings);
    let text = serde_json::to_string_pretty(&portable)
        .map_err(|e| format!("could not serialise profile: {e}"))?;
    std::fs::write(&path, text).map_err(|e| format!("could not write profile {path}: {e}"))
}

fn unique_import_name(existing: &[String], wanted: &str) -> String {
    let base = if wanted.trim().is_empty() {
        "Imported profile"
    } else {
        wanted.trim()
    };
    if !existing.iter().any(|n| n == base) {
        return base.to_string();
    }
    let mut i = 2u32;
    loop {
        let candidate = format!("{base} ({i})");
        if !existing.iter().any(|n| &candidate == n) {
            return candidate;
        }
        i += 1;
    }
}

/// Import a portable profile package (or a legacy settings/workspace file)
/// from a user-chosen path, creating a new internal profile in the app
/// profiles folder and making it active.
#[tauri::command]
pub fn import_portable_profile(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> Result<ProfilesOverview, String> {
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("could not read profile {path}: {e}"))?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("invalid profile file {path}: {e}"))?;
    let obj = value
        .as_object()
        .ok_or_else(|| format!("invalid profile file {path}: expected a JSON object"))?;

    let mut data: ProfileData = if obj.get("kind").and_then(|k| k.as_str())
        == Some(PortableProfile::KIND)
    {
        let portable: PortableProfile = serde_json::from_value(value.clone())
            .map_err(|e| format!("invalid portable profile {path}: {e}"))?;
        portable.into_profile(unique_profile_id(), 0)
    } else if obj.contains_key("jobs") {
        // Legacy full-workspace export: keep settings, drop the other
        // machine's file paths/queue entirely.
        let mut legacy: ProfileData = serde_json::from_value(value.clone())
            .map_err(|e| format!("invalid workspace profile {path}: {e}"))?;
        legacy.jobs.clear();
        legacy.id = unique_profile_id();
        legacy.priority_order = 0;
        legacy
    } else {
        // Legacy settings-only export (save_profile).
        let settings: AppSettings = serde_json::from_value(value.clone())
            .map_err(|e| format!("invalid settings profile {path}: {e}"))?;
        let stem = Path::new(&path)
            .file_stem()
            .map(|s| s.to_string_lossy().trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Imported profile".to_string());
        PortableProfile::from_settings(stem, None, &settings)
            .into_profile(unique_profile_id(), 0)
    };

    let new_id = data.id.clone();
    {
        let mut guard = state.profiles.lock().expect("profiles mutex poisoned");
        let existing: Vec<String> = guard.iter().map(|p| p.data.name.clone()).collect();
        data.name = unique_import_name(&existing, &data.name);
        // Name changed after entry creation? id is what matters; keep order.
        data.priority_order = guard.len();
        guard.push(ProfileEntry::from_data(data));
    }
    *state
        .active_profile_id
        .lock()
        .expect("active profile mutex poisoned") = new_id;
    state.persist(&app);
    Ok(state.overview())
}

fn launch_profile_engine(
    app: AppHandle,
    profiles_arc: Arc<Mutex<Vec<ProfileEntry>>>,
    active_id_arc: Arc<Mutex<String>>,
    mode_arc: Arc<Mutex<MultiPrinterMode>>,
    profile_id: String,
    config: StartConfig,
) -> Result<ProgressEvent, String> {
    let (control_tx, control_rx) = mpsc::unbounded_channel::<ControlCommand>();
    let batch = {
        let mut guard = profiles_arc.lock().expect("profiles mutex poisoned");
        let entry = guard
            .iter_mut()
            .find(|p| p.data.id == profile_id)
            .ok_or_else(|| "profile not found".to_string())?;
        let batch = entry.batch.clone();
        {
            let mut b = batch.lock().expect("batch state mutex poisoned");
            if b.is_running() {
                return Err(format!("profile '{}' is already running", entry.data.name));
            }
            if b.jobs.is_empty() {
                return Err(format!("profile '{}' has no files in the queue", entry.data.name));
            }
            for (job_id, delay) in config.per_job_delays.clone() {
                if let Some(job) = b.jobs.iter_mut().find(|j| j.id == job_id) {
                    job.per_job_delay_secs = delay;
                }
            }
            for (job_id, style) in config.per_job_styles.clone() {
                if let Some(job) = b.jobs.iter_mut().find(|j| j.id == job_id) {
                    job.print_style = style;
                }
            }
            let has_queued = b.jobs.iter().any(|j| j.status == JobStatus::Queued);
            if !has_queued {
                for job in b.jobs.iter_mut() {
                    job.status = JobStatus::Queued;
                    job.error = None;
                    job.warning = None;
                    job.spool_job_id = None;
                }
            }
            b.phase = BatchPhase::Running;
            b.is_paused = false;
        }
        entry.control_tx = Some(control_tx);
        batch
    };

    let snap = batch.lock().expect("batch state mutex poisoned").snapshot(None, None, None);

    let sink_app = app.clone();
    let on_event: crate::engine::EventSink = Arc::new(move |event| {
        let _ = sink_app.emit("batch://progress", event);
    });

    let p_app = app.clone();
    let p_profiles = profiles_arc.clone();
    let p_active = active_id_arc.clone();
    let p_mode = mode_arc.clone();
    let on_persist: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        persist_store(&p_app, &p_profiles, &p_active, &p_mode);
    });

    let engine = BatchEngine::new(PlatformBackend, batch, control_rx, on_event).with_persist(on_persist);
    tauri::async_runtime::spawn(async move {
        if let Err(e) = engine.run(config).await {
            eprintln!("batch engine stopped with error: {e}");
        }
    });

    Ok(snap)
}

#[tauri::command]
pub fn start_batch(
    app: AppHandle,
    state: State<'_, AppState>,
    mut config: StartConfig,
) -> Result<ProgressEvent, String> {
    if config.printer.trim().is_empty() {
        return Err("select a printer first".to_string());
    }
    if config.timing.poll_interval_ms == 0 {
        config.timing.poll_interval_ms = 1000;
    }
    let profile_id = state.active_id();
    {
        let mut guard = state.profiles.lock().expect("profiles mutex poisoned");
        if let Some(entry) = guard.iter_mut().find(|p| p.data.id == profile_id) {
            entry.data.printer = Some(config.printer.clone());
            entry.data.timing = config.timing.clone();
            entry.data.default_style = config.default_style.clone();
            entry.data.report_page = config.report_page;
            entry.data.remove_printed_items = config.remove_printed_items;
            entry.data.post_processing = config.post_processing.clone();
        }
    }
    let snap = launch_profile_engine(
        app.clone(),
        state.profiles.clone(),
        state.active_profile_id.clone(),
        state.multi_printer_mode.clone(),
        profile_id,
        config,
    )?;
    state.persist(&app);
    Ok(snap)
}

#[tauri::command]
pub fn pause_batch(state: State<'_, AppState>) -> Result<(), String> {
    state.send_control(ControlCommand::Pause)
}

#[tauri::command]
pub fn resume_batch(state: State<'_, AppState>) -> Result<(), String> {
    state.send_control(ControlCommand::Resume)
}

#[tauri::command]
pub fn skip_cooldown(state: State<'_, AppState>) -> Result<(), String> {
    state.send_control(ControlCommand::SkipCooldown)
}

#[tauri::command]
pub fn cancel_batch(state: State<'_, AppState>) -> Result<(), String> {
    state.send_control(ControlCommand::CancelBatch)
}

#[tauri::command]
pub fn update_job_styles(
    app: AppHandle,
    state: State<'_, AppState>,
    updates: Vec<(String, PrintStyle)>,
) -> Result<ProgressEvent, String> {
    validate_queue_editable(&state)?;
    let batch = state.active_batch();
    let snapshot = {
        let mut guard = batch.lock().expect("batch state mutex poisoned");
        let mut updated = 0usize;
        for (job_id, style) in updates {
            if let Some(job) = guard.jobs.iter_mut().find(|j| j.id == job_id) {
                if job.status == JobStatus::Queued {
                    job.print_style = style;
                    updated += 1;
                }
            }
        }
        if updated == 0 {
            return Err("only unprinted (queued) files can have their style changed".to_string());
        }
        guard.snapshot(None, None, None)
    };
    state.persist(&app);
    let _ = app.emit("batch://progress", snapshot.clone());
    Ok(snapshot)
}

#[tauri::command]
pub fn update_job_delay(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    delay: Option<u32>,
) -> Result<ProgressEvent, String> {
    validate_queue_editable(&state)?;
    let batch = state.active_batch();
    let snapshot = {
        let mut guard = batch.lock().expect("batch state mutex poisoned");
        let Some(job) = guard.jobs.iter_mut().find(|j| j.id == id) else {
            return Err("job not found".to_string());
        };
        if job.status != JobStatus::Queued {
            return Err("only unprinted (queued) files can have their delay changed".to_string());
        }
        job.per_job_delay_secs = delay;
        guard.snapshot(None, None, None)
    };
    state.persist(&app);
    Ok(snapshot)
}

#[tauri::command]
pub fn reset_batch(app: AppHandle, state: State<'_, AppState>) -> Result<ProgressEvent, String> {
    if state.is_running() {
        if !state.is_paused() {
            return Err("pause or cancel the batch before resetting".to_string());
        }
        state.send_control(ControlCommand::ResetBatch)?;
        return Ok(state.snapshot());
    }
    let batch = state.active_batch();
    let snapshot = {
        let mut guard = batch.lock().expect("batch state mutex poisoned");
        guard.phase = BatchPhase::Idle;
        guard.is_paused = false;
        for job in guard.jobs.iter_mut() {
            job.status = JobStatus::Queued;
            job.error = None;
            job.warning = None;
            job.spool_job_id = None;
        }
        guard.snapshot(None, None, Some("Batch reset — all files queued".to_string()))
    };
    state.persist(&app);
    let _ = app.emit("batch://progress", snapshot.clone());
    Ok(snapshot)
}

#[tauri::command]
pub fn sort_jobs(
    app: AppHandle,
    state: State<'_, AppState>,
    by: String,
    ascending: bool,
) -> Result<ProgressEvent, String> {
    validate_queue_editable(&state)?;
    let paused = state.is_running() && state.is_paused();
    let default_copies = {
        let active_id = state.active_id();
        let guard = state.profiles.lock().expect("profiles mutex poisoned");
        guard
            .iter()
            .find(|p| p.data.id == active_id)
            .and_then(|p| p.data.default_style.copies)
            .unwrap_or(1)
            .max(1)
    };
    let batch = state.active_batch();
    let snap = {
        let mut guard = batch.lock().expect("batch state mutex poisoned");
        let status_rank = |s: JobStatus| -> u8 {
            match s {
                JobStatus::Queued => 0,
                JobStatus::Converting => 1,
                JobStatus::Spooling => 2,
                JobStatus::WaitingCooldown => 3,
                JobStatus::Completed => 4,
                JobStatus::Failed => 5,
                JobStatus::Cancelled => 6,
            }
        };
        let cmp_jobs = |a: &PrintJob, b: &PrintJob| {
            // Pages sort with unknown counts last in *both* directions, so
            // that arm bakes its ordering and skips the outer reverse.
            let mut pages_special = false;
            let ord = match by.as_str() {
                "filename" => a
                    .file_name
                    .to_lowercase()
                    .cmp(&b.file_name.to_lowercase()),
                "format" => a
                    .format
                    .as_str()
                    .cmp(b.format.as_str())
                    .then_with(|| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase())),
                "pages" => match (a.metadata.page_count, b.metadata.page_count) {
                    (Some(x), Some(y)) => x
                        .cmp(&y)
                        .then_with(|| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase())),
                    (Some(_), None) => {
                        pages_special = true;
                        std::cmp::Ordering::Less
                    }
                    (None, Some(_)) => {
                        pages_special = true;
                        std::cmp::Ordering::Greater
                    }
                    (None, None) => {
                        pages_special = true;
                        a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase())
                    }
                },
                "size" => a
                    .metadata
                    .file_size_bytes
                    .cmp(&b.metadata.file_size_bytes)
                    .then_with(|| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase())),
                "copies" => a
                    .print_style
                    .copies
                    .unwrap_or(default_copies)
                    .max(1)
                    .cmp(
                        &b.print_style
                            .copies
                            .unwrap_or(default_copies)
                            .max(1),
                    )
                    .then_with(|| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase())),
                "status" => status_rank(a.status)
                    .cmp(&status_rank(b.status))
                    .then_with(|| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase())),
                _ => std::cmp::Ordering::Equal,
            };
            if pages_special || ascending {
                ord
            } else {
                ord.reverse()
            }
        };
        if paused {
            let queued_indices: Vec<usize> = guard
                .jobs
                .iter()
                .enumerate()
                .filter(|(_, j)| j.status == JobStatus::Queued)
                .map(|(i, _)| i)
                .collect();
            let mut queued_jobs: Vec<PrintJob> =
                queued_indices.iter().map(|&i| guard.jobs[i].clone()).collect();
            queued_jobs.sort_by(cmp_jobs);
            for (qi, &orig_i) in queued_indices.iter().enumerate() {
                guard.jobs[orig_i] = queued_jobs[qi].clone();
            }
        } else {
            guard.jobs.sort_by(cmp_jobs);
        }
        guard.snapshot(None, None, None)
    };
    state.persist(&app);
    Ok(snap)
}

#[tauri::command]
pub fn get_app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[tauri::command]
pub fn open_url(app: AppHandle, url: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    if !url.starts_with("https://") {
        return Err("only https URLs are allowed".to_string());
    }
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| format!("could not open URL: {e}"))
}

#[tauri::command]
pub fn get_profiles_overview(state: State<'_, AppState>) -> ProfilesOverview {
    state.overview()
}

#[tauri::command]
pub fn create_profile(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    duplicate_from_active: bool,
    source_profile_id: Option<String>,
) -> Result<ProfilesOverview, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("profile name cannot be empty".to_string());
    }
    let id = format!(
        "prof-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    {
        let mut guard = state.profiles.lock().expect("profiles mutex poisoned");
        let active_id = state.active_id();
        let src_id = source_profile_id
            .as_deref()
            .filter(|sid| guard.iter().any(|p| p.data.id == *sid))
            .unwrap_or(active_id.as_str());
        let mut data = if source_profile_id.is_some() || duplicate_from_active {
            let src = guard
                .iter()
                .find(|p| p.data.id == src_id)
                .unwrap_or(&guard[0]);
            let mut d = src.data.clone();
            d.jobs = Vec::new();
            d
        } else {
            profiles::default_profile_from_settings(&AppSettings::default())
        };
        data.id = id.clone();
        data.name = trimmed.to_string();
        data.priority_order = guard.len();
        guard.push(ProfileEntry::from_data(data));
    }
    *state
        .active_profile_id
        .lock()
        .expect("active profile mutex poisoned") = id;
    state.persist(&app);
    Ok(state.overview())
}

/// Copy printer, timing, default style and post-processing from one profile
/// into another (the queue and name of the target stay untouched).
#[tauri::command]
pub fn apply_profile_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    source_profile_id: String,
    target_profile_id: String,
) -> Result<ProfilesOverview, String> {
    if source_profile_id == target_profile_id {
        return Err("choose two different profiles".to_string());
    }
    {
        let mut guard = state.profiles.lock().expect("profiles mutex poisoned");
        let src = guard
            .iter()
            .find(|p| p.data.id == source_profile_id)
            .ok_or_else(|| "source profile not found".to_string())?
            .data
            .clone();
        let target = guard
            .iter_mut()
            .find(|p| p.data.id == target_profile_id)
            .ok_or_else(|| "target profile not found".to_string())?;
        if target
            .batch
            .lock()
            .expect("batch state mutex poisoned")
            .is_running()
        {
            return Err("cannot change settings of a profile while it is printing".to_string());
        }
        target.data.printer = src.printer;
        target.data.timing = src.timing;
        target.data.default_style = src.default_style;
        target.data.recursive_folders = src.recursive_folders;
        target.data.report_page = src.report_page;
        target.data.remove_printed_items = src.remove_printed_items;
        target.data.post_processing = src.post_processing;
    }
    state.persist(&app);
    Ok(state.overview())
}

#[tauri::command]
pub fn get_profiles_location(app: AppHandle) -> Result<String, String> {
    profiles::profiles_path(&app)
        .map(|p| p.display().to_string())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_jobs_status(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
    status: String,
) -> Result<ProgressEvent, String> {
    if state.is_running() && !state.is_paused() {
        return Err("pause printing before changing file status".to_string());
    }
    let new_status = match status.as_str() {
        "queued" => JobStatus::Queued,
        "completed" => JobStatus::Completed,
        "failed" => JobStatus::Failed,
        "cancelled" => JobStatus::Cancelled,
        other => return Err(format!("unknown status: {other}")),
    };
    let paused = state.is_running() && state.is_paused();
    let id_set: HashSet<String> = ids.into_iter().collect();
    let batch = state.active_batch();
    let snapshot = {
        let mut guard = batch.lock().expect("batch state mutex poisoned");
        let mut changed = 0usize;
        for job in guard.jobs.iter_mut() {
            if !id_set.contains(&job.id) {
                continue;
            }
            // Never override a file that is actively being processed.
            if paused
                && matches!(
                    job.status,
                    JobStatus::Converting | JobStatus::Spooling | JobStatus::WaitingCooldown
                )
            {
                continue;
            }
            job.status = new_status;
            match new_status {
                JobStatus::Queued => {
                    job.error = None;
                    job.warning = None;
                    job.spool_job_id = None;
                }
                JobStatus::Completed => {
                    job.error = None;
                    job.warning = None;
                }
                JobStatus::Failed => {
                    if job.error.is_none() {
                        job.error = Some("marked as failed by user".to_string());
                    }
                }
                JobStatus::Cancelled => {
                    if job.error.is_none() {
                        job.error = Some("marked as cancelled by user".to_string());
                    }
                }
                JobStatus::Converting | JobStatus::Spooling | JobStatus::WaitingCooldown => {
                    unreachable!("set_jobs_status only accepts user-facing statuses")
                }
            }
            changed += 1;
        }
        if changed == 0 {
            return Err("no selected files could change status".to_string());
        }
        if !paused && matches!(guard.phase, BatchPhase::Done | BatchPhase::Cancelled) {
            guard.phase = BatchPhase::Idle;
        }
        guard.snapshot(None, None, None)
    };
    state.persist(&app);
    let _ = app.emit("batch://progress", snapshot.clone());
    Ok(snapshot)
}

fn unique_profile_id() -> String {
    format!(
        "prof-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    )
}

/// Create a new profile that contains the given files and make it active.
/// Used by "Open with KofiPrint" and by the "Open in new profile" button.
fn create_profile_with_files_inner(
    app: &AppHandle,
    state: &AppState,
    name: Option<String>,
    paths: Vec<String>,
    recursive: bool,
) -> Result<ProfilesOverview, String> {
    let mut rejected = Vec::new();
    let jobs = jobs_from_inputs(&paths, recursive, &mut rejected);
    if jobs.is_empty() {
        let detail = if rejected.is_empty() {
            "no supported files found".to_string()
        } else {
            rejected.join("; ")
        };
        return Err(detail);
    }
    let derived_name = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| {
        jobs.first()
            .and_then(|j| j.path().parent().map(|p| p.to_path_buf()))
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .filter(|n| !n.trim().is_empty())
            .map(|folder| format!("Opened: {folder}"))
            .unwrap_or_else(|| "Opened files".to_string())
    });
    let id = unique_profile_id();
    {
        let mut guard = state.profiles.lock().expect("profiles mutex poisoned");
        let active_id = state.active_id();
        let mut data = guard
            .iter()
            .find(|p| p.data.id == active_id)
            .map(|p| p.data.clone())
            .unwrap_or_else(|| profiles::default_profile_from_settings(&AppSettings::default()));
        data.id = id.clone();
        data.name = derived_name;
        data.priority_order = guard.len();
        data.jobs = jobs;
        guard.push(ProfileEntry::from_data(data));
    }
    *state
        .active_profile_id
        .lock()
        .expect("active profile mutex poisoned") = id;
    state.persist(app);
    Ok(state.overview())
}

#[tauri::command]
pub fn create_profile_with_files(
    app: AppHandle,
    state: State<'_, AppState>,
    name: Option<String>,
    paths: Vec<String>,
    recursive: bool,
) -> Result<ProfilesOverview, String> {
    create_profile_with_files_inner(&app, &state, name, paths, recursive)
}

/// When KofiPrint is launched with file paths ("Open with", command line or
/// file association), put those files into a fresh profile.
pub fn open_launch_files(app: &AppHandle) {
    let paths: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| !a.starts_with('-'))
        .filter(|a| Path::new(a).is_file())
        .collect();
    if paths.is_empty() {
        return;
    }
    let state = app.state::<AppState>();
    if let Err(e) = create_profile_with_files_inner(app, &state, None, paths, true) {
        eprintln!("could not open launch files: {e}");
    }
}

#[tauri::command]
pub fn switch_profile(
    app: AppHandle,
    state: State<'_, AppState>,
    profile_id: String,
) -> Result<ProgressEvent, String> {
    {
        let guard = state.profiles.lock().expect("profiles mutex poisoned");
        if !guard.iter().any(|p| p.data.id == profile_id) {
            return Err("profile not found".to_string());
        }
    }
    *state
        .active_profile_id
        .lock()
        .expect("active profile mutex poisoned") = profile_id;
    state.persist(&app);
    Ok(state.snapshot())
}

#[tauri::command]
pub fn rename_profile(
    app: AppHandle,
    state: State<'_, AppState>,
    profile_id: String,
    name: String,
) -> Result<ProfilesOverview, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("profile name cannot be empty".to_string());
    }
    {
        let mut guard = state.profiles.lock().expect("profiles mutex poisoned");
        let entry = guard
            .iter_mut()
            .find(|p| p.data.id == profile_id)
            .ok_or_else(|| "profile not found".to_string())?;
        entry.data.name = trimmed.to_string();
    }
    state.persist(&app);
    Ok(state.overview())
}

#[tauri::command]
pub fn delete_profile(
    app: AppHandle,
    state: State<'_, AppState>,
    profile_id: String,
) -> Result<ProfilesOverview, String> {
    {
        let mut guard = state.profiles.lock().expect("profiles mutex poisoned");
        if guard.len() <= 1 {
            return Err("cannot delete the last profile".to_string());
        }
        let pos = guard
            .iter()
            .position(|p| p.data.id == profile_id)
            .ok_or_else(|| "profile not found".to_string())?;
        if guard[pos]
            .batch
            .lock()
            .expect("batch state mutex poisoned")
            .is_running()
        {
            return Err("cannot delete a profile while it is printing".to_string());
        }
        guard.remove(pos);
        for (i, e) in guard.iter_mut().enumerate() {
            e.data.priority_order = i;
        }
        let mut active = state
            .active_profile_id
            .lock()
            .expect("active profile mutex poisoned");
        if *active == profile_id {
            *active = guard[0].data.id.clone();
        }
    }
    state.persist(&app);
    Ok(state.overview())
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub fn update_profile_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    profile_id: String,
    printer: Option<String>,
    timing: TimingConfig,
    default_style: PrintStyle,
    recursive_folders: bool,
    report_page: bool,
    remove_printed_items: bool,
    post_processing: PostProcessingSettings,
) -> Result<ProfilesOverview, String> {
    {
        let mut guard = state.profiles.lock().expect("profiles mutex poisoned");
        let entry = guard
            .iter_mut()
            .find(|p| p.data.id == profile_id)
            .ok_or_else(|| "profile not found".to_string())?;
        entry.data.printer = printer;
        entry.data.timing = timing;
        entry.data.default_style = default_style;
        entry.data.recursive_folders = recursive_folders;
        entry.data.report_page = report_page;
        entry.data.remove_printed_items = remove_printed_items;
        entry.data.post_processing = post_processing;
    }
    state.persist(&app);
    Ok(state.overview())
}

#[tauri::command]
pub fn set_profile_order(
    app: AppHandle,
    state: State<'_, AppState>,
    ordered_ids: Vec<String>,
) -> Result<ProfilesOverview, String> {
    {
        let mut guard = state.profiles.lock().expect("profiles mutex poisoned");
        for (idx, id) in ordered_ids.iter().enumerate() {
            if let Some(entry) = guard.iter_mut().find(|p| p.data.id == *id) {
                entry.data.priority_order = idx;
            }
        }
        guard.sort_by_key(|e| e.data.priority_order);
        for (i, e) in guard.iter_mut().enumerate() {
            e.data.priority_order = i;
        }
    }
    state.persist(&app);
    Ok(state.overview())
}

#[tauri::command]
pub fn set_multi_printer_mode(
    app: AppHandle,
    state: State<'_, AppState>,
    mode: MultiPrinterMode,
) -> ProfilesOverview {
    *state
        .multi_printer_mode
        .lock()
        .expect("multi_printer_mode mutex poisoned") = mode;
    state.persist(&app);
    state.overview()
}

#[tauri::command]
pub fn export_workspace_profile(
    state: State<'_, AppState>,
    profile_id: String,
    path: String,
) -> Result<(), String> {
    let data = {
        let guard = state.profiles.lock().expect("profiles mutex poisoned");
        let entry = guard
            .iter()
            .find(|p| p.data.id == profile_id)
            .ok_or_else(|| "profile not found".to_string())?;
        entry.to_data()
    };
    let text = serde_json::to_string_pretty(&data)
        .map_err(|e| format!("could not serialise profile: {e}"))?;
    std::fs::write(&path, text).map_err(|e| format!("could not write profile {path}: {e}"))
}

#[tauri::command]
pub fn import_workspace_profile(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> Result<ProfilesOverview, String> {
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("could not read profile {path}: {e}"))?;
    let mut data = serde_json::from_str::<ProfileData>(&text)
        .map_err(|e| format!("invalid workspace profile {path}: {e}"))?;
    data.id = format!(
        "prof-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    for job in &mut data.jobs {
        match job.status {
            JobStatus::Converting | JobStatus::Spooling | JobStatus::WaitingCooldown => {
                job.status = JobStatus::Queued;
                job.spool_job_id = None;
            }
            _ => {}
        }
    }
    let new_id = data.id.clone();
    {
        let mut guard = state.profiles.lock().expect("profiles mutex poisoned");
        data.priority_order = guard.len();
        guard.push(ProfileEntry::from_data(data));
    }
    *state
        .active_profile_id
        .lock()
        .expect("active profile mutex poisoned") = new_id;
    state.persist(&app);
    Ok(state.overview())
}

#[tauri::command]
pub fn start_all_profiles(
    app: AppHandle,
    state: State<'_, AppState>,
    page_size: PageSize,
) -> Result<ProfilesOverview, String> {
    let mode = *state
        .multi_printer_mode
        .lock()
        .expect("multi_printer_mode mutex poisoned");

    // Collect eligible profiles (have printer + queued files, not already running) in priority_order.
    let mut targets: Vec<(String, String, StartConfig, Arc<Mutex<BatchState>>, mpsc::UnboundedReceiver<ControlCommand>)> = Vec::new();
    {
        let mut guard = state.profiles.lock().expect("profiles mutex poisoned");
        guard.sort_by_key(|e| e.data.priority_order);
        for entry in guard.iter_mut() {
            let Some(printer) = entry.data.printer.clone().filter(|p| !p.trim().is_empty()) else {
                continue;
            };
            let mut b = entry.batch.lock().expect("batch state mutex poisoned");
            if b.is_running() || !b.jobs.iter().any(|j| j.status == JobStatus::Queued) {
                continue;
            }
            b.phase = BatchPhase::Running;
            b.is_paused = false;
            drop(b);
            let (tx, rx) = mpsc::unbounded_channel::<ControlCommand>();
            entry.control_tx = Some(tx);
            let cfg = StartConfig {
                printer: printer.clone(),
                timing: entry.data.timing.clone(),
                page_size,
                default_style: entry.data.default_style.clone(),
                report_page: entry.data.report_page,
                remove_printed_items: entry.data.remove_printed_items,
                post_processing: entry.data.post_processing.clone(),
                per_job_delays: Vec::new(),
                per_job_styles: Vec::new(),
            };
            targets.push((entry.data.id.clone(), printer, cfg, entry.batch.clone(), rx));
        }
    }

    if targets.is_empty() {
        return Err("no profiles have both a selected printer and queued files".to_string());
    }

    let make_persist = |app: &AppHandle, state: &AppState| -> Arc<dyn Fn() + Send + Sync> {
        let p_app = app.clone();
        let p_profiles = state.profiles.clone();
        let p_active = state.active_profile_id.clone();
        let p_mode = state.multi_printer_mode.clone();
        Arc::new(move || {
            persist_store(&p_app, &p_profiles, &p_active, &p_mode);
        })
    };

    let run_group = |group: Vec<(String, String, StartConfig, Arc<Mutex<BatchState>>, mpsc::UnboundedReceiver<ControlCommand>)>,
                     app: AppHandle,
                     on_persist: Arc<dyn Fn() + Send + Sync>| {
        tauri::async_runtime::spawn(async move {
            for (_pid, _printer, cfg, batch, rx) in group {
                let sink_app = app.clone();
                let on_event: crate::engine::EventSink = Arc::new(move |event| {
                    let _ = sink_app.emit("batch://progress", event);
                });
                let engine = BatchEngine::new(PlatformBackend, batch, rx, on_event)
                    .with_persist(on_persist.clone());
                if let Err(e) = engine.run(cfg).await {
                    eprintln!("profile batch engine error: {e}");
                }
            }
        });
    };

    let on_persist = make_persist(&app, &state);
    match mode {
        MultiPrinterMode::Sequential => {
            run_group(targets, app.clone(), on_persist);
        }
        MultiPrinterMode::Parallel => {
            let mut by_printer: HashMap<String, Vec<_>> = HashMap::new();
            for item in targets {
                by_printer.entry(item.1.clone()).or_default().push(item);
            }
            for (_, group) in by_printer {
                run_group(group, app.clone(), on_persist.clone());
            }
        }
    }

    state.persist(&app);
    Ok(state.overview())
}

// PrintBackend is needed in scope for PlatformBackend method calls above.
use crate::printer::PrintBackend as _;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reorder_block_up_moves_selection_preserving_order() {
        // items indices [0,1,2,3,4], select {2,3}, move up -> [0,2,3,1,4]
        let selected: HashSet<usize> = [2, 3].into_iter().collect();
        let order = reorder_indexes(5, &selected, true).unwrap();
        assert_eq!(order, vec![0, 2, 3, 1, 4]);
    }

    #[test]
    fn reorder_block_down_moves_selection_preserving_order() {
        // select {1,2}, move down -> [0,3,1,2,4]
        let selected: HashSet<usize> = [1, 2].into_iter().collect();
        let order = reorder_indexes(5, &selected, false).unwrap();
        assert_eq!(order, vec![0, 3, 1, 2, 4]);
    }

    #[test]
    fn reorder_block_noop_at_boundaries() {
        let top: HashSet<usize> = [0, 1].into_iter().collect();
        assert!(reorder_indexes(4, &top, true).is_none());
        let bottom: HashSet<usize> = [2, 3].into_iter().collect();
        assert!(reorder_indexes(4, &bottom, false).is_none());
        assert!(reorder_indexes(4, &HashSet::new(), true).is_none());
    }

    #[test]
    fn reorder_block_non_contiguous_selection() {
        // Selection moves as one block past the next unselected item after
        // its span: select {0,2}, down -> rest [1,3,4], block after 3.
        let selected: HashSet<usize> = [0, 2].into_iter().collect();
        let order = reorder_indexes(5, &selected, false).unwrap();
        assert_eq!(order, vec![1, 3, 0, 2, 4]);
    }

    #[test]
    fn portable_profile_round_trips_without_queue() {
        let mut settings = AppSettings::default();
        settings.timing.post_job_delay_secs = 7;
        settings.default_style.copies = Some(3);
        let portable = PortableProfile::from_settings(
            "Invoices".to_string(),
            Some("OfficeJet".to_string()),
            &settings,
        );
        let text = serde_json::to_string_pretty(&portable).unwrap();
        assert!(text.contains(PortableProfile::KIND));
        assert!(!text.contains("source_path"), "queue paths must never export");
        let back: PortableProfile = serde_json::from_str(&text).unwrap();
        let profile = back.into_profile("new-id".to_string(), 0);
        assert_eq!(profile.name, "Invoices");
        assert_eq!(profile.printer.as_deref(), Some("OfficeJet"));
        assert_eq!(profile.timing.post_job_delay_secs, 7);
        assert_eq!(profile.default_style.copies, Some(3));
        assert!(profile.jobs.is_empty());
    }

    #[test]
    fn import_names_are_made_unique() {
        let existing = vec!["Invoices".to_string(), "Invoices (2)".to_string()];
        assert_eq!(unique_import_name(&existing, "Invoices"), "Invoices (3)");
        assert_eq!(unique_import_name(&existing, "Other"), "Other");
        assert_eq!(unique_import_name(&existing, "  "), "Imported profile");
    }
}
