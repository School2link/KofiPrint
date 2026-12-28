use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc;

use crate::converter;
use crate::error::AppResult;
use crate::models::{
    merge_print_style, resolve_print_style, BatchPhase, BatchState, ControlCommand, JobStatus,
    PostAction, PrintJob, ProgressEvent, StartConfig,
};
use crate::printer::PrintBackend;

/// Receives a full progress snapshot on every state change / cooldown tick.
pub type EventSink = Arc<dyn Fn(ProgressEvent) + Send + Sync>;

enum StepOutcome<T> {
    Done(T),
    Cancelled,
}

/// Sequential single-lane batch engine.
///
/// One job is converted, spooled, printed and cooled down at a time, so the
/// physical print order always matches the queue order. All long-running
/// steps are driven through `select!` against the control channel so Pause /
/// Resume / SkipCooldown / CancelBatch take effect promptly.
pub struct BatchEngine<B: PrintBackend> {
    /// Arc-owned so step futures can be `'static` owned async blocks that do
    /// not borrow `self` while `drive_with_control` holds `&mut self`.
    backend: Arc<B>,
    state: Arc<Mutex<BatchState>>,
    control_rx: mpsc::UnboundedReceiver<ControlCommand>,
    control_open: bool,
    on_event: EventSink,
    on_persist: Option<Arc<dyn Fn() + Send + Sync>>,
    paused: bool,
    cancel_requested: bool,
    reset_requested: bool,
    skip_requested: bool,
}

impl<B: PrintBackend> BatchEngine<B> {
    pub fn new(
        backend: B,
        state: Arc<Mutex<BatchState>>,
        control_rx: mpsc::UnboundedReceiver<ControlCommand>,
        on_event: EventSink,
    ) -> Self {
        BatchEngine {
            backend: Arc::new(backend),
            state,
            control_rx,
            control_open: true,
            on_event,
            on_persist: None,
            paused: false,
            cancel_requested: false,
            reset_requested: false,
            skip_requested: false,
        }
    }

    pub fn with_persist(mut self, persist: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.on_persist = Some(persist);
        self
    }

    fn persist(&self) {
        if let Some(cb) = &self.on_persist {
            cb();
        }
    }

    fn with_state<R>(&self, f: impl FnOnce(&mut BatchState) -> R) -> R {
        let mut guard = self.state.lock().expect("batch state mutex poisoned");
        f(&mut guard)
    }

    fn emit(&self, current_job_id: Option<String>, remaining: Option<u32>, message: Option<String>) {
        let snapshot = self.with_state(|s| s.snapshot(current_job_id, remaining, message));
        (self.on_event)(snapshot);
    }

    fn sync_paused(&self) {
        self.with_state(|s| s.is_paused = self.paused);
    }

    fn set_status(&self, job_id: &str, status: JobStatus) {
        self.with_state(|s| {
            if let Some(job) = s.jobs.iter_mut().find(|j| j.id == job_id) {
                job.status = status;
            }
        });
    }

    fn set_failed(&self, job_id: &str, error: String) {
        self.with_state(|s| {
            if let Some(job) = s.jobs.iter_mut().find(|j| j.id == job_id) {
                job.status = JobStatus::Failed;
                job.error = Some(error);
            }
        });
    }

    fn set_cancelled(&self, job_id: &str, note: &str) {
        self.with_state(|s| {
            if let Some(job) = s.jobs.iter_mut().find(|j| j.id == job_id) {
                job.status = JobStatus::Cancelled;
                job.error = Some(note.to_string());
            }
        });
    }

    fn set_warning(&self, job_id: &str, warning: String) {
        self.with_state(|s| {
            if let Some(job) = s.jobs.iter_mut().find(|j| j.id == job_id) {
                job.warning = Some(warning);
            }
        });
    }

    fn set_spool_id(&self, job_id: &str, spool_id: Option<String>) {
        self.with_state(|s| {
            if let Some(job) = s.jobs.iter_mut().find(|j| j.id == job_id) {
                job.spool_job_id = spool_id;
            }
        });
    }

    fn get_job(&self, job_id: &str) -> Option<PrintJob> {
        self.with_state(|s| s.jobs.iter().find(|j| j.id == job_id).cloned())
    }

    /// Record a control command without interrupting the running step.
    /// Pause/cancel are honoured at the next safe boundary; Skip is remembered
    /// for the upcoming cooldown.
    fn apply_control(&mut self, cmd: ControlCommand) {
        match cmd {
            ControlCommand::Pause => {
                self.paused = true;
                self.sync_paused();
            }
            ControlCommand::Resume => {
                self.paused = false;
                self.sync_paused();
            }
            ControlCommand::SkipCooldown => {
                self.skip_requested = true;
            }
            ControlCommand::CancelBatch => {
                self.cancel_requested = true;
            }
            ControlCommand::ResetBatch => {
                self.reset_requested = true;
                self.cancel_requested = true;
            }
        }
    }

    /// Drive a step future to completion while listening for control commands.
    /// CancelBatch abandons the step (dropping the future, which also kills
    /// any child process thanks to `kill_on_drop`).
    async fn drive_with_control<Fut, T>(&mut self, fut: Fut) -> StepOutcome<T>
    where
        Fut: Future<Output = T>,
    {
        tokio::pin!(fut);
        loop {
            tokio::select! {
                biased;
                result = &mut fut => return StepOutcome::Done(result),
                ctrl = self.control_rx.recv(), if self.control_open => {
                    match ctrl {
                        Some(ControlCommand::CancelBatch) => {
                            self.cancel_requested = true;
                            return StepOutcome::Cancelled;
                        }
                        Some(ControlCommand::ResetBatch) => {
                            self.reset_requested = true;
                            self.cancel_requested = true;
                            return StepOutcome::Cancelled;
                        }
                        Some(cmd) => self.apply_control(cmd),
                        None => self.control_open = false,
                    }
                }
            }
        }
    }

    /// Block (in engine terms) while paused, until Resume or Cancel arrives.
    /// Returns true if cancellation was requested.
    async fn wait_while_paused(&mut self, current: Option<String>) -> bool {
        while self.paused && !self.cancel_requested {
            self.emit(current.clone(), None, Some("Paused".to_string()));
            match self.control_rx.recv().await {
                Some(ControlCommand::Resume) => {
                    self.paused = false;
                    self.sync_paused();
                }
                Some(ControlCommand::Pause) => {}
                Some(ControlCommand::SkipCooldown) => {
                    self.skip_requested = true;
                }
                Some(ControlCommand::CancelBatch) => {
                    self.cancel_requested = true;
                }
                Some(ControlCommand::ResetBatch) => {
                    self.reset_requested = true;
                    self.cancel_requested = true;
                }
                None => {
                    self.control_open = false;
                    self.paused = false;
                    self.sync_paused();
                }
            }
        }
        self.cancel_requested
    }

    /// Countdown the post-job delay, ticking once per second.
    /// Returns true if the batch was cancelled during the cooldown.
    async fn run_cooldown(&mut self, job_id: &str, delay_secs: u32) -> bool {
        let mut remaining = delay_secs;
        while remaining > 0 {
            self.emit(
                Some(job_id.to_string()),
                Some(remaining),
                Some(format!("{remaining}s remaining...")),
            );
            tokio::select! {
                biased;
                _ = tokio::time::sleep(Duration::from_secs(1)) => {
                    remaining -= 1;
                }
                ctrl = self.control_rx.recv(), if self.control_open => {
                    match ctrl {
                        Some(ControlCommand::SkipCooldown) => return false,
                        Some(ControlCommand::CancelBatch) => {
                            self.cancel_requested = true;
                            return true;
                        }
                        Some(ControlCommand::ResetBatch) => {
                            self.reset_requested = true;
                            self.cancel_requested = true;
                            return true;
                        }
                        Some(ControlCommand::Pause) => {
                            self.paused = true;
                            self.sync_paused();
                            self.emit(Some(job_id.to_string()), Some(remaining), Some("Paused".to_string()));
                            // Freeze the countdown until Resume / Skip / Cancel.
                            loop {
                                match self.control_rx.recv().await {
                                    Some(ControlCommand::Resume) => {
                                        self.paused = false;
                                        self.sync_paused();
                                        break;
                                    }
                                    Some(ControlCommand::SkipCooldown) => return false,
                                    Some(ControlCommand::CancelBatch) => {
                                        self.cancel_requested = true;
                                        return true;
                                    }
                                    Some(ControlCommand::ResetBatch) => {
                                        self.reset_requested = true;
                                        self.cancel_requested = true;
                                        return true;
                                    }
                                    Some(ControlCommand::Pause) => {}
                                    None => {
                                        self.control_open = false;
                                        self.paused = false;
                                        self.sync_paused();
                                        break;
                                    }
                                }
                            }
                        }
                        Some(ControlCommand::Resume) => {}
                        None => self.control_open = false,
                    }
                }
            }
        }
        self.cancel_requested
    }

    /// Post‑print file action (copy/move/delete the *source* file) for a job
    /// that reached a terminal Completed/Failed state. Never touches jobs
    /// that were cancelled. Failures surface as a row warning, not an error.
    async fn apply_post_processing(&self, job: &PrintJob, success: bool, config: &StartConfig) {
        let post = &config.post_processing;
        let action = if success { post.success } else { post.failure };
        if action == PostAction::None {
            return;
        }
        let source = job.path();
        if !source.exists() {
            self.set_warning(&job.id, "post‑processing skipped: source file no longer exists".to_string());
            return;
        }
        let result: Result<Option<std::path::PathBuf>, String> = async {
            match action {
                PostAction::Delete => {
                    tokio::fs::remove_file(&source)
                        .await
                        .map_err(|e| e.to_string())?;
                    Ok(None)
                }
                PostAction::Copy | PostAction::Move => {
                    let Some(target_dir) = post.target_dir.as_ref().filter(|d| !d.is_empty()) else {
                        return Err("no target folder configured".to_string());
                    };
                    let target_dir = std::path::PathBuf::from(target_dir);
                    tokio::fs::create_dir_all(&target_dir)
                        .await
                        .map_err(|e| e.to_string())?;
                    let stem = source
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "file".to_string());
                    let ext = source
                        .extension()
                        .map(|e| format!(".{}", e.to_string_lossy()))
                        .unwrap_or_default();
                    let base_name = if post.suffix_printed {
                        format!("{stem}_printed{ext}")
                    } else {
                        format!("{stem}{ext}")
                    };
                    let mut dest = target_dir.join(&base_name);
                    if dest.exists() {
                        let mut n = 1;
                        loop {
                            let candidate =
                                target_dir.join(format!("{stem} ({n}){ext}"));
                            if post.suffix_printed {
                                let candidate =
                                    target_dir.join(format!("{stem}_printed ({n}){ext}"));
                                if !candidate.exists() {
                                    dest = candidate;
                                    break;
                                }
                            } else if !candidate.exists() {
                                dest = candidate;
                                break;
                            }
                            n += 1;
                        }
                    }
                    if action == PostAction::Copy {
                        tokio::fs::copy(&source, &dest)
                            .await
                            .map(|_| ())
                            .map_err(|e| e.to_string())?;
                    } else {
                        // rename() fails across volumes on Windows; fall back
                        // to copy+delete.
                        if tokio::fs::rename(&source, &dest).await.is_err() {
                            tokio::fs::copy(&source, &dest)
                                .await
                                .map_err(|e| e.to_string())?;
                            tokio::fs::remove_file(&source)
                                .await
                                .map_err(|e| e.to_string())?;
                        }
                    }
                    Ok(Some(dest))
                }
                PostAction::None => Ok(None),
            }
        }
        .await;

        match result {
            Ok(Some(dest)) if action == PostAction::Move => {
                let dest_display = dest.display().to_string();
                let dest_name = dest
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.with_state(|s| {
                    if let Some(j) = s.jobs.iter_mut().find(|j| j.id == job.id) {
                        j.source_path = dest_display;
                        j.file_name = dest_name;
                    }
                });
            }
            Ok(_) => {}
            Err(e) => {
                self.set_warning(&job.id, format!("post‑processing failed: {e}"));
            }
        }
    }

    fn mark_remaining_cancelled(&self) {
        self.with_state(|s| {
            for job in s.jobs.iter_mut() {
                if job.status == JobStatus::Queued {
                    job.status = JobStatus::Cancelled;
                    job.error = Some("batch cancelled".to_string());
                }
            }
        });
    }

    pub async fn run(mut self, config: StartConfig) -> AppResult<()> {
        let temp_dir = tempfile::tempdir().map_err(crate::error::AppError::Io)?;
        let temp_path = temp_dir.path().to_path_buf();
        let timing = config.timing.clone();

        self.with_state(|s| {
            s.phase = BatchPhase::Running;
            s.is_paused = false;
        });
        self.paused = false;
        self.cancel_requested = false;
        self.reset_requested = false;
        self.skip_requested = false;
        self.emit(None, None, Some("Batch started".to_string()));

        let mut cancelled = false;
        let mut index = 0usize;

        'outer: loop {
            if self.paused && self.wait_while_paused(None).await {
                cancelled = true;
                break;
            }
            if self.cancel_requested {
                cancelled = true;
                break;
            }

            let Some(job) = self.with_state(|s| {
                s.jobs.iter().find(|j| j.status == JobStatus::Queued).cloned()
            }) else {
                break;
            };
            let job_id = &job.id;
            index += 1;

            let effective_style = merge_print_style(&job.print_style, &config.default_style);
            let resolved_style = resolve_print_style(&job.print_style, &config.default_style);

            // --- Converting -------------------------------------------------
            self.set_status(job_id, JobStatus::Converting);
            self.emit(Some(job_id.clone()), None, None);
            let source_path = job.path();
            let convert_fut = converter::convert_to_pdf(
                &source_path,
                &temp_path,
                index,
                config.page_size,
                &effective_style,
            );
            let pdf_path = match self.drive_with_control(convert_fut).await {
                StepOutcome::Cancelled => {
                    self.set_cancelled(job_id, "cancelled during conversion");
                    cancelled = true;
                    break 'outer;
                }
                StepOutcome::Done(Err(e)) => {
                    self.set_failed(job_id, e.to_string());
                    self.emit(Some(job_id.clone()), None, Some(format!("Failed: {e}")));
                    self.apply_post_processing(&job, false, &config).await;
                    self.persist();
                    if !timing.continue_on_error {
                        cancelled = true;
                        break 'outer;
                    }
                    continue 'outer;
                }
                StepOutcome::Done(Ok(path)) => path,
            };

            // --- Spooling (dispatch + wait for spooler completion) ----------
            self.set_status(job_id, JobStatus::Spooling);
            self.emit(Some(job_id.clone()), None, None);
            let backend = self.backend.clone();
            let printer_name = config.printer.clone();
            let resolved_for_submit = resolved_style.clone();
            let pdf_for_submit = pdf_path.clone();
            let submit_fut = async move {
                backend
                    .submit_pdf(&printer_name, &resolved_for_submit, &pdf_for_submit)
                    .await
            };
            let submitted = match self.drive_with_control(submit_fut).await {
                StepOutcome::Cancelled => {
                    self.set_cancelled(job_id, "cancelled while dispatching to printer");
                    cancelled = true;
                    break 'outer;
                }
                StepOutcome::Done(Err(e)) => {
                    self.set_failed(job_id, e.to_string());
                    self.emit(Some(job_id.clone()), None, Some(format!("Failed: {e}")));
                    self.apply_post_processing(&job, false, &config).await;
                    self.persist();
                    if !timing.continue_on_error {
                        cancelled = true;
                        break 'outer;
                    }
                    continue 'outer;
                }
                StepOutcome::Done(Ok(submitted)) => submitted,
            };
            if let Some(warning) = &submitted.warning {
                self.set_warning(job_id, warning.clone());
            }
            self.set_spool_id(job_id, submitted.id.clone());
            self.emit(Some(job_id.clone()), None, None);

            let backend = self.backend.clone();
            let printer_name = config.printer.clone();
            let poll_ms = timing.poll_interval_ms;
            let timeout_s = timing.job_timeout_secs;
            let submitted_for_wait = submitted.clone();
            let wait_fut = async move {
                backend
                    .wait_for_job_completion(&printer_name, &submitted_for_wait, poll_ms, timeout_s)
                    .await
            };
            match self.drive_with_control(wait_fut).await {
                StepOutcome::Cancelled => {
                    self.set_cancelled(
                        job_id,
                        "cancelled while printing (job may already be printing)",
                    );
                    cancelled = true;
                    break 'outer;
                }
                StepOutcome::Done(Err(e)) => {
                    self.set_failed(job_id, e.to_string());
                    self.emit(Some(job_id.clone()), None, Some(format!("Failed: {e}")));
                    self.apply_post_processing(&job, false, &config).await;
                    self.persist();
                    if !timing.continue_on_error {
                        cancelled = true;
                        break 'outer;
                    }
                    continue 'outer;
                }
                StepOutcome::Done(Ok(())) => {}
            }

            // --- Cooldown ---------------------------------------------------
            let is_last = !self.with_state(|s| {
                s.jobs.iter().any(|j| j.id != *job_id && j.status == JobStatus::Queued)
            });
            let interval_delay = timing.interval_delay_secs(
                job.metadata.page_count.unwrap_or(0),
                resolved_style.copies.max(1),
            );
            let delay = job
                .per_job_delay_secs
                .unwrap_or(timing.post_job_delay_secs)
                .saturating_add(interval_delay);
            let skipped = self.skip_requested;
            self.skip_requested = false;
            if delay > 0 && !is_last && !skipped {
                self.set_status(job_id, JobStatus::WaitingCooldown);
                if self.run_cooldown(job_id, delay).await {
                    // Job physically printed; only its cooldown was cancelled.
                    self.set_status(job_id, JobStatus::Completed);
                    self.persist();
                    cancelled = true;
                    break 'outer;
                }
            }

            self.set_status(job_id, JobStatus::Completed);
            self.apply_post_processing(&job, true, &config).await;
            self.persist();
            let (completed, total) =
                self.with_state(|s| (s.jobs.iter().filter(|j| j.status == JobStatus::Completed).count(), s.jobs.len()));
            self.emit(
                Some(job_id.clone()),
                None,
                Some(format!("{completed}/{total} done")),
            );
        }

        if cancelled && !self.reset_requested {
            self.mark_remaining_cancelled();
        }

        // Optional printed report page (successful batches only; a report
        // failure is logged, never changes job outcomes).
        if config.report_page && !cancelled {
            let jobs_snapshot = self.with_state(|s| s.jobs.clone());
            if !jobs_snapshot.is_empty() {
                let mut lines = vec![
                    "KofiPrint — print report".to_string(),
                    format!("Printer: {}", config.printer),
                    String::new(),
                ];
                for job in &jobs_snapshot {
                    let pages = job
                        .metadata
                        .page_count
                        .map(|n| format!("{n} pp"))
                        .unwrap_or_else(|| "- pp".to_string());
                    let status = format!("{:?}", job.status);
                    lines.push(format!(
                        "{} [{}] {} — {}",
                        job.file_name, job.format.as_str(), pages, status
                    ));
                    if let Some(error) = &job.error {
                        lines.push(format!("   error: {error}"));
                    }
                }
                let report_path = temp_path.join("print-report.pdf");
                match converter::make_text_pdf(&report_path, &lines, config.page_size) {
                    Ok(report_pdf) => {
                        let backend = self.backend.clone();
                        let printer_name = config.printer.clone();
                        let resolved = resolve_print_style(
                            &config.default_style,
                            &crate::models::PrintStyle::default(),
                        );
                        let mut resolved = resolved;
                        resolved.copies = 1;
                        let submit_fut = async move {
                            backend
                                .submit_pdf(&printer_name, &resolved, &report_pdf)
                                .await
                        };
                        if let StepOutcome::Done(Ok(submitted)) =
                            self.drive_with_control(submit_fut).await
                        {
                            let backend = self.backend.clone();
                            let printer_name = config.printer.clone();
                            let poll_ms = timing.poll_interval_ms;
                            let timeout_s = timing.job_timeout_secs;
                            let wait_fut = async move {
                                backend
                                    .wait_for_job_completion(
                                        &printer_name,
                                        &submitted,
                                        poll_ms,
                                        timeout_s,
                                    )
                                    .await
                            };
                            if let StepOutcome::Done(Err(e)) =
                                self.drive_with_control(wait_fut).await
                            {
                                eprintln!("report page printing failed: {e}");
                            }
                        }
                    }
                    Err(e) => eprintln!("could not generate report page: {e}"),
                }
            }
        }

        self.paused = false;
        if self.reset_requested {
            self.with_state(|s| {
                s.is_paused = false;
                s.phase = BatchPhase::Idle;
                for job in s.jobs.iter_mut() {
                    job.status = JobStatus::Queued;
                    job.error = None;
                    job.warning = None;
                    job.spool_job_id = None;
                }
            });
            self.persist();
            self.emit(None, None, Some("Batch reset — all files queued".to_string()));
            return Ok(());
        }

        if config.remove_printed_items && !cancelled {
            self.with_state(|s| {
                s.jobs.retain(|j| j.status != JobStatus::Completed);
            });
        }

        self.with_state(|s| {
            s.is_paused = false;
            s.phase = if cancelled {
                BatchPhase::Cancelled
            } else {
                BatchPhase::Done
            };
        });
        self.persist();
        self.emit(
            None,
            None,
            Some(
                if cancelled {
                    "Batch cancelled".to_string()
                } else {
                    "Batch finished".to_string()
                },
            ),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{FileFormat, PageSize, PrinterInfo};
    use crate::printer::SubmittedJob;
    use std::collections::HashMap;
    use std::path::PathBuf;

    struct FakeBackend {
        fail_substring: Option<String>,
        submit_count: Arc<Mutex<u32>>,
        polls_left: Arc<Mutex<HashMap<String, u32>>>,
        submitted_names: Arc<Mutex<Vec<String>>>,
    }

    impl FakeBackend {
        fn new(fail_substring: Option<&str>) -> Self {
            FakeBackend {
                fail_substring: fail_substring.map(|s| s.to_string()),
                submit_count: Arc::new(Mutex::new(0)),
                polls_left: Arc::new(Mutex::new(HashMap::new())),
                submitted_names: Arc::new(Mutex::new(Vec::new())),
            }
        }
    }

    impl PrintBackend for FakeBackend {
        async fn list_printers(&self) -> AppResult<Vec<PrinterInfo>> {
            Ok(vec![PrinterInfo {
                name: "FakePrinter".to_string(),
                is_default: true,
                status: "Normal".to_string(),
            }])
        }

        async fn submit_pdf(
            &self,
            _printer: &str,
            _style: &crate::models::ResolvedPrintStyle,
            pdf_path: &std::path::Path,
        ) -> AppResult<SubmittedJob> {
            let document_name = pdf_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            self.submitted_names
                .lock()
                .unwrap()
                .push(document_name.clone());
            if let Some(bad) = &self.fail_substring {
                if document_name.contains(bad.as_str()) {
                    return Err(crate::error::AppError::PrintDispatch(
                        "fake printer rejected job".to_string(),
                    ));
                }
            }
            let mut count = self.submit_count.lock().unwrap();
            *count += 1;
            let id = format!("fake-{count}");
            drop(count);
            self.polls_left.lock().unwrap().insert(id.clone(), 2);
            Ok(SubmittedJob {
                id: Some(id),
                document_name,
                warning: None,
            })
        }

        async fn is_job_active(&self, _printer: &str, job: &SubmittedJob) -> AppResult<bool> {
            let mut polls = self.polls_left.lock().unwrap();
            match &job.id {
                Some(id) => match polls.get_mut(id) {
                    Some(left) if *left > 0 => {
                        *left -= 1;
                        Ok(*left > 0 || polls.get(id).map(|v| *v > 0).unwrap_or(false))
                    }
                    _ => Ok(false),
                },
                None => Ok(false),
            }
        }
    }

    struct TestRig {
        dir: tempfile::TempDir,
        state: Arc<Mutex<BatchState>>,
        events: Arc<Mutex<Vec<ProgressEvent>>>,
        submitted_names: Arc<Mutex<Vec<String>>>,
        sender: mpsc::UnboundedSender<ControlCommand>,
    }

    fn make_jobs(dir: &tempfile::TempDir, names: &[&str]) -> Vec<PrintJob> {
        names
            .iter()
            .map(|name| {
                let path = dir.path().join(name);
                std::fs::write(&path, b"%PDF-1.4 fake").unwrap();
                let mut job = PrintJob::new(&path).unwrap();
                job.format = FileFormat::Pdf;
                job
            })
            .collect()
    }

    fn make_rig(fail_substring: Option<&str>, names: &[&str]) -> (TestRig, BatchEngine<FakeBackend>) {
        let dir = tempfile::tempdir().unwrap();
        let jobs = make_jobs(&dir, names);
        let state = Arc::new(Mutex::new(BatchState {
            profile_id: "default".to_string(),
            jobs,
            phase: BatchPhase::Idle,
            is_paused: false,
        }));
        let events = Arc::new(Mutex::new(Vec::<ProgressEvent>::new()));
        let events_sink = events.clone();
        let sink: EventSink = Arc::new(move |ev| events_sink.lock().unwrap().push(ev));
        let (tx, rx) = mpsc::unbounded_channel();
        let backend = FakeBackend::new(fail_substring);
        let submitted_names = backend.submitted_names.clone();
        let engine = BatchEngine::new(backend, state.clone(), rx, sink);
        (
            TestRig {
                dir,
                state,
                events,
                submitted_names,
                sender: tx,
            },
            engine,
        )
    }

    fn test_config(delay_secs: u32) -> StartConfig {
        StartConfig {
            printer: "FakePrinter".to_string(),
            timing: crate::models::TimingConfig {
                post_job_delay_secs: delay_secs,
                poll_interval_ms: 10,
                job_timeout_secs: 30,
                continue_on_error: true,
                delay_every_pages: None,
                delay_every_copies: None,
            },
            page_size: PageSize::A4,
            default_style: crate::models::PrintStyle::default(),
            report_page: false,
            remove_printed_items: false,
            post_processing: crate::models::PostProcessingSettings::default(),
            per_job_delays: Vec::new(),
            per_job_styles: Vec::new(),
        }
    }

    fn statuses(state: &Arc<Mutex<BatchState>>) -> Vec<JobStatus> {
        state.lock().unwrap().jobs.iter().map(|j| j.status).collect()
    }

    async fn wait_for_event(
        events: &Arc<Mutex<Vec<ProgressEvent>>>,
        pred: impl Fn(&ProgressEvent) -> bool,
    ) -> ProgressEvent {
        for _ in 0..500 {
            {
                let guard = events.lock().unwrap();
                if let Some(ev) = guard.iter().rev().find(|e| pred(e)) {
                    return ev.clone();
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for expected progress event");
    }

    #[tokio::test]
    async fn sequential_happy_path_completes_in_order() {
        let (rig, engine) = make_rig(None, &["a.pdf", "b.pdf", "c.pdf"]);
        let _keep = &rig.dir;
        engine.run(test_config(0)).await.unwrap();
        assert_eq!(
            statuses(&rig.state),
            vec![JobStatus::Completed, JobStatus::Completed, JobStatus::Completed]
        );
        assert_eq!(
            rig.submitted_names.lock().unwrap().clone(),
            vec!["a.pdf".to_string(), "b.pdf".to_string(), "c.pdf".to_string()]
        );
        assert_eq!(rig.state.lock().unwrap().phase, BatchPhase::Done);
    }

    #[tokio::test]
    async fn failure_marks_job_and_continues_when_enabled() {
        let (rig, engine) = make_rig(Some("bad"), &["ok1.pdf", "bad.pdf", "ok2.pdf"]);
        let _keep = &rig.dir;
        engine.run(test_config(0)).await.unwrap();
        assert_eq!(
            statuses(&rig.state),
            vec![JobStatus::Completed, JobStatus::Failed, JobStatus::Completed]
        );
        let jobs = rig.state.lock().unwrap().jobs.clone();
        assert!(jobs[1].error.as_deref().unwrap_or("").contains("fake printer"));
    }

    #[tokio::test]
    async fn skip_cooldown_short_circuits_wait() {
        let (rig, engine) = make_rig(None, &["a.pdf", "b.pdf"]);
        let _keep = &rig.dir;
        let sender = rig.sender.clone();
        let handle = tokio::spawn(engine.run(test_config(30)));
        wait_for_event(&rig.events, |e| e.remaining_cooldown_secs.is_some()).await;
        let start = std::time::Instant::now();
        sender.send(ControlCommand::SkipCooldown).unwrap();
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("batch should finish quickly after skip")
            .unwrap()
            .unwrap();
        assert!(start.elapsed() < Duration::from_secs(5));
        assert_eq!(
            statuses(&rig.state),
            vec![JobStatus::Completed, JobStatus::Completed]
        );
    }

    #[tokio::test]
    async fn cancel_during_cooldown_completes_current_and_cancels_rest() {
        let (rig, engine) = make_rig(None, &["a.pdf", "b.pdf", "c.pdf"]);
        let _keep = &rig.dir;
        let sender = rig.sender.clone();
        let handle = tokio::spawn(engine.run(test_config(30)));
        wait_for_event(&rig.events, |e| e.remaining_cooldown_secs.is_some()).await;
        sender.send(ControlCommand::CancelBatch).unwrap();
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("batch should stop after cancel")
            .unwrap()
            .unwrap();
        assert_eq!(
            statuses(&rig.state),
            vec![JobStatus::Completed, JobStatus::Cancelled, JobStatus::Cancelled]
        );
        assert_eq!(rig.state.lock().unwrap().phase, BatchPhase::Cancelled);
    }

    #[tokio::test]
    async fn pause_during_cooldown_freezes_then_resume_and_cancel() {
        let (rig, engine) = make_rig(None, &["a.pdf", "b.pdf"]);
        let _keep = &rig.dir;
        let sender = rig.sender.clone();
        let handle = tokio::spawn(engine.run(test_config(30)));
        wait_for_event(&rig.events, |e| e.remaining_cooldown_secs.is_some()).await;
        sender.send(ControlCommand::Pause).unwrap();
        let pause_ev = wait_for_event(&rig.events, |e| {
            e.is_paused && e.remaining_cooldown_secs.is_some()
        })
        .await;
        let frozen_at = pause_ev.remaining_cooldown_secs.unwrap();
        tokio::time::sleep(Duration::from_millis(1200)).await;
        {
            let guard = rig.events.lock().unwrap();
            let latest_remaining = guard
                .iter()
                .rev()
                .filter_map(|e| e.remaining_cooldown_secs)
                .next()
                .unwrap_or(0);
            assert_eq!(
                latest_remaining, frozen_at,
                "countdown must freeze while paused (was {frozen_at}, now {latest_remaining})"
            );
        }
        sender.send(ControlCommand::Resume).unwrap();
        wait_for_event(&rig.events, |e| !e.is_paused && e.phase == BatchPhase::Running).await;
        sender.send(ControlCommand::CancelBatch).unwrap();
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("batch should finish after cancel")
            .unwrap()
            .unwrap();
        let _ = PathBuf::new(); // silence unused-import style lints in older toolchains
    }
}
