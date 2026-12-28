use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::{command_failed, run_capture, PrintBackend, SubmittedJob};
use crate::error::{AppError, AppResult};
use crate::models::{
    Collation, ColorMode, DuplexMode, OrientationMode, PaperChoice, PrinterCapabilities,
    PrinterInfo, ResolvedPrintStyle, ScaleMode,
};

pub struct WindowsBackend;

#[derive(Debug, Clone)]
struct ActiveJob {
    id: String,
    document_name: String,
}

const LIST_PRINTERS_SCRIPT: &str = concat!(
    "$def = (Get-CimInstance Win32_Printer -ErrorAction SilentlyContinue | ",
    "Where-Object { $_.Default -eq $true } | Select-Object -First 1 -ExpandProperty Name); ",
    "$items = @(Get-Printer -ErrorAction SilentlyContinue | ForEach-Object { ",
    "[pscustomobject]@{ Name = $_.Name; IsDefault = ($_.Name -eq $def); Status = [string]$_.PrinterStatus } }); ",
    "@($items) | ConvertTo-Json -Compress"
);

const ACTIVE_JOBS_SCRIPT: &str = concat!(
    "$items = @(Get-PrintJob -PrinterName $env:KP_PRINTER -ErrorAction SilentlyContinue | ",
    "ForEach-Object { [pscustomobject]@{ JobId = [string]$_.ID; DocumentName = [string]$_.DocumentName } }); ",
    "@($items) | ConvertTo-Json -Compress"
);

async fn run_powershell(script: &str, envs: &[(&str, &str)]) -> AppResult<Value> {
    let args: Vec<OsString> = vec![
        OsString::from("-NoProfile"),
        OsString::from("-NonInteractive"),
        OsString::from("-Command"),
        OsString::from(script),
    ];
    let out = run_capture("powershell.exe", &args, envs).await?;
    if !out.status.success() {
        return Err(command_failed("powershell", &out));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(trimmed)
        .map_err(|e| AppError::msg(format!("could not parse PowerShell output: {e}")))
}

fn as_array(value: Value) -> Vec<Value> {
    match value {
        Value::Array(items) => items,
        Value::Null => Vec::new(),
        other => vec![other],
    }
}

impl WindowsBackend {
    async fn active_jobs(printer: &str) -> AppResult<Vec<ActiveJob>> {
        let value = run_powershell(ACTIVE_JOBS_SCRIPT, &[("KP_PRINTER", printer)]).await?;
        Ok(as_array(value)
            .into_iter()
            .filter_map(|item| {
                let id = item.get("JobId")?.as_str()?.to_string();
                let document_name = item
                    .get("DocumentName")
                    .and_then(|d| d.as_str())
                    .unwrap_or("")
                    .to_string();
                Some(ActiveJob { id, document_name })
            })
            .collect())
    }

    async fn discover_new_job(
        printer: &str,
        before: &HashSet<String>,
        document_name: &str,
        attempts: u32,
    ) -> Option<String> {
        for _ in 0..attempts {
            if let Ok(jobs) = Self::active_jobs(printer).await {
                let mut fallback: Option<String> = None;
                for job in jobs {
                    if before.contains(&job.id) {
                        continue;
                    }
                    if job.document_name.contains(document_name) {
                        return Some(job.id);
                    }
                    if fallback.is_none() {
                        fallback = Some(job.id);
                    }
                }
                if let Some(id) = fallback {
                    return Some(id);
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        None
    }
}

/// Locate SumatraPDF: env override, PATH, then standard install locations.
pub fn find_sumatra_pdf() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("SUMATRA_PATH") {
        let p = PathBuf::from(&custom);
        if p.exists() {
            return Some(p);
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("SumatraPDF.exe");
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    let mut candidates = vec![
        PathBuf::from(r"C:\Program Files\SumatraPDF\SumatraPDF.exe"),
        PathBuf::from(r"C:\Program Files (x86)\SumatraPDF\SumatraPDF.exe"),
    ];
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        candidates.push(PathBuf::from(&local).join(r"SumatraPDF\SumatraPDF.exe"));
        candidates.push(PathBuf::from(local).join(r"Programs\SumatraPDF\SumatraPDF.exe"));
    }
    candidates.into_iter().find(|p| p.exists())
}

/// Build the comma‑separated SumatraPDF `-print-settings` string for a
/// resolved style. Empty string means "pass no -print-settings at all"
/// (pure printer defaults). Repeat count uses SumatraPDF's `<n>x` syntax.
pub fn build_sumatra_print_settings(style: &ResolvedPrintStyle) -> String {
    let mut tokens: Vec<String> = Vec::new();
    if style.copies > 1 {
        tokens.push(format!("{}x", style.copies));
        match style.collation {
            Collation::ByPages => tokens.push("collate".to_string()),
            Collation::ByDocuments => tokens.push("nocollate".to_string()),
            Collation::AsInPrinter => {}
        }
    }
    match style.duplex {
        DuplexMode::Simplex => tokens.push("simplex".to_string()),
        DuplexMode::LongEdge => tokens.push("duplexlong".to_string()),
        DuplexMode::ShortEdge => tokens.push("duplexshort".to_string()),
        DuplexMode::AsInPrinter => {}
    }
    match style.color {
        ColorMode::Color => tokens.push("color".to_string()),
        ColorMode::Monochrome => tokens.push("monochrome".to_string()),
        ColorMode::AsInPrinter => {}
    }
    match style.paper {
        PaperChoice::Auto => tokens.push("paper=auto".to_string()),
        other => {
            if let Some(name) = other.canonical_name() {
                tokens.push(format!("paper={name}"));
            }
        }
    }
    if let Some(tray) = &style.tray {
        if !tray.is_empty() {
            tokens.push(format!("bin={tray}"));
        }
    }
    match style.orientation {
        OrientationMode::Portrait => tokens.push("portrait".to_string()),
        OrientationMode::Landscape => tokens.push("landscape".to_string()),
        OrientationMode::AsInDocument | OrientationMode::AsInPrinter => {}
    }
    match style.scale {
        ScaleMode::Fit => tokens.push("fit".to_string()),
        ScaleMode::Shrink => tokens.push("shrink".to_string()),
        ScaleMode::Original => tokens.push("noscale".to_string()),
        ScaleMode::Fill => tokens.push("stretch".to_string()),
        ScaleMode::AsInPrinter => {}
    }
    tokens.join(",")
}

fn normalize_duplex_token(raw: &str) -> Option<&'static str> {
    // .NET DuplexingCapability enum names.
    match raw.to_ascii_lowercase().as_str() {
        "onesided" | "simplex" => Some("simplex"),
        "twosidedlongedge" | "long-edge" => Some("long-edge"),
        "twosidedshortedge" | "short-edge" => Some("short-edge"),
        _ => None,
    }
}

fn normalize_color_token(raw: &str) -> Option<&'static str> {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("monochrom") || lower == "gray" || lower == "greyscale" || lower == "grayscale" {
        Some("monochrome")
    } else if lower.contains("color") {
        Some("color")
    } else {
        None
    }
}

fn normalize_paper_token(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| *c != ' ')
        .collect()
}

impl PrintBackend for WindowsBackend {
    async fn list_printers(&self) -> AppResult<Vec<PrinterInfo>> {
        let value = run_powershell(LIST_PRINTERS_SCRIPT, &[]).await?;
        let mut printers = Vec::new();
        for item in as_array(value) {
            let Some(name) = item.get("Name").and_then(|n| n.as_str()) else {
                continue;
            };
            printers.push(PrinterInfo {
                name: name.to_string(),
                is_default: item
                    .get("IsDefault")
                    .and_then(|d| d.as_bool())
                    .unwrap_or(false),
                status: item
                    .get("Status")
                    .and_then(|s| s.as_str())
                    .unwrap_or("unknown")
                    .to_string(),
            });
        }
        Ok(printers)
    }

    async fn submit_pdf(
        &self,
        printer: &str,
        style: &ResolvedPrintStyle,
        pdf_path: &Path,
    ) -> AppResult<SubmittedJob> {
        let copies = style.copies;
        let document_name = pdf_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "document.pdf".to_string());

        // Friendly error up front if the printer vanished since enumeration.
        let printers = self.list_printers().await?;
        if !printers.iter().any(|p| p.name == printer) {
            return Err(AppError::PrinterNotFound(printer.to_string()));
        }

        let before: HashSet<String> = Self::active_jobs(printer)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|j| j.id)
            .collect();

        let mut warning: Option<String> = None;
        if let Some(sumatra) = find_sumatra_pdf() {
            let mut cmd = tokio::process::Command::new(&sumatra);
            super::hide_console_window(&mut cmd);
            cmd.kill_on_drop(true)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .arg("-print-to")
                .arg(printer)
                .arg("-silent");
            let settings = build_sumatra_print_settings(style);
            if !settings.is_empty() {
                cmd.arg("-print-settings").arg(settings);
            }
            cmd.arg(pdf_path);
            let out = cmd.output().await.map_err(|e| {
                AppError::PrintDispatch(format!("failed to run SumatraPDF ({}): {e}", sumatra.display()))
            })?;
            if !out.status.success() {
                return Err(AppError::PrintDispatch(format!(
                    "SumatraPDF failed printing to '{printer}': {}",
                    command_failed("SumatraPDF", &out)
                )));
            }
        } else {
            let style_explicit = style.duplex != DuplexMode::AsInPrinter
                || style.color != ColorMode::AsInPrinter
                || style.paper != PaperChoice::AsInPrinter
                || style.tray.is_some()
                || style.orientation == OrientationMode::Portrait
                || style.orientation == OrientationMode::Landscape
                || style.scale != ScaleMode::AsInPrinter
                || style.collation != Collation::AsInPrinter;
            if style_explicit {
                warning = Some(
                    "Print style settings were ignored: SumatraPDF is not installed and the shell fallback cannot apply duplex/colour/paper/tray settings"
                        .to_string(),
                );
            }
            // Fallback: shell print verb via PowerShell. This uses whatever app
            // is associated with .pdf and may show UI; copies are honoured by
            // submitting once per copy.
            let script = concat!(
                "$count = [int]$env:KP_COPIES; ",
                "for ($i = 0; $i -lt $count; $i++) { ",
                "Start-Process -FilePath $env:KP_PDF -Verb Print -ErrorAction Stop; ",
                "if ($i -lt $count - 1) { Start-Sleep -Milliseconds 800 } }"
            );
            let pdf_str = pdf_path.display().to_string();
            let copies_str = copies.max(1).to_string();
            let out = run_capture(
                "powershell.exe",
                &[
                    OsString::from("-NoProfile"),
                    OsString::from("-NonInteractive"),
                    OsString::from("-Command"),
                    OsString::from(script),
                ],
                &[("KP_PDF", &pdf_str), ("KP_COPIES", &copies_str)],
            )
            .await
            .map_err(|e| AppError::PrintDispatch(e.to_string()))?;
            if !out.status.success() {
                return Err(AppError::PrintDispatch(format!(
                    "shell print fallback failed for '{printer}': {}",
                    command_failed("powershell", &out)
                )));
            }
        }

        // Neither dispatch path returns a spooler ID, so discover it by diffing
        // active jobs against the pre-submit snapshot.
        let discovered = Self::discover_new_job(printer, &before, &document_name, 20).await;

        Ok(SubmittedJob {
            id: discovered,
            document_name,
            warning,
        })
    }

    async fn capabilities(&self, printer: &str) -> AppResult<PrinterCapabilities> {
        let mut caps = PrinterCapabilities {
            printer: printer.to_string(),
            ..Default::default()
        };
        // .NET System.Printing exposes the driver's declared capabilities
        // (duplex/color/paper/bins) that the PowerShell *-Print* cmdlets don't.
        let script = concat!(
            "try { ",
            "Add-Type -AssemblyName System.Printing; ",
            "$server = New-Object System.Printing.PrintServer; ",
            "$queue = $server.GetPrintQueue($env:KP_PRINTER); ",
            "$swap = $queue.GetPrintCapabilities(); ",
            "$obj = [pscustomobject]@{ ",
            "Duplex = @($swap.DuplexingCapability | ForEach-Object { [string]$_ }); ",
            "Color = @($swap.ColoredCapability | ForEach-Object { [string]$_ }); ",
            "Paper = @($swap.PaperSizes | ForEach-Object { $_.PaperName }); ",
            "Trays = @($swap.InputBins | ForEach-Object { [string]$_ }) }; ",
            "$obj | ConvertTo-Json -Compress ",
            "} catch { '{\"error\":true}' }"
        );
        let Ok(value) = run_powershell(script, &[("KP_PRINTER", printer)]).await else {
            return Ok(caps);
        };
        if value.get("error").is_some() {
            return Ok(caps);
        }
        let strings = |key: &str| -> Vec<String> {
            value
                .get(key)
                .map(|v| match v {
                    Value::Array(items) => items
                        .iter()
                        .filter_map(|i| i.as_str().map(|s| s.to_string()))
                        .collect(),
                    Value::String(s) => vec![s.clone()],
                    _ => Vec::new(),
                })
                .unwrap_or_default()
        };
        caps.duplex = strings("Duplex")
            .iter()
            .filter_map(|s| normalize_duplex_token(s).map(|t| t.to_string()))
            .collect();
        caps.color_modes = strings("Color")
            .iter()
            .filter_map(|s| normalize_color_token(s).map(|t| t.to_string()))
            .collect();
        caps.paper_sizes = strings("Paper")
            .iter()
            .map(|s| normalize_paper_token(s))
            .filter(|s| !s.is_empty())
            .collect();
        caps.trays = strings("Trays");
        Ok(caps)
    }

    async fn is_job_active(&self, printer: &str, job: &SubmittedJob) -> AppResult<bool> {
        let jobs = Self::active_jobs(printer).await?;
        match &job.id {
            Some(id) => Ok(jobs.iter().any(|j| &j.id == id)),
            None => Ok(jobs.iter().any(|j| j.document_name.contains(&job.document_name))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved() -> ResolvedPrintStyle {
        ResolvedPrintStyle {
            copies: 1,
            collation: Collation::AsInPrinter,
            color: ColorMode::AsInPrinter,
            duplex: DuplexMode::AsInPrinter,
            paper: PaperChoice::AsInPrinter,
            tray: None,
            orientation: OrientationMode::AsInDocument,
            scale: ScaleMode::AsInPrinter,
        }
    }

    #[test]
    fn default_style_passes_no_settings() {
        assert_eq!(build_sumatra_print_settings(&resolved()), "");
    }

    #[test]
    fn full_style_maps_to_sumatra_tokens() {
        let mut style = resolved();
        style.copies = 3;
        style.collation = Collation::ByPages;
        style.duplex = DuplexMode::LongEdge;
        style.color = ColorMode::Monochrome;
        style.paper = PaperChoice::A4;
        style.tray = Some("Tray2".to_string());
        style.orientation = OrientationMode::Landscape;
        style.scale = ScaleMode::Fit;
        assert_eq!(
            build_sumatra_print_settings(&style),
            "3x,collate,duplexlong,monochrome,paper=A4,bin=Tray2,landscape,fit"
        );
    }

    #[test]
    fn copies_by_documents_uses_nocollate() {
        let mut style = resolved();
        style.copies = 2;
        style.collation = Collation::ByDocuments;
        assert_eq!(build_sumatra_print_settings(&style), "2x,nocollate");
    }

    #[test]
    fn capability_token_normalisation() {
        assert_eq!(normalize_duplex_token("TwoSidedLongEdge"), Some("long-edge"));
        assert_eq!(normalize_duplex_token("OneSided"), Some("simplex"));
        assert_eq!(normalize_color_token("Monochrome"), Some("monochrome"));
        assert_eq!(normalize_color_token("Color"), Some("color"));
        assert_eq!(normalize_paper_token("A4"), "a4");
        assert_eq!(normalize_paper_token("Tabloid"), "tabloid");
    }
}
