use std::path::Path;
use std::sync::{Arc, Mutex};

use tauri::{AppHandle, Emitter, State};
use tokio::sync::mpsc;

use crate::engine::BatchEngine;
use crate::models::{
    AddResult, BatchState, ControlCommand, FileFormat, PrintJob, ProgressEvent, StartConfig,
};
use crate::printer::PlatformBackend;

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
    if FileFormat::from_extension(ext).is_none() {
        return Err(format!(
            "{}: unsupported format (supported: pdf, docx, png, jpg, jpeg)",
            path.display()
        ));
    }
    PrintJob::new(path).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_printers() -> Result<Vec<crate::models::PrinterInfo>, String> {
    PlatformBackend
        .list_printers()
        .await
        .map_err(|e| e.to_string())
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
            "SumatraPDF not found: Windows PDF printing will use the shell print fallback (may open your default PDF app). Install SumatraPDF for silent printing."
                .to_string(),
        );
    }
    warnings
}

#[tauri::command]
pub fn add_files(state: State<'_, AppState>, paths: Vec<String>) -> Result<AddResult, String> {
    validate_queue_mutable(&state)?;
    let mut rejected = Vec::new();
    let mut guard = state.inner.lock().expect("batch state mutex poisoned");
    for raw in &paths {
        match job_from_path(Path::new(raw)) {
            Ok(job) => guard.jobs.push(job),
            Err(reason) => rejected.push(reason),
        }
    }
    let snapshot = guard.snapshot(None, None, None);
    Ok(AddResult { snapshot, rejected })
}

#[tauri::command]
pub fn add_folder(state: State<'_, AppState>, path: String) -> Result<AddResult, String> {
    validate_queue_mutable(&state)?;
    let dir = Path::new(&path);
    if !dir.is_dir() {
        return Err(format!("folder not found: {path}"));
    }
    let mut entries: Vec<_> = Vec::new();
    let read_dir = std::fs::read_dir(dir)
        .map_err(|e| format!("could not read folder {path}: {e}"))?;
    for entry in read_dir.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue; // non-recursive: exactly one level
        }
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
        if FileFormat::from_extension(ext).is_some() {
            entries.push(p);
        }
    }
    entries.sort_by(|a, b| {
        a.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
            .cmp(&b.file_name().unwrap_or_default().to_string_lossy().to_lowercase())
    });

    let mut guard = state.inner.lock().expect("batch state mutex poisoned");
    for p in entries {
        if let Ok(job) = PrintJob::new(&p) {
            guard.jobs.push(job);
        }
    }
    let snapshot = guard.snapshot(None, None, None);
    Ok(AddResult {
        snapshot,
        rejected: Vec::new(),
    })
}

#[tauri::command]
pub fn remove_job(state: State<'_, AppState>, id: String) -> Result<ProgressEvent, String> {
    validate_queue_mutable(&state)?;
    let mut guard = state.inner.lock().expect("batch state mutex poisoned");
    guard.jobs.retain(|j| j.id != id);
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
pub fn start_batch(
    app: AppHandle,
    state: State<'_, AppState>,
    mut config: StartConfig,
) -> Result<ProgressEvent, String> {
    if config.printer.trim().is_empty() {
        return Err("select a printer first".to_string());
    }
    if config.timing.copies == 0 {
        return Err("copies must be at least 1".to_string());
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
        // Apply per-row delay overrides and reset run artefacts for a re-run.
        for (job_id, delay) in config.per_job_delays.clone() {
            if let Some(job) = guard.jobs.iter_mut().find(|j| j.id == job_id) {
                job.per_job_delay_secs = delay;
            }
        }
        for job in guard.jobs.iter_mut() {
            job.status = crate::models::JobStatus::Queued;
            job.error = None;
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

// PrintBackend is needed in scope for PlatformBackend method calls above.
use crate::printer::PrintBackend as _;
