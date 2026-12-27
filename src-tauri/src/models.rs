use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::AppError;

/// Paper size used when embedding images onto a PDF page.
/// Derived in the UI from `navigator.language` (en-US -> Letter, else A4).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageSize {
    #[default]
    A4,
    Letter,
}

impl PageSize {
    /// (width_mm, height_mm) in portrait orientation.
    pub fn dimensions_mm(&self) -> (f32, f32) {
        match self {
            PageSize::A4 => (210.0, 297.0),
            PageSize::Letter => (215.9, 279.4),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileFormat {
    Pdf,
    Docx,
    Png,
    Jpeg,
}

impl FileFormat {
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "pdf" => Some(FileFormat::Pdf),
            "docx" => Some(FileFormat::Docx),
            "png" => Some(FileFormat::Png),
            "jpg" | "jpeg" => Some(FileFormat::Jpeg),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Converting,
    Spooling,
    WaitingCooldown,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrintJob {
    pub id: String,
    pub source_path: String,
    pub file_name: String,
    pub format: FileFormat,
    pub status: JobStatus,
    /// `None` = inherit the global delay; `Some(0)` = explicitly no wait.
    pub per_job_delay_secs: Option<u32>,
    pub spool_job_id: Option<String>,
    pub error: Option<String>,
}

static JOB_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn next_job_id() -> String {
    let seq = JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("job-{seq}-{nanos}")
}

impl PrintJob {
    pub fn new(path: &Path) -> Result<Self, AppError> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_string();
        let format = FileFormat::from_extension(&ext)
            .ok_or_else(|| AppError::UnsupportedFormat(path.display().to_string()))?;
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        Ok(PrintJob {
            id: next_job_id(),
            source_path: path.display().to_string(),
            file_name,
            format,
            status: JobStatus::Queued,
            per_job_delay_secs: None,
            spool_job_id: None,
            error: None,
        })
    }

    pub fn path(&self) -> PathBuf {
        PathBuf::from(&self.source_path)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimingConfig {
    pub post_job_delay_secs: u32,
    pub poll_interval_ms: u64,
    pub job_timeout_secs: u64,
    pub continue_on_error: bool,
    pub copies: u32,
}

impl Default for TimingConfig {
    fn default() -> Self {
        TimingConfig {
            post_job_delay_secs: 5,
            poll_interval_ms: 1000,
            job_timeout_secs: 600,
            continue_on_error: true,
            copies: 1,
        }
    }
}

/// One batch run's immutable settings, sent by the UI at Start.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartConfig {
    pub printer: String,
    pub timing: TimingConfig,
    pub page_size: PageSize,
    /// (job_id, delay) pairs from the per-row inputs; `None` delay = inherit.
    #[serde(default)]
    pub per_job_delays: Vec<(String, Option<u32>)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchPhase {
    Idle,
    Running,
    Done,
    Cancelled,
}

/// Full state snapshot. Emitted on every status change and cooldown tick.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgressEvent {
    pub jobs: Vec<PrintJob>,
    pub phase: BatchPhase,
    pub is_paused: bool,
    pub current_job_id: Option<String>,
    pub completed: usize,
    pub total: usize,
    pub remaining_cooldown_secs: Option<u32>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchState {
    pub jobs: Vec<PrintJob>,
    pub phase: BatchPhase,
    pub is_paused: bool,
}

impl Default for BatchState {
    fn default() -> Self {
        BatchState {
            jobs: Vec::new(),
            phase: BatchPhase::Idle,
            is_paused: false,
        }
    }
}

impl BatchState {
    pub fn snapshot(&self, current_job_id: Option<String>, remaining: Option<u32>, message: Option<String>) -> ProgressEvent {
        ProgressEvent {
            jobs: self.jobs.clone(),
            phase: self.phase,
            is_paused: self.is_paused,
            current_job_id,
            completed: self.jobs.iter().filter(|j| j.status == JobStatus::Completed).count(),
            total: self.jobs.len(),
            remaining_cooldown_secs: remaining,
            message,
        }
    }

    pub fn is_running(&self) -> bool {
        self.phase == BatchPhase::Running
    }
}

/// Control commands sent from UI commands to the engine task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlCommand {
    Pause,
    Resume,
    SkipCooldown,
    CancelBatch,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrinterInfo {
    pub name: String,
    pub is_default: bool,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddResult {
    pub snapshot: ProgressEvent,
    pub rejected: Vec<String>,
}
