use std::path::Path;
use std::time::{Duration, Instant};

use crate::error::{AppError, AppResult};
use crate::models::{PrinterCapabilities, PrinterInfo, ResolvedPrintStyle};

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "windows")]
pub use windows::WindowsBackend as PlatformBackend;
#[cfg(target_os = "windows")]
pub use windows::find_sumatra_pdf;
#[cfg(target_os = "linux")]
pub use linux::LinuxBackend as PlatformBackend;

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub struct PlatformBackend;

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
impl PrintBackend for PlatformBackend {
    async fn list_printers(&self) -> AppResult<Vec<PrinterInfo>> {
        Err(AppError::msg("printing is only supported on Windows and Linux"))
    }
    async fn submit_pdf(
        &self,
        _printer: &str,
        _style: &ResolvedPrintStyle,
        _pdf_path: &Path,
    ) -> AppResult<SubmittedJob> {
        Err(AppError::msg("printing is only supported on Windows and Linux"))
    }
    async fn is_job_active(&self, _printer: &str, _job: &SubmittedJob) -> AppResult<bool> {
        Err(AppError::msg("printing is only supported on Windows and Linux"))
    }
}

/// A job handed to the OS spooler. `id` is the spooler-native identifier when
/// the dispatch tool provides one (CUPS request id, Windows job id discovered
/// by snapshot-diff); `None` means tracking falls back to document name.
#[derive(Debug, Clone)]
pub struct SubmittedJob {
    pub id: Option<String>,
    pub document_name: String,
    /// Non‑fatal dispatch caveat (e.g. style ignored by the fallback path).
    pub warning: Option<String>,
}

pub trait PrintBackend: Send + Sync {
    async fn list_printers(&self) -> AppResult<Vec<PrinterInfo>>;
    async fn submit_pdf(
        &self,
        printer: &str,
        style: &ResolvedPrintStyle,
        pdf_path: &Path,
    ) -> AppResult<SubmittedJob>;
    async fn is_job_active(&self, printer: &str, job: &SubmittedJob) -> AppResult<bool>;

    /// Best‑effort capability discovery. Default: unknown (empty lists),
    /// which the UI treats as "allow everything".
    async fn capabilities(&self, _printer: &str) -> AppResult<PrinterCapabilities> {
        Ok(PrinterCapabilities::default())
    }

    /// Poll until the job leaves the active spooling/printing states.
    ///
    /// When the spooler never reports the job (`id == None` and no name match),
    /// allow a grace window before concluding it already finished — fast
    /// virtual printers (Print to PDF) can complete before the first poll.
    async fn wait_for_job_completion(
        &self,
        printer: &str,
        job: &SubmittedJob,
        poll_interval_ms: u64,
        timeout_secs: u64,
    ) -> AppResult<()> {
        const GRACE: Duration = Duration::from_secs(15);
        let start = Instant::now();
        loop {
            let active = self.is_job_active(printer, job).await?;
            // Untracked jobs not seen yet keep waiting through the grace window.
            if !active && (job.id.is_some() || start.elapsed() >= GRACE) {
                return Ok(());
            }
            if start.elapsed() >= Duration::from_secs(timeout_secs) {
                return Err(AppError::SpoolTimeout(timeout_secs));
            }
            tokio::time::sleep(Duration::from_millis(poll_interval_ms.max(50))).await;
        }
    }
}

/// Prevent console windows (e.g. PowerShell, SumatraPDF, LibreOffice) from
/// flashing open on Windows when spawned from the GUI process.
#[cfg(target_os = "windows")]
pub fn hide_console_window(cmd: &mut tokio::process::Command) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(target_os = "windows"))]
pub fn hide_console_window(_cmd: &mut tokio::process::Command) {}

/// Run a command, capturing output; non-zero exit becomes a context-rich error.
pub async fn run_capture(
    program: &str,
    args: &[std::ffi::OsString],
    envs: &[(&str, &str)],
) -> AppResult<std::process::Output> {
    let mut cmd = tokio::process::Command::new(program);
    hide_console_window(&mut cmd);
    cmd.kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().await.map_err(|e| {
        AppError::msg(format!("failed to run '{program}': {e} (is it installed and on PATH?)"))
    })
}

pub fn command_failed(program: &str, output: &std::process::Output) -> AppError {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("no error output");
    AppError::msg(format!(
        "'{program}' failed (exit {}): {}",
        output.status, detail
    ))
}
