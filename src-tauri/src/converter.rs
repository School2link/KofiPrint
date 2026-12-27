use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use image::GenericImageView;

use crate::error::{AppError, AppResult};
use crate::models::{FileFormat, PageSize};

const LIBREOFFICE_TIMEOUT_SECS: u64 = 120;
/// Word's first launch/update checks can be slow; give COM export more room.
#[cfg(windows)]
const WORD_TIMEOUT_SECS: u64 = 180;
/// Longest edge (px) kept when embedding images; larger sources are downscaled.
const MAX_IMAGE_EDGE_PX: u32 = 3300;
const PAGE_MARGIN_MM: f32 = 10.0;
/// DPI assumed for the printpdf transform when converting px -> mm.
const EMBED_DPI: f32 = 300.0;

/// Convert any supported input into a PDF ready for printing.
/// PDFs pass through in place; images become a new PDF in `out_dir`;
/// .docx files are converted by headless LibreOffice into a per-index subdir.
pub async fn convert_to_pdf(
    input: &Path,
    out_dir: &Path,
    index: usize,
    page_size: PageSize,
) -> AppResult<PathBuf> {
    if !input.exists() {
        return Err(AppError::NotFound(input.display().to_string()));
    }
    let ext = input.extension().and_then(|e| e.to_str()).unwrap_or("");
    let format = FileFormat::from_extension(ext)
        .ok_or_else(|| AppError::UnsupportedFormat(input.display().to_string()))?;

    match format {
        FileFormat::Pdf => {
            validate_pdf(input)?;
            Ok(input.to_path_buf())
        }
        FileFormat::Png | FileFormat::Jpeg => {
            let input = input.to_path_buf();
            let out_dir = out_dir.to_path_buf();
            let input_display = input.display().to_string();
            tokio::task::spawn_blocking(move || convert_image_blocking(&input, &out_dir, index, page_size))
                .await
                .map_err(|e| AppError::Conversion {
                    path: input_display,
                    reason: format!("image conversion task failed: {e}"),
                })?
        }
        FileFormat::Docx => convert_docx(input, out_dir, index).await,
    }
}

fn validate_pdf(path: &Path) -> AppResult<()> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut head = [0u8; 1024];
    let n = file.read(&mut head)?;
    if n == 0 {
        return Err(AppError::InvalidPdf(path.display().to_string()));
    }
    let window = &head[..n];
    let found = window.windows(5).any(|w| w == b"%PDF-");
    if !found {
        return Err(AppError::InvalidPdf(path.display().to_string()));
    }
    Ok(())
}

fn sanitize_stem(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let cleaned: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    if cleaned.is_empty() {
        "file".to_string()
    } else {
        cleaned
    }
}

fn convert_image_blocking(input: &Path, out_dir: &Path, index: usize, page_size: PageSize) -> AppResult<PathBuf> {
    let conv_err = |e: anyhow::Error| AppError::Conversion {
        path: input.display().to_string(),
        reason: format!("{e:#}"),
    };

    let mut img = image::ImageReader::open(input)
        .map_err(|e| conv_err(e.into()))
        .and_then(|r| r.decode().map_err(|e| conv_err(e.into())))?;

    apply_exif_orientation(&mut img, input);

    // Downscale very large images: beyond ~3300px on the long edge there is no
    // print-quality gain, but spool time and PDF size grow quickly.
    let (w, h) = img.dimensions();
    let longest = w.max(h);
    if longest > MAX_IMAGE_EDGE_PX {
        let scale = MAX_IMAGE_EDGE_PX as f32 / longest as f32;
        let nw = ((w as f32 * scale) as u32).max(1);
        let nh = ((h as f32 * scale) as u32).max(1);
        img = img.resize_exact(nw, nh, image::imageops::FilterType::Lanczos3);
    }

    let img = flatten_to_rgb(&img);
    let (px_w, px_h) = img.dimensions();

    let (page_w_mm, page_h_mm) = page_size.dimensions_mm();
    let avail_w = page_w_mm - 2.0 * PAGE_MARGIN_MM;
    let avail_h = page_h_mm - 2.0 * PAGE_MARGIN_MM;
    let raw_w_mm = px_w as f32 * 25.4 / EMBED_DPI;
    let raw_h_mm = px_h as f32 * 25.4 / EMBED_DPI;
    let scale = (avail_w / raw_w_mm).min(avail_h / raw_h_mm);
    let img_w_mm = raw_w_mm * scale;
    let img_h_mm = raw_h_mm * scale;
    // Centred on the page; printpdf's origin is bottom-left, but with a
    // centred image the offsets are symmetric either way.
    let translate_x = (page_w_mm - img_w_mm) / 2.0;
    let translate_y = (page_h_mm - img_h_mm) / 2.0;

    let title = sanitize_stem(input);
    let (doc, page1, layer1) = printpdf::PdfDocument::new(
        &title,
        printpdf::Mm(page_w_mm),
        printpdf::Mm(page_h_mm),
        "Layer 1",
    );
    // Build the XObject manually: printpdf's `from_dynamic_image` sits behind
    // the `embedded_images` feature, which pins an older `image` 0.24 whose
    // DynamicImage type is incompatible with ours (0.25). Raw RGB8 rows are
    // exactly what an unfiltered DeviceRGB XObject expects.
    let rgb = img.to_rgb8();
    let pdf_image = printpdf::Image {
        image: printpdf::ImageXObject {
            width: printpdf::Px(rgb.width() as usize),
            height: printpdf::Px(rgb.height() as usize),
            color_space: printpdf::ColorSpace::Rgb,
            bits_per_component: printpdf::ColorBits::Bit8,
            interpolate: true,
            image_data: rgb.into_raw(),
            image_filter: None,
            smask: None,
            clipping_bbox: None,
        },
    };
    let transform = printpdf::ImageTransform {
        translate_x: Some(printpdf::Mm(translate_x)),
        translate_y: Some(printpdf::Mm(translate_y)),
        rotate: None,
        scale_x: Some(scale),
        scale_y: Some(scale),
        dpi: Some(EMBED_DPI),
    };
    let current_layer = doc.get_page(page1).get_layer(layer1);
    pdf_image.add_to_layer(current_layer, transform);

    let out_path = out_dir.join(format!("{index:03}-{title}.pdf"));
    let file = std::fs::File::create(&out_path).map_err(|e| conv_err(e.into()))?;
    let mut writer = std::io::BufWriter::new(file);
    doc.save(&mut writer)
        .map_err(|e| anyhow::Error::msg(e.to_string()).context("writing image PDF"))
        .map_err(conv_err)?;
    Ok(out_path)
}

/// Composite RGBA over white so transparent images don't print black.
fn flatten_to_rgb(img: &image::DynamicImage) -> image::DynamicImage {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut rgb = image::RgbImage::new(w, h);
    for (x, y, px) in rgba.enumerate_pixels() {
        let [r, g, b, a] = px.0;
        let a = a as u32;
        let blend = |c: u8| -> u8 {
            ((c as u32 * a + 255 * (255 - a)) / 255) as u8
        };
        rgb.put_pixel(x, y, image::Rgb([blend(r), blend(g), blend(b)]));
    }
    image::DynamicImage::ImageRgb8(rgb)
}

fn read_exif_orientation(path: &Path) -> Option<u32> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let exif = exif::Reader::new().read_from_container(&mut reader).ok()?;
    let field = exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)?;
    match &field.value {
        exif::Value::Short(v) => v.first().map(|x| *x as u32),
        exif::Value::Long(v) => v.first().copied(),
        exif::Value::Byte(v) => v.first().map(|x| *x as u32),
        exif::Value::SShort(v) => v.first().map(|x| *x as u32),
        exif::Value::SLong(v) => v.first().map(|x| *x as u32),
        _ => None,
    }
}

fn apply_exif_orientation(img: &mut image::DynamicImage, path: &Path) {
    // image 0.25 maps the raw EXIF orientation value (incl. transpose /
    // transverse) to the correct transform sequence.
    if let Some(raw) = read_exif_orientation(path) {
        if (1..=8).contains(&raw) {
            if let Some(orientation) = image::metadata::Orientation::from_exif(raw as u8) {
                img.apply_orientation(orientation);
            }
        }
    }
}

fn path_to_file_url(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let s = abs.display().to_string().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

/// Locate LibreOffice: PATH first, then standard install locations.
pub fn find_libreoffice() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("SOFFICE_PATH") {
        let p = PathBuf::from(&custom);
        if p.exists() {
            return Some(p);
        }
    }
    // On Windows prefer soffice.com (console launcher, waits for the real
    // soffice.bin and honours redirected stdio). soffice.exe is a detached
    // GUI launcher: it exits immediately while soffice.bin keeps running,
    // holding our stdout/stderr pipes open — which hung cmd.output() until
    // the conversion timeout in live testing.
    let exe_names: &[&str] = if cfg!(windows) {
        &["soffice.com", "soffice.exe", "soffice"]
    } else {
        &["soffice"]
    };
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in exe_names {
                let candidate = dir.join(name);
                if candidate.exists() {
                    // Guard: a bare "soffice" shim without .exe on Windows is
                    // still launchable; keep the first hit.
                    return Some(candidate);
                }
            }
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        for root in ["C:\\Program Files", "C:\\Program Files (x86)"] {
            candidates.push(PathBuf::from(format!(r"{root}\LibreOffice\program\soffice.com")));
            candidates.push(PathBuf::from(format!(r"{root}\LibreOffice\program\soffice.exe")));
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            candidates.push(PathBuf::from(local.clone()).join(r"Programs\LibreOffice\program\soffice.com"));
            candidates.push(PathBuf::from(local).join(r"Programs\LibreOffice\program\soffice.exe"));
        }
    }
    #[cfg(target_os = "linux")]
    {
        for p in ["/usr/bin/soffice", "/usr/lib/libreoffice/program/soffice", "/snap/bin/soffice"] {
            candidates.push(PathBuf::from(p));
        }
    }
    candidates.into_iter().find(|p| p.exists())
}

/// `.docx` conversion entry point: LibreOffice first (cross‑platform,
/// deterministic headless); on Windows, if LibreOffice is absent, fall back
/// to automating the user's installed Microsoft Word via COM (decision #37).
/// A present‑but‑failing LibreOffice does *not* fall through — a corrupt
/// document should report LibreOffice's error, not hang in Word.
async fn convert_docx(input: &Path, out_dir: &Path, index: usize) -> AppResult<PathBuf> {
    match convert_docx_libreoffice(input, out_dir, index).await {
        Ok(path) => Ok(path),
        Err(AppError::MissingLibreOffice) => convert_docx_word(input, out_dir, index).await,
        Err(e) => Err(e),
    }
}

async fn convert_docx_libreoffice(input: &Path, out_dir: &Path, index: usize) -> AppResult<PathBuf> {
    let bin = find_libreoffice().ok_or(AppError::MissingLibreOffice)?;

    let lo_out = out_dir.join(format!("lo-{index:03}"));
    let profile = out_dir.join(format!("lo-profile-{index:03}"));
    std::fs::create_dir_all(&lo_out)?;
    std::fs::create_dir_all(&profile)?;

    let profile_arg: OsString = format!("-env:UserInstallation={}", path_to_file_url(&profile)).into();
    let mut cmd = tokio::process::Command::new(&bin);
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .arg(&profile_arg)
        .arg("--headless")
        .arg("--norestore")
        .arg("--convert-to")
        .arg("pdf")
        .arg("--outdir")
        .arg(&lo_out)
        .arg(input);

    let output = tokio::time::timeout(Duration::from_secs(LIBREOFFICE_TIMEOUT_SECS), cmd.output())
        .await
        .map_err(|_| AppError::Conversion {
            path: input.display().to_string(),
            reason: format!("LibreOffice conversion timed out after {LIBREOFFICE_TIMEOUT_SECS}s"),
        })?
        .map_err(|e| AppError::Conversion {
            path: input.display().to_string(),
            reason: format!("failed to launch LibreOffice ({}): {e}", bin.display()),
        })?;

    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "document".to_string());
    let expected = lo_out.join(format!("{stem}.pdf"));
    if expected.exists() {
        return Ok(expected);
    }
    // Fall back to any PDF produced in the outdir.
    if let Ok(entries) = std::fs::read_dir(&lo_out) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("pdf") {
                return Ok(p);
            }
        }
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr.lines().last().unwrap_or("no output").trim().to_string();
    Err(AppError::Conversion {
        path: input.display().to_string(),
        reason: format!("LibreOffice produced no PDF (exit {}): {detail}", output.status),
    })
}

/// Is Microsoft Word COM automation (`Word.Application`) registered?
/// Windows only; always `false` elsewhere.
#[cfg(windows)]
pub async fn word_automation_available() -> bool {
    let script = "if ((Test-Path 'HKLM:\\SOFTWARE\\Classes\\Word.Application\\CLSID') -or \
                  (Test-Path 'HKCU:\\Software\\Classes\\Word.Application\\CLSID')) { 'yes' } else { 'no' }";
    let args = [
        std::ffi::OsString::from("-NoProfile"),
        std::ffi::OsString::from("-NonInteractive"),
        std::ffi::OsString::from("-Command"),
        std::ffi::OsString::from(script),
    ];
    match crate::printer::run_capture("powershell.exe", &args, &[]).await {
        Ok(out) => String::from_utf8_lossy(&out.stdout).trim() == "yes",
        Err(_) => false,
    }
}

#[cfg(not(windows))]
pub async fn word_automation_available() -> bool {
    false
}

#[cfg(windows)]
async fn word_process_ids() -> std::collections::HashSet<u32> {
    let args = [
        std::ffi::OsString::from("-NoProfile"),
        std::ffi::OsString::from("-NonInteractive"),
        std::ffi::OsString::from("-Command"),
        std::ffi::OsString::from(
            "(Get-Process WINWORD -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Id)",
        ),
    ];
    let mut ids = std::collections::HashSet::new();
    if let Ok(out) = crate::printer::run_capture("powershell.exe", &args, &[]).await {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Ok(id) = line.trim().parse::<u32>() {
                ids.insert(id);
            }
        }
    }
    ids
}

/// Kill WINWORD processes that appeared after `before` was taken. Used after
/// a failed/timed‑out export: killing the PowerShell host does not stop the
/// COM server it spawned, which would otherwise linger as a zombie.
#[cfg(windows)]
async fn kill_new_word_processes(before: &std::collections::HashSet<u32>) {
    let after = word_process_ids().await;
    for pid in after.difference(before) {
        let script = format!("Stop-Process -Id {pid} -Force -ErrorAction SilentlyContinue");
        let args = [
            std::ffi::OsString::from("-NoProfile"),
            std::ffi::OsString::from("-NonInteractive"),
            std::ffi::OsString::from("-Command"),
            std::ffi::OsString::from(script),
        ];
        let _ = crate::printer::run_capture("powershell.exe", &args, &[]).await;
    }
}

/// Windows fallback: export via Microsoft Word COM (`ExportAsFixedFormat`,
/// format 17 = wdExportFormatPDF) through a PowerShell host. Paths travel in
/// environment variables, never string‑interpolated into the script.
#[cfg(windows)]
async fn convert_docx_word(input: &Path, out_dir: &Path, index: usize) -> AppResult<PathBuf> {
    let err = |reason: String| AppError::Conversion {
        path: input.display().to_string(),
        reason,
    };
    if !word_automation_available().await {
        return Err(err(
            "LibreOffice was not found and Microsoft Word COM automation is unavailable \
             (Word.Application is not registered). Install LibreOffice or Microsoft Word \
             to print .docx files."
                .to_string(),
        ));
    }

    let before = word_process_ids().await;
    let lo_out = out_dir.join(format!("lo-{index:03}"));
    std::fs::create_dir_all(&lo_out)?;
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "document".to_string());
    let pdf_out = lo_out.join(format!("{stem}.pdf"));
    if pdf_out.exists() {
        let _ = std::fs::remove_file(&pdf_out);
    }

    const WORD_SCRIPT: &str = concat!(
        "$ErrorActionPreference = 'Stop'; ",
        "$word = $null; $doc = $null; ",
        "try { ",
        "$word = New-Object -ComObject Word.Application; ",
        "$word.Visible = $false; ",
        "$word.DisplayAlerts = 0; ",
        "try { $word.AutomationSecurity = 3 } catch {} ",
        "try { $word.Options.UpdateLinksOnOpen = $false } catch {} ",
        "$doc = $word.Documents.Open($env:KP_DOCX, $false, $true, $false); ",
        "$doc.ExportAsFixedFormat($env:KP_PDF_OUT, 17); ",
        "} finally { ",
        "if ($doc -ne $null) { try { $doc.Close($false) } catch {}; ",
        "try { [System.Runtime.InteropServices.Marshal]::ReleaseComObject($doc) | Out-Null } catch {} }; ",
        "if ($word -ne $null) { try { $word.Quit($false) } catch {}; ",
        "try { [System.Runtime.InteropServices.Marshal]::ReleaseComObject($word) | Out-Null } catch {} }; ",
        "[GC]::Collect(); [GC]::WaitForPendingFinalizers() ",
        "}"
    );
    let args = [
        std::ffi::OsString::from("-NoProfile"),
        std::ffi::OsString::from("-NonInteractive"),
        std::ffi::OsString::from("-Command"),
        std::ffi::OsString::from(WORD_SCRIPT),
    ];
    let docx_str = input.display().to_string();
    let pdf_str = pdf_out.display().to_string();
    let envs: [(&str, &str); 2] = [("KP_DOCX", docx_str.as_str()), ("KP_PDF_OUT", pdf_str.as_str())];
    let output_fut = crate::printer::run_capture("powershell.exe", &args, &envs);
    let output = match tokio::time::timeout(Duration::from_secs(WORD_TIMEOUT_SECS), output_fut).await {
        Err(_) => {
            kill_new_word_processes(&before).await;
            return Err(err(format!(
                "Microsoft Word conversion timed out after {WORD_TIMEOUT_SECS}s"
            )));
        }
        Ok(Err(e)) => {
            kill_new_word_processes(&before).await;
            return Err(err(format!("failed to run Microsoft Word automation: {e}")));
        }
        Ok(Ok(out)) => out,
    };

    // A successful export followed by a lingering hidden Word instance is
    // still cleaned up: only processes spawned during this attempt qualify.
    kill_new_word_processes(&before).await;

    if output.status.success() && pdf_out.exists() {
        return Ok(pdf_out);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("no error output");
    // The common cause is Word not being installed/registered at all.
    let hint = if pdf_out.exists() {
        String::new()
    } else {
        " Install LibreOffice or Microsoft Word to print .docx files.".to_string()
    };
    Err(err(format!(
        "Microsoft Word conversion failed (exit {}): {detail}.{hint}",
        output.status
    )))
}

#[cfg(not(windows))]
async fn convert_docx_word(
    _input: &Path,
    _out_dir: &Path,
    _index: usize,
) -> AppResult<PathBuf> {
    Err(AppError::MissingLibreOffice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pdf_pass_through_returns_source_when_valid() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("sample.pdf");
        std::fs::write(&pdf, b"%PDF-1.4 fake body").unwrap();
        let out = convert_to_pdf(&pdf, dir.path(), 0, PageSize::A4).await.unwrap();
        assert_eq!(out, pdf);
    }

    #[tokio::test]
    async fn pdf_with_bad_header_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("broken.pdf");
        std::fs::write(&pdf, b"not a pdf at all").unwrap();
        let err = convert_to_pdf(&pdf, dir.path(), 0, PageSize::A4).await.unwrap_err();
        assert!(matches!(err, AppError::InvalidPdf(_)), "got: {err}");
    }

    #[tokio::test]
    async fn png_becomes_pdf_with_header() {
        let dir = tempfile::tempdir().unwrap();
        let png_path = dir.path().join("tiny.png");
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            16,
            12,
            image::Rgb([200, 30, 30]),
        ));
        img.save(&png_path).unwrap();
        let out = convert_to_pdf(&png_path, dir.path(), 1, PageSize::A4).await.unwrap();
        assert!(out.exists());
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.starts_with(b"%PDF-"), "output missing PDF header: {:?}", &bytes[..bytes.len().min(16)]);
        assert!(bytes.len() > 200, "suspiciously small PDF: {} bytes", bytes.len());
    }

    #[tokio::test]
    async fn missing_file_errors() {
        let dir = tempfile::tempdir().unwrap();
        let ghost = dir.path().join("nope.pdf");
        let err = convert_to_pdf(&ghost, dir.path(), 0, PageSize::Letter).await.unwrap_err();
        assert!(matches!(err, AppError::NotFound(_)), "got: {err}");
    }

    #[test]
    fn sanitize_handles_spaces_and_unicode() {
        let p = Path::new("my résumé (final).png");
        assert_eq!(sanitize_stem(p), "my_r_sum___final_");
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &byte in data {
            crc ^= byte as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    /// Minimal stored (uncompressed) ZIP writer for the test fixture.
    fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        fn u16v(out: &mut Vec<u8>, v: u16) {
            out.extend_from_slice(&v.to_le_bytes());
        }
        fn u32v(out: &mut Vec<u8>, v: u32) {
            out.extend_from_slice(&v.to_le_bytes());
        }
        let mut out = Vec::new();
        let mut central: Vec<u8> = Vec::new();
        for (name, data) in entries {
            let crc = crc32(data);
            let offset = out.len() as u32;
            u32v(&mut out, 0x0403_4B50);
            u16v(&mut out, 20);
            u16v(&mut out, 0);
            u16v(&mut out, 0);
            u16v(&mut out, 0);
            u16v(&mut out, 0);
            u32v(&mut out, crc);
            u32v(&mut out, data.len() as u32);
            u32v(&mut out, data.len() as u32);
            u16v(&mut out, name.len() as u16);
            u16v(&mut out, 0);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);

            u32v(&mut central, 0x0201_4B50);
            u16v(&mut central, 20);
            u16v(&mut central, 20);
            u16v(&mut central, 0);
            u16v(&mut central, 0);
            u16v(&mut central, 0);
            u16v(&mut central, 0);
            u32v(&mut central, crc);
            u32v(&mut central, data.len() as u32);
            u32v(&mut central, data.len() as u32);
            u16v(&mut central, name.len() as u16);
            u16v(&mut central, 0);
            u16v(&mut central, 0);
            u16v(&mut central, 0);
            u16v(&mut central, 0);
            u32v(&mut central, 0);
            u32v(&mut central, offset);
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        u32v(&mut out, 0x0605_4B50);
        u16v(&mut out, 0);
        u16v(&mut out, 0);
        u16v(&mut out, entries.len() as u16);
        u16v(&mut out, entries.len() as u16);
        u32v(&mut out, cd_size);
        u32v(&mut out, cd_offset);
        u16v(&mut out, 0);
        out
    }

    fn minimal_docx() -> Vec<u8> {
        let content_types: &[u8] = br##"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"##;
        let rels: &[u8] = br##"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"##;
        let document: &[u8] = br##"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>KofiPrint Word fallback test</w:t></w:r></w:p><w:sectPr/></w:body></w:document>"##;
        stored_zip(&[
            ("[Content_Types].xml", content_types),
            ("_rels/.rels", rels),
            ("word/document.xml", document),
        ])
    }

    /// Live test of the preferred LibreOffice path. Self‑skips when
    /// LibreOffice is not installed (decision #38).
    #[tokio::test]
    async fn docx_converts_via_libreoffice_when_available() {
        if find_libreoffice().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let docx_path = dir.path().join("sample.docx");
        std::fs::write(&docx_path, minimal_docx()).unwrap();
        let out = convert_to_pdf(&docx_path, dir.path(), 0, PageSize::A4)
            .await
            .expect("LibreOffice should convert the .docx");
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.starts_with(b"%PDF-"), "output missing PDF header");
        assert!(bytes.len() > 200, "suspiciously small PDF: {} bytes", bytes.len());
    }

    /// Live test of the Option B path. Self‑skips when LibreOffice is present
    /// (it stays preferred) or Word COM is unavailable.
    #[cfg(windows)]
    #[tokio::test]
    async fn docx_converts_via_word_fallback_when_libreoffice_absent() {
        if find_libreoffice().is_some() || !word_automation_available().await {
            return;
        }
        let before = word_process_ids().await;
        let dir = tempfile::tempdir().unwrap();
        let docx_path = dir.path().join("sample.docx");
        std::fs::write(&docx_path, minimal_docx()).unwrap();
        let out = convert_to_pdf(&docx_path, dir.path(), 0, PageSize::A4)
            .await
            .expect("Word COM fallback should convert the .docx");
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.starts_with(b"%PDF-"), "output missing PDF header");
        assert!(bytes.len() > 200, "suspiciously small PDF: {} bytes", bytes.len());
        assert_eq!(
            word_process_ids().await,
            before,
            "hidden Word instance must not be left behind"
        );
    }
}
