use std::ffi::OsString;
use std::path::Path;

use super::{command_failed, run_capture, PrintBackend, SubmittedJob};
use crate::error::{AppError, AppResult};
use crate::models::PrinterInfo;

pub struct LinuxBackend;

/// Force C locale so `lpstat`/`lp` parsing is locale-independent.
const C_ENV: &[(&str, &str)] = &[("LANG", "C"), ("LC_ALL", "C")];

fn os(s: &str) -> OsString {
    OsString::from(s)
}

impl LinuxBackend {
    async fn default_printer() -> AppResult<Option<String>> {
        let out = run_capture("lpstat", &[os("-d")], C_ENV).await?;
        if !out.status.success() {
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&out.stdout);
        // "system default destination: <name>"
        Ok(text
            .trim()
            .rsplit(':')
            .next()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()))
    }

    /// IDs of jobs currently not completed on `printer`.
    async fn active_job_ids(printer: &str) -> AppResult<Vec<String>> {
        let out = run_capture(
            "lpstat",
            &[os("-W"), os("not-completed"), os("-o"), os(printer)],
            C_ENV,
        )
        .await?;
        // lpstat exits non-zero when there are no jobs at all; stdout is what matters.
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(text
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .map(|s| s.to_string())
            .collect())
    }
}

impl PrintBackend for LinuxBackend {
    async fn list_printers(&self) -> AppResult<Vec<PrinterInfo>> {
        let default_printer = Self::default_printer().await?;
        let out = run_capture("lpstat", &[os("-p")], C_ENV).await?;
        if !out.status.success() {
            return Err(command_failed("lpstat -p", &out));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut printers = Vec::new();
        for line in text.lines() {
            // "printer <name> is idle.  enabled since ..."
            let mut parts = line.split_whitespace();
            if parts.next() != Some("printer") {
                continue;
            }
            let Some(name) = parts.next() else { continue };
            let state = parts.next().unwrap_or("").to_string();
            printers.push(PrinterInfo {
                is_default: default_printer.as_deref() == Some(name),
                name: name.to_string(),
                status: if state.is_empty() { "unknown".to_string() } else { state },
            });
        }
        Ok(printers)
    }

    async fn submit_pdf(&self, printer: &str, copies: u32, pdf_path: &Path) -> AppResult<SubmittedJob> {
        let document_name = pdf_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "document.pdf".to_string());
        let out = run_capture(
            "lp",
            &[
                os("-d"),
                os(printer),
                os("-n"),
                os(&copies.max(1).to_string()),
                pdf_path.as_os_str().to_os_string(),
            ],
            C_ENV,
        )
        .await
        .map_err(|e| AppError::PrintDispatch(e.to_string()))?;
        if !out.status.success() {
            return Err(AppError::PrintDispatch(format!(
                "lp failed for printer '{printer}': {}",
                command_failed("lp", &out)
            )));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        // "request id is <printer>-<n> (1 file(s))"
        let id = text
            .split_whitespace()
            .lstrip_request_id();
        Ok(SubmittedJob {
            id,
            document_name,
        })
    }

    async fn is_job_active(&self, printer: &str, job: &SubmittedJob) -> AppResult<bool> {
        let ids = Self::active_job_ids(printer).await?;
        match &job.id {
            Some(id) => Ok(ids.iter().any(|x| x == id)),
            None => Ok(!ids.is_empty()),
        }
    }
}

trait LstripRequestId<'a> {
    fn lstrip_request_id(self) -> Option<String>;
}

impl<'a> LstripRequestId<'a> for std::str::SplitWhitespace<'a> {
    fn lstrip_request_id(mut self) -> Option<String> {
        let mut prev = "";
        for token in self.by_ref() {
            if prev == "is" {
                return Some(token.to_string());
            }
            prev = token;
        }
        None
    }
}
