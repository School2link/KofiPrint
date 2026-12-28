use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tauri::{AppHandle, Emitter, State};
use tokio::sync::mpsc;

use crate::engine::BatchEngine;
use crate::models::{
    AddResult, AppSettings, BatchPhase, BatchState, ControlCommand, FileFormat, JobStatus,
    PrintJob, PrintStyle, ProgressEvent, StartConfig,
};
use crate::printer::PlatformBackend;
use crate::settings;

pub struct AppState {
    pub inner: Arc<Mutex<BatchState>>,
    control_tx: Arc<Mutex<Option<mpsc::UnboundedSender<ControlCommand>>>>,
}

impl AppState {
    pub fn new() -> Self {
        AppState {
            inner: Arc::new(Mutex::new(BatchState::default())),
            control_tx: Arc::new(Mutex::new(None)),
        }
    }

    pub fn snapshot(&self) -> ProgressEvent {
        let guard = self.inner.lock().expect("batch state mutex poisoned");
        guard.snapshot(None, None, None)
    }

    fn is_running(&self) -> bool {
        self.inner
            .lock()
            .expect("batch state mutex poisoned")
            .is_running()
    }

    fn is_paused(&self) -> bool {
        self.inner
            .lock()
            .expect("batch state mutex poisoned")
            .is_paused
    }

    fn send_control(&self, cmd: ControlCommand) -> Result<(), String> {
        let guard = self.control_tx.lock().expect("control sender mutex poisoned");
        let Some(tx) = guard.as_ref() else {
            return Err("no batch is running".to_string());
        };
        tx.send(cmd).map_err(|_| "no batch is running".to_string())
    }
}

fn validate_queue_mutable(state: &AppState) -> Result<(), String> {
    if state.is_running() {
        return Err("cannot modify the queue while a batch is running".to_string());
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

fn add_jobs(state: &AppState, jobs: Vec<PrintJob>, rejected: Vec<String>) -> AddResult {
    let mut guard = state.inner.lock().expect("batch state mutex poisoned");
    guard.jobs.extend(jobs);
    let snapshot = guard.snapshot(None, None, None);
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
pub fn add_files(state: State<'_, AppState>, paths: Vec<String>) -> Result<AddResult, String> {
    validate_queue_mutable(&state)?;
    let mut rejected = Vec::new();
    let jobs = jobs_from_inputs(&paths, false, &mut rejected);
    Ok(add_jobs(&state, jobs, rejected))
}

#[tauri::command]
pub fn add_folder(
    state: State<'_, AppState>,
    path: String,
    recursive: bool,
) -> Result<AddResult, String> {
    validate_queue_mutable(&state)?;
    let dir = Path::new(&path);
    if !dir.is_dir() {
        return Err(format!("folder not found: {path}"));
    }
    let mut rejected = Vec::new();
    let jobs = jobs_from_inputs(&[path], recursive, &mut rejected);
    Ok(add_jobs(&state, jobs, rejected))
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
    state: State<'_, AppState>,
    paths: Vec<String>,
    recursive: bool,
) -> Result<AddResult, String> {
    validate_queue_mutable(&state)?;
    let mut rejected = Vec::new();
    let jobs = jobs_from_inputs(&paths, recursive, &mut rejected);
    Ok(add_jobs(&state, jobs, rejected))
}

#[tauri::command]
pub fn import_list_file(
    state: State<'_, AppState>,
    path: String,
    recursive: bool,
) -> Result<AddResult, String> {
    validate_queue_mutable(&state)?;
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("could not read list file {path}: {e}"))?;
    let lines: Vec<String> = text.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    let mut rejected = Vec::new();
    let jobs = jobs_from_inputs(&lines, recursive, &mut rejected);
    Ok(add_jobs(&state, jobs, rejected))
}

#[tauri::command]
pub fn export_list_file(state: State<'_, AppState>, path: String) -> Result<usize, String> {
    let guard = state.inner.lock().expect("batch state mutex poisoned");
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
    let guard = state.inner.lock().expect("batch state mutex poisoned");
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
        let guard = state.inner.lock().expect("batch state mutex poisoned");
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
pub fn remove_job(state: State<'_, AppState>, id: String) -> Result<ProgressEvent, String> {
    validate_queue_mutable(&state)?;
    let mut guard = state.inner.lock().expect("batch state mutex poisoned");
    guard.jobs.retain(|j| j.id != id);
    Ok(guard.snapshot(None, None, None))
}

#[tauri::command]
pub fn remove_jobs(state: State<'_, AppState>, ids: Vec<String>) -> Result<ProgressEvent, String> {
    validate_queue_mutable(&state)?;
    let id_set: HashSet<String> = ids.into_iter().collect();
    let mut guard = state.inner.lock().expect("batch state mutex poisoned");
    guard.jobs.retain(|j| !id_set.contains(&j.id));
    Ok(guard.snapshot(None, None, None))
}

#[tauri::command]
pub fn move_job(
    state: State<'_, AppState>,
    id: String,
    direction: String,
) -> Result<ProgressEvent, String> {
    validate_queue_mutable(&state)?;
    let mut guard = state.inner.lock().expect("batch state mutex poisoned");
    let Some(pos) = guard.jobs.iter().position(|j| j.id == id) else {
        return Err("job not found".to_string());
    };
    let target = match direction.as_str() {
        "up" => pos.checked_sub(1),
        "down" => Some(pos + 1).filter(|t| *t < guard.jobs.len()),
        other => return Err(format!("unknown direction: {other}")),
    };
    if let Some(target) = target {
        guard.jobs.swap(pos, target);
    }
    Ok(guard.snapshot(None, None, None))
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
    state: State<'_, AppState>,
    ids: Vec<String>,
    direction: String,
) -> Result<ProgressEvent, String> {
    validate_queue_mutable(&state)?;
    let up = match direction.as_str() {
        "up" => true,
        "down" => false,
        other => return Err(format!("unknown direction: {other}")),
    };
    let mut guard = state.inner.lock().expect("batch state mutex poisoned");
    let id_set: HashSet<&str> = ids.iter().map(|s| s.as_str()).collect();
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
    Ok(guard.snapshot(None, None, None))
}

#[tauri::command]
pub fn clear_jobs(state: State<'_, AppState>) -> Result<ProgressEvent, String> {
    validate_queue_mutable(&state)?;
    let mut guard = state.inner.lock().expect("batch state mutex poisoned");
    guard.jobs.clear();
    Ok(guard.snapshot(None, None, None))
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

    let (control_tx, control_rx) = mpsc::unbounded_channel::<ControlCommand>();

    {
        let mut guard = state.inner.lock().expect("batch state mutex poisoned");
        if guard.is_running() {
            return Err("a batch is already running".to_string());
        }
        if guard.jobs.is_empty() {
            return Err("add at least one file to the queue".to_string());
        }
        for (job_id, delay) in config.per_job_delays.clone() {
            if let Some(job) = guard.jobs.iter_mut().find(|j| j.id == job_id) {
                job.per_job_delay_secs = delay;
            }
        }
        for (job_id, style) in config.per_job_styles.clone() {
            if let Some(job) = guard.jobs.iter_mut().find(|j| j.id == job_id) {
                job.print_style = style;
            }
        }
        for job in guard.jobs.iter_mut() {
            job.status = crate::models::JobStatus::Queued;
            job.error = None;
            job.warning = None;
            job.spool_job_id = None;
        }
        guard.phase = crate::models::BatchPhase::Running;
        guard.is_paused = false;
    }

    *state.control_tx.lock().expect("control sender mutex poisoned") = Some(control_tx);

    let sink_app = app.clone();
    let on_event: crate::engine::EventSink = Arc::new(move |event| {
        let _ = sink_app.emit("batch://progress", event);
    });

    let engine = BatchEngine::new(PlatformBackend, state.inner.clone(), control_rx, on_event);
    tauri::async_runtime::spawn(async move {
        if let Err(e) = engine.run(config).await {
            eprintln!("batch engine stopped with error: {e}");
        }
    });

    Ok(state.snapshot())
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
    if state.is_running() && !state.is_paused() {
        return Err("pause printing before changing print styles".to_string());
    }
    let snapshot = {
        let mut guard = state.inner.lock().expect("batch state mutex poisoned");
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
    let _ = app.emit("batch://progress", snapshot.clone());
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
    let snapshot = {
        let mut guard = state.inner.lock().expect("batch state mutex poisoned");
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
    let _ = app.emit("batch://progress", snapshot.clone());
    Ok(snapshot)
}

#[tauri::command]
pub fn sort_jobs(
    state: State<'_, AppState>,
    by: String,
    ascending: bool,
) -> Result<ProgressEvent, String> {
    validate_queue_mutable(&state)?;
    let mut guard = state.inner.lock().expect("batch state mutex poisoned");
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
    guard.jobs.sort_by(|a, b| {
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
            "pages" => a
                .metadata
                .page_count
                .unwrap_or(0)
                .cmp(&b.metadata.page_count.unwrap_or(0))
                .then_with(|| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase())),
            "size" => a
                .metadata
                .file_size_bytes
                .cmp(&b.metadata.file_size_bytes)
                .then_with(|| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase())),
            "status" => status_rank(a.status)
                .cmp(&status_rank(b.status))
                .then_with(|| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase())),
            _ => std::cmp::Ordering::Equal,
        };
        if ascending {
            ord
        } else {
            ord.reverse()
        }
    });
    Ok(guard.snapshot(None, None, None))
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
}
