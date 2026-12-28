use std::ffi::OsString;
use std::path::Path;

use super::{command_failed, run_capture, PrintBackend, SubmittedJob};
use crate::error::{AppError, AppResult};
use crate::models::{
    Collation, ColorMode, DuplexMode, OrientationMode, PaperChoice, PrinterCapabilities,
    PrinterInfo, ResolvedPrintStyle, ScaleMode,
};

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

    async fn submit_pdf(
        &self,
        printer: &str,
        style: &ResolvedPrintStyle,
        pdf_path: &Path,
    ) -> AppResult<SubmittedJob> {
        let document_name = pdf_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "document.pdf".to_string());
        let warning = if style.scale == ScaleMode::Fill {
            Some(
                "Scale mode 'Fill page' is not supported by the CUPS driver; the job was printed with the driver's default scaling"
                    .to_string(),
            )
        } else {
            None
        };
        let out = run_capture("lp", &build_lp_args(printer, style, pdf_path), C_ENV)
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
            warning,
        })
    }

    async fn capabilities(&self, printer: &str) -> AppResult<PrinterCapabilities> {
        let mut caps = PrinterCapabilities {
            printer: printer.to_string(),
            ..Default::default()
        };
        if let Ok(out) = run_capture("lpoptions", &[os("-p"), os(printer)], C_ENV).await {
            if out.status.success() {
                return Ok(parse_printer_options(
                    &String::from_utf8_lossy(&out.stdout),
                    printer,
                ));
            }
        }
        Ok(caps)
    }

    async fn is_job_active(&self, printer: &str, job: &SubmittedJob) -> AppResult<bool> {
        let ids = Self::active_job_ids(printer).await?;
        match &job.id {
            Some(id) => Ok(ids.iter().any(|x| x == id)),
            None => Ok(!ids.is_empty()),
        }
    }
}

/// Build the `lp` argument vector for a resolved style (pure, unit‑tested).
pub fn build_lp_args(printer: &str, style: &ResolvedPrintStyle, pdf_path: &Path) -> Vec<OsString> {
    let mut args = vec![
        os("-d"),
        os(printer),
        os("-n"),
        os(&style.copies.max(1).to_string()),
    ];
    let mut opt = |value: String| {
        args.push(os("-o"));
        args.push(os(&value));
    };
    if style.copies > 1 {
        match style.collation {
            Collation::ByPages => {
                opt("multiple-document-handling=separate-documents-collated-copies".to_string())
            }
            Collation::ByDocuments => {
                opt("multiple-document-handling=separate-documents-uncollated-copies".to_string())
            }
            Collation::AsInPrinter => {}
        }
    }
    match style.duplex {
        DuplexMode::Simplex => opt("sides=one-sided".to_string()),
        DuplexMode::LongEdge => opt("sides=two-sided-long-edge".to_string()),
        DuplexMode::ShortEdge => opt("sides=two-sided-short-edge".to_string()),
        DuplexMode::AsInPrinter => {}
    }
    match style.color {
        ColorMode::Color => {
            opt("print-color-mode=color".to_string());
            opt("ColorModel=RGB".to_string());
        }
        ColorMode::Monochrome => {
            opt("print-color-mode=monochrome".to_string());
            opt("ColorModel=Gray".to_string());
        }
        ColorMode::AsInPrinter => {}
    }
    match style.paper {
        PaperChoice::Auto | PaperChoice::AsInPrinter => {}
        other => {
            if let Some(name) = other.canonical_name() {
                opt(format!("media={name}"));
            }
        }
    }
    if let Some(tray) = &style.tray {
        if !tray.is_empty() {
            opt(format!("InputSlot={tray}"));
        }
    }
    match style.orientation {
        OrientationMode::Portrait => opt("orientation-requested=3".to_string()),
        OrientationMode::Landscape => opt("orientation-requested=4".to_string()),
        OrientationMode::AsInDocument | OrientationMode::AsInPrinter => {}
    }
    match style.scale {
        ScaleMode::Fit | ScaleMode::Shrink => opt("fit-to-page".to_string()),
        ScaleMode::Original | ScaleMode::Fill | ScaleMode::AsInPrinter => {}
    }
    args.push(pdf_path.as_os_str().to_os_string());
    args
}

/// Parse `lpoptions -p <printer>` output into capabilities (pure, tested).
pub fn parse_printer_options(text: &str, printer: &str) -> PrinterCapabilities {
    let mut caps = PrinterCapabilities {
        printer: printer.to_string(),
        ..Default::default()
    };
    let mut push_unique = |list: &mut Vec<String>, value: String| {
        if !value.is_empty() && !list.contains(&value) {
            list.push(value);
        }
    };
    let mut current_key: Option<String> = None;
    for token in text.split_whitespace() {
        if let Some((key, first_value)) = token.split_once('=') {
            let key_lower = key.to_ascii_lowercase();
            current_key = Some(key_lower.clone());
            let mut handle = |caps: &mut PrinterCapabilities, value: &str| {
                match key_lower.as_str() {
                    "sides" => {
                        let mapped = match value.to_ascii_lowercase().as_str() {
                            "one-sided" => Some("simplex"),
                            "two-sided-long-edge" => Some("long-edge"),
                            "two-sided-short-edge" => Some("short-edge"),
                            _ => None,
                        };
                        if let Some(m) = mapped {
                            push_unique(&mut caps.duplex, m.to_string());
                        }
                    }
                    "print-color-mode" | "color-model" | "colormodel" => {
                        let mapped = match value.to_ascii_lowercase().as_str() {
                            "color" | "colour" | "rgb" => Some("color"),
                            "monochrome" | "gray" | "grey" => Some("monochrome"),
                            _ => None,
                        };
                        if let Some(m) = mapped {
                            push_unique(&mut caps.color_modes, m.to_string());
                        }
                    }
                    "media" | "paper" | "papersize" => {
                        push_unique(
                            &mut caps.paper_sizes,
                            value.to_ascii_lowercase().replace(' ', ""),
                        );
                    }
                    "inputslot" | "media-source" | "tray" => {
                        push_unique(&mut caps.trays, value.to_string());
                    }
                    _ => {}
                }
            };
            handle(&mut caps, first_value);
            continue;
        }
        let Some(key) = &current_key else { continue };
        // Subsequent bare tokens are more values of the current option.
        let fake_key = key.clone();
        let mut handle_caps = |caps: &mut PrinterCapabilities| match fake_key.as_str() {
            "sides" => {
                let mapped = match token.to_ascii_lowercase().as_str() {
                    "one-sided" => Some("simplex"),
                    "two-sided-long-edge" => Some("long-edge"),
                    "two-sided-short-edge" => Some("short-edge"),
                    _ => None,
                };
                if let Some(m) = mapped {
                    push_unique(&mut caps.duplex, m.to_string());
                }
            }
            "print-color-mode" | "color-model" | "colormodel" => {
                let mapped = match token.to_ascii_lowercase().as_str() {
                    "color" | "colour" | "rgb" => Some("color"),
                    "monochrome" | "gray" | "grey" => Some("monochrome"),
                    _ => None,
                };
                if let Some(m) = mapped {
                    push_unique(&mut caps.color_modes, m.to_string());
                }
            }
            "media" | "paper" | "papersize" => {
                push_unique(
                    &mut caps.paper_sizes,
                    token.to_ascii_lowercase().replace(' ', ""),
                );
            }
            "inputslot" | "media-source" | "tray" => {
                push_unique(&mut caps.trays, token.to_string());
            }
            _ => {}
        };
        handle_caps(&mut caps);
    }
    caps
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
    fn lp_args_default_style_is_minimal() {
        let args = build_lp_args("OfficeJet", &resolved(), Path::new("/tmp/a.pdf"));
        let strings: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(strings, vec!["-d", "OfficeJet", "-n", "1", "/tmp/a.pdf"]);
    }

    #[test]
    fn lp_args_full_style() {
        let mut style = resolved();
        style.copies = 2;
        style.collation = Collation::ByPages;
        style.duplex = DuplexMode::ShortEdge;
        style.color = ColorMode::Monochrome;
        style.paper = PaperChoice::Letter;
        style.tray = Some("Tray2".to_string());
        style.orientation = OrientationMode::Portrait;
        style.scale = ScaleMode::Fit;
        let args = build_lp_args("OfficeJet", &style, Path::new("/tmp/a.pdf"));
        let strings: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let joined = strings.join(" ");
        assert!(joined.contains("-n 2"), "{joined}");
        assert!(joined.contains("multiple-document-handling=separate-documents-collated-copies"), "{joined}");
        assert!(joined.contains("sides=two-sided-short-edge"), "{joined}");
        assert!(joined.contains("print-color-mode=monochrome"), "{joined}");
        assert!(joined.contains("ColorModel=Gray"), "{joined}");
        assert!(joined.contains("media=Letter"), "{joined}");
        assert!(joined.contains("InputSlot=Tray2"), "{joined}");
        assert!(joined.contains("orientation-requested=3"), "{joined}");
        assert!(joined.contains("fit-to-page"), "{joined}");
    }

    #[test]
    fn parses_lpoptions_output() {
        let text = "sides=one-sided two-sided-long-edge two-sided-short-edge \
                    print-color-mode=color monochrome ColorModel=RGB Gray \
                    media=A4 Letter Legal InputSlot=Auto Tray1 Tray2";
        let caps = parse_printer_options(text, "OfficeJet");
        assert_eq!(caps.duplex, vec!["simplex", "long-edge", "short-edge"]);
        assert_eq!(caps.color_modes, vec!["color", "monochrome"]);
        assert_eq!(caps.paper_sizes, vec!["a4", "letter", "legal"]);
        assert_eq!(caps.trays, vec!["Auto", "Tray1", "Tray2"]);
        assert_eq!(caps.printer, "OfficeJet");
    }
}
