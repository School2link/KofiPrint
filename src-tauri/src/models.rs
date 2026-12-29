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
    pub fn as_str(&self) -> &'static str {
        match self {
            FileFormat::Pdf => "pdf",
            FileFormat::Docx => "docx",
            FileFormat::Png => "png",
            FileFormat::Jpeg => "jpeg",
        }
    }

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

/// File facts extracted at add‑time for display in the queue.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileMetadata {
    pub file_size_bytes: u64,
    pub page_count: Option<u32>,
    pub page_width_mm: Option<f32>,
    pub page_height_mm: Option<f32>,
    pub image_width_px: Option<u32>,
    pub image_height_px: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorMode {
    #[default]
    AsInPrinter,
    Color,
    Monochrome,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplexMode {
    #[default]
    AsInPrinter,
    Simplex,
    LongEdge,
    ShortEdge,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaperChoice {
    #[default]
    AsInPrinter,
    /// Let the printer pick a tray/paper matching the document size.
    Auto,
    A4,
    Letter,
    Legal,
    A3,
    A5,
    Tabloid,
}

impl PaperChoice {
    pub fn dimensions_mm(&self) -> Option<(f32, f32)> {
        Some(match self {
            PaperChoice::A4 => (210.0, 297.0),
            PaperChoice::Letter => (215.9, 279.4),
            PaperChoice::Legal => (215.9, 355.6),
            PaperChoice::A3 => (297.0, 420.0),
            PaperChoice::A5 => (148.0, 210.0),
            PaperChoice::Tabloid => (279.4, 431.8),
            PaperChoice::AsInPrinter | PaperChoice::Auto => return None,
        })
    }

    /// Canonical name for SumatraPDF (`paper=A4`) / CUPS (`media=A4`).
    pub fn canonical_name(&self) -> Option<&'static str> {
        Some(match self {
            PaperChoice::A4 => "A4",
            PaperChoice::Letter => "Letter",
            PaperChoice::Legal => "Legal",
            PaperChoice::A3 => "A3",
            PaperChoice::A5 => "A5",
            PaperChoice::Tabloid => "Tabloid",
            PaperChoice::AsInPrinter | PaperChoice::Auto => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrientationMode {
    #[default]
    AsInDocument,
    AsInPrinter,
    Portrait,
    Landscape,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScaleMode {
    #[default]
    AsInPrinter,
    Fit,
    Shrink,
    Original,
    Fill,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Collation {
    #[default]
    AsInPrinter,
    ByDocuments,
    ByPages,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OddEven {
    #[default]
    All,
    Odd,
    Even,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutMode {
    #[default]
    Normal,
    NUp,
    Booklet,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BookletBinding {
    #[default]
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverPageMode {
    #[default]
    None,
    Blank,
    Filename,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatermarkPosition {
    #[default]
    Diagonal,
    TopLeft,
    TopCenter,
    TopRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

fn default_watermark_opacity() -> u8 {
    35
}

fn default_watermark_color() -> String {
    "#000000".to_string()
}

fn default_page_number_format() -> String {
    "{page} / {total}".to_string()
}

fn default_page_number_position() -> WatermarkPosition {
    WatermarkPosition::BottomCenter
}

fn default_page_number_start() -> u32 {
    1
}

/// Per‑file (or default) print style. `AsIn*`/`None` fields mean "inherit":
/// another style layer's value, and ultimately the printer's own default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrintStyle {
    #[serde(default)]
    pub copies: Option<u32>,
    #[serde(default)]
    pub collation: Collation,
    #[serde(default)]
    pub color: ColorMode,
    #[serde(default)]
    pub duplex: DuplexMode,
    #[serde(default)]
    pub paper: PaperChoice,
    #[serde(default)]
    pub tray: Option<String>,
    #[serde(default)]
    pub orientation: OrientationMode,
    #[serde(default)]
    pub scale: ScaleMode,
    /// `1,3-5,10-last` syntax; empty = all pages.
    #[serde(default)]
    pub page_range: String,
    #[serde(default)]
    pub odd_even: OddEven,
    #[serde(default)]
    pub reverse_pages: bool,
    #[serde(default)]
    pub skip_repeated_pages: bool,
    #[serde(default)]
    pub remove_blank_pages: bool,
    #[serde(default)]
    pub layout: LayoutMode,
    #[serde(default = "default_two")]
    pub layout_cols: u32,
    #[serde(default = "default_two")]
    pub layout_rows: u32,
    #[serde(default)]
    pub draw_frame_rect: bool,
    #[serde(default)]
    pub page_spacing_pt: Option<f32>,
    #[serde(default)]
    pub booklet_binding: BookletBinding,
    #[serde(default)]
    pub cover_page: CoverPageMode,
    #[serde(default)]
    pub extra_empty_even_page: bool,
    #[serde(default)]
    pub cut_marks: bool,
    #[serde(default)]
    pub watermark_text: String,
    #[serde(default)]
    pub watermark_position: WatermarkPosition,
    #[serde(default = "default_watermark_opacity")]
    pub watermark_opacity: u8,
    #[serde(default = "default_watermark_color")]
    pub watermark_color: String,
    /// Custom page margins (mm) for N-Up / Booklet sheets. `None` = 12.7 mm.
    #[serde(default)]
    pub margin_top_mm: Option<f32>,
    #[serde(default)]
    pub margin_bottom_mm: Option<f32>,
    #[serde(default)]
    pub margin_left_mm: Option<f32>,
    #[serde(default)]
    pub margin_right_mm: Option<f32>,
    /// Distance of the watermark from the page edge (mm). `None` = 8.5 mm.
    #[serde(default)]
    pub watermark_margin_mm: Option<f32>,
    /// Draw automatic page numbers on every output page.
    #[serde(default)]
    pub page_numbers: bool,
    /// Supports `{page}`, `{total}`, `{filename}` placeholders.
    #[serde(default = "default_page_number_format")]
    pub page_number_format: String,
    #[serde(default = "default_page_number_position")]
    pub page_number_position: WatermarkPosition,
    /// Distance of the page number from the page edge (mm). `None` = 8.5 mm.
    #[serde(default)]
    pub page_number_margin_mm: Option<f32>,
    #[serde(default = "default_page_number_start")]
    pub page_number_start: u32,
}

fn default_two() -> u32 {
    2
}

impl Default for PrintStyle {
    fn default() -> Self {
        PrintStyle {
            copies: None,
            collation: Collation::AsInPrinter,
            color: ColorMode::AsInPrinter,
            duplex: DuplexMode::AsInPrinter,
            paper: PaperChoice::AsInPrinter,
            tray: None,
            orientation: OrientationMode::AsInDocument,
            scale: ScaleMode::AsInPrinter,
            page_range: String::new(),
            odd_even: OddEven::All,
            reverse_pages: false,
            skip_repeated_pages: false,
            remove_blank_pages: false,
            layout: LayoutMode::Normal,
            layout_cols: 2,
            layout_rows: 2,
            draw_frame_rect: false,
            page_spacing_pt: None,
            booklet_binding: BookletBinding::Left,
            cover_page: CoverPageMode::None,
            extra_empty_even_page: false,
            cut_marks: false,
            watermark_text: String::new(),
            watermark_position: WatermarkPosition::Diagonal,
            watermark_opacity: 35,
            watermark_color: default_watermark_color(),
            margin_top_mm: None,
            margin_bottom_mm: None,
            margin_left_mm: None,
            margin_right_mm: None,
            watermark_margin_mm: None,
            page_numbers: false,
            page_number_format: default_page_number_format(),
            page_number_position: WatermarkPosition::BottomCenter,
            page_number_margin_mm: None,
            page_number_start: 1,
        }
    }
}

/// Merge a per-job `PrintStyle` over the global `default_style` so that
/// conversion/layout transforms (N-Up, Booklet, watermark, page range, etc.)
/// also inherit from the global default when not overridden per file.
pub fn merge_print_style(overrides: &PrintStyle, defaults: &PrintStyle) -> PrintStyle {
    let use_override_layout = overrides.layout != LayoutMode::Normal;
    let has_override_wm = !overrides.watermark_text.trim().is_empty();
    PrintStyle {
        copies: overrides.copies.or(defaults.copies),
        collation: if overrides.collation != Collation::AsInPrinter {
            overrides.collation
        } else {
            defaults.collation
        },
        color: if overrides.color != ColorMode::AsInPrinter {
            overrides.color
        } else {
            defaults.color
        },
        duplex: if overrides.duplex != DuplexMode::AsInPrinter {
            overrides.duplex
        } else {
            defaults.duplex
        },
        paper: if overrides.paper != PaperChoice::AsInPrinter {
            overrides.paper
        } else {
            defaults.paper
        },
        tray: overrides.tray.clone().or_else(|| defaults.tray.clone()),
        orientation: if overrides.orientation != OrientationMode::AsInDocument {
            overrides.orientation
        } else {
            defaults.orientation
        },
        scale: if overrides.scale != ScaleMode::AsInPrinter {
            overrides.scale
        } else {
            defaults.scale
        },
        page_range: if !overrides.page_range.trim().is_empty() {
            overrides.page_range.clone()
        } else {
            defaults.page_range.clone()
        },
        odd_even: if overrides.odd_even != OddEven::All {
            overrides.odd_even
        } else {
            defaults.odd_even
        },
        reverse_pages: overrides.reverse_pages || defaults.reverse_pages,
        skip_repeated_pages: overrides.skip_repeated_pages || defaults.skip_repeated_pages,
        remove_blank_pages: overrides.remove_blank_pages || defaults.remove_blank_pages,
        layout: if use_override_layout {
            overrides.layout
        } else {
            defaults.layout
        },
        layout_cols: if use_override_layout {
            overrides.layout_cols
        } else {
            defaults.layout_cols
        },
        layout_rows: if use_override_layout {
            overrides.layout_rows
        } else {
            defaults.layout_rows
        },
        draw_frame_rect: overrides.draw_frame_rect || defaults.draw_frame_rect,
        page_spacing_pt: overrides.page_spacing_pt.or(defaults.page_spacing_pt),
        booklet_binding: if use_override_layout {
            overrides.booklet_binding
        } else {
            defaults.booklet_binding
        },
        cover_page: if overrides.cover_page != CoverPageMode::None {
            overrides.cover_page
        } else {
            defaults.cover_page
        },
        extra_empty_even_page: overrides.extra_empty_even_page || defaults.extra_empty_even_page,
        cut_marks: overrides.cut_marks || defaults.cut_marks,
        watermark_text: if has_override_wm {
            overrides.watermark_text.clone()
        } else {
            defaults.watermark_text.clone()
        },
        watermark_position: if has_override_wm {
            overrides.watermark_position
        } else {
            defaults.watermark_position
        },
        watermark_opacity: if has_override_wm {
            overrides.watermark_opacity
        } else {
            defaults.watermark_opacity
        },
        watermark_color: if has_override_wm {
            overrides.watermark_color.clone()
        } else {
            defaults.watermark_color.clone()
        },
        margin_top_mm: overrides.margin_top_mm.or(defaults.margin_top_mm),
        margin_bottom_mm: overrides.margin_bottom_mm.or(defaults.margin_bottom_mm),
        margin_left_mm: overrides.margin_left_mm.or(defaults.margin_left_mm),
        margin_right_mm: overrides.margin_right_mm.or(defaults.margin_right_mm),
        watermark_margin_mm: overrides.watermark_margin_mm.or(defaults.watermark_margin_mm),
        page_numbers: overrides.page_numbers || defaults.page_numbers,
        page_number_format: if overrides.page_numbers
            && !overrides.page_number_format.trim().is_empty()
        {
            overrides.page_number_format.clone()
        } else {
            defaults.page_number_format.clone()
        },
        page_number_position: if overrides.page_numbers {
            overrides.page_number_position
        } else {
            defaults.page_number_position
        },
        page_number_margin_mm: overrides.page_number_margin_mm.or(defaults.page_number_margin_mm),
        page_number_start: if overrides.page_numbers {
            overrides.page_number_start.max(1)
        } else {
            defaults.page_number_start.max(1)
        },
    }
}

/// A style with every dispatch‑relevant field resolved against the defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedPrintStyle {
    pub copies: u32,
    pub collation: Collation,
    pub color: ColorMode,
    pub duplex: DuplexMode,
    pub paper: PaperChoice,
    pub tray: Option<String>,
    pub orientation: OrientationMode,
    pub scale: ScaleMode,
}

pub fn resolve_print_style(overrides: &PrintStyle, defaults: &PrintStyle) -> ResolvedPrintStyle {
    fn pick<T: Copy + PartialEq>(value: T, fallback: T, inherit: T) -> T {
        if value != inherit {
            value
        } else {
            fallback
        }
    }
    ResolvedPrintStyle {
        copies: overrides
            .copies
            .or(defaults.copies)
            .unwrap_or(1)
            .max(1),
        collation: pick(overrides.collation, defaults.collation, Collation::AsInPrinter),
        color: pick(overrides.color, defaults.color, ColorMode::AsInPrinter),
        duplex: pick(overrides.duplex, defaults.duplex, DuplexMode::AsInPrinter),
        paper: pick(overrides.paper, defaults.paper, PaperChoice::AsInPrinter),
        tray: overrides.tray.clone().or_else(|| defaults.tray.clone()),
        orientation: if overrides.orientation != OrientationMode::AsInDocument {
            overrides.orientation
        } else {
            defaults.orientation
        },
        scale: pick(overrides.scale, defaults.scale, ScaleMode::AsInPrinter),
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PostAction {
    #[default]
    None,
    Copy,
    Move,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PostProcessingSettings {
    #[serde(default)]
    pub success: PostAction,
    #[serde(default)]
    pub failure: PostAction,
    #[serde(default)]
    pub target_dir: Option<String>,
    /// Save moved/copied files as `<name>_printed.<ext>`.
    #[serde(default)]
    pub suffix_printed: bool,
}

impl Default for PostProcessingSettings {
    fn default() -> Self {
        PostProcessingSettings {
            success: PostAction::None,
            failure: PostAction::None,
            target_dir: None,
            suffix_printed: false,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MultiPrinterMode {
    #[default]
    Parallel,
    Sequential,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileData {
    pub id: String,
    pub name: String,
    pub printer: Option<String>,
    pub timing: TimingConfig,
    pub default_style: PrintStyle,
    #[serde(default)]
    pub recursive_folders: bool,
    #[serde(default)]
    pub report_page: bool,
    #[serde(default)]
    pub remove_printed_items: bool,
    #[serde(default)]
    pub post_processing: PostProcessingSettings,
    #[serde(default)]
    pub jobs: Vec<PrintJob>,
    #[serde(default)]
    pub priority_order: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfilesStore {
    pub version: u32,
    pub active_profile_id: String,
    #[serde(default)]
    pub multi_printer_mode: MultiPrinterMode,
    pub profiles: Vec<ProfileData>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileSummary {
    pub id: String,
    pub name: String,
    pub printer: Option<String>,
    pub priority_order: usize,
    pub phase: BatchPhase,
    pub is_paused: bool,
    pub queued_count: usize,
    pub completed_count: usize,
    pub total_count: usize,
    pub default_style: PrintStyle,
    pub timing: TimingConfig,
    pub recursive_folders: bool,
    pub report_page: bool,
    pub remove_printed_items: bool,
    pub post_processing: PostProcessingSettings,
}

/// Persisted application settings (the Settings dialog writes these).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSettings {
    pub version: u32,
    pub timing: TimingConfig,
    pub default_style: PrintStyle,
    pub last_printer: Option<String>,
    #[serde(default)]
    pub recursive_folders: bool,
    #[serde(default)]
    pub report_page: bool,
    #[serde(default = "default_true")]
    pub check_for_updates: bool,
    #[serde(default)]
    pub remove_printed_items: bool,
    #[serde(default)]
    pub post_processing: PostProcessingSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        let default_style = PrintStyle {
            copies: Some(1),
            ..Default::default()
        };
        AppSettings {
            version: 1,
            timing: TimingConfig::default(),
            default_style,
            last_printer: None,
            recursive_folders: false,
            report_page: false,
            check_for_updates: true,
            remove_printed_items: false,
            post_processing: PostProcessingSettings::default(),
        }
    }
}

/// Shareable profile package written by Settings → Export profile and read
/// back by Settings → Import profile. Deliberately contains settings only —
/// no file queue/paths — so another user can import it and print their own
/// files with the same settings. Internal saved profiles never use this
/// format; they live in the app profiles folder.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortableProfile {
    pub version: u32,
    pub kind: String,
    pub name: String,
    pub printer: Option<String>,
    pub timing: TimingConfig,
    pub default_style: PrintStyle,
    #[serde(default)]
    pub recursive_folders: bool,
    #[serde(default)]
    pub report_page: bool,
    #[serde(default)]
    pub remove_printed_items: bool,
    #[serde(default)]
    pub post_processing: PostProcessingSettings,
}

impl PortableProfile {
    pub const KIND: &'static str = "kofiprint-profile";

    pub fn from_settings(name: String, printer: Option<String>, settings: &AppSettings) -> Self {
        Self {
            version: 1,
            kind: Self::KIND.to_string(),
            name,
            printer: printer.or_else(|| settings.last_printer.clone()),
            timing: settings.timing.clone(),
            default_style: settings.default_style.clone(),
            recursive_folders: settings.recursive_folders,
            report_page: settings.report_page,
            remove_printed_items: settings.remove_printed_items,
            post_processing: settings.post_processing.clone(),
        }
    }

    /// Materialise as an internal profile with an empty queue.
    pub fn into_profile(self, id: String, priority_order: usize) -> ProfileData {
        ProfileData {
            id,
            name: self.name,
            printer: self.printer,
            timing: self.timing,
            default_style: self.default_style,
            recursive_folders: self.recursive_folders,
            report_page: self.report_page,
            remove_printed_items: self.remove_printed_items,
            post_processing: self.post_processing,
            jobs: Vec::new(),
            priority_order,
        }
    }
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
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub metadata: FileMetadata,
    #[serde(default)]
    pub print_style: PrintStyle,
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
            warning: None,
            metadata: FileMetadata::default(),
            print_style: PrintStyle::default(),
        })
    }

    pub fn path(&self) -> PathBuf {
        PathBuf::from(&self.source_path)
    }
}

/// "Every N pages/copies, wait M seconds" pacing rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelayInterval {
    #[serde(default)]
    pub every: u32,
    #[serde(default)]
    pub delay_secs: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimingConfig {
    pub post_job_delay_secs: u32,
    pub poll_interval_ms: u64,
    pub job_timeout_secs: u64,
    pub continue_on_error: bool,
    /// Wait `delay_secs` after every full `every` pages of a job.
    #[serde(default)]
    pub delay_every_pages: Option<DelayInterval>,
    /// Wait `delay_secs` after every full `every` copies of a job.
    #[serde(default)]
    pub delay_every_copies: Option<DelayInterval>,
}

impl Default for TimingConfig {
    fn default() -> Self {
        TimingConfig {
            post_job_delay_secs: 5,
            poll_interval_ms: 1000,
            job_timeout_secs: 600,
            continue_on_error: true,
            delay_every_pages: None,
            delay_every_copies: None,
        }
    }
}

impl TimingConfig {
    /// Extra cooldown for a job with `pages` pages and `copies` copies.
    /// Each complete block of `every` pages/copies adds its interval delay.
    pub fn interval_delay_secs(&self, pages: u32, copies: u32) -> u32 {
        let mut extra = 0u32;
        if let Some(rule) = &self.delay_every_pages {
            if rule.every > 0 && pages >= rule.every {
                extra = extra.saturating_add((pages / rule.every).saturating_mul(rule.delay_secs));
            }
        }
        if let Some(rule) = &self.delay_every_copies {
            if rule.every > 0 && copies >= rule.every {
                extra = extra.saturating_add((copies / rule.every).saturating_mul(rule.delay_secs));
            }
        }
        extra
    }
}

/// One batch run's immutable settings, sent by the UI at Start.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartConfig {
    pub printer: String,
    pub timing: TimingConfig,
    pub page_size: PageSize,
    /// Global default style every job's overrides resolve against.
    #[serde(default)]
    pub default_style: PrintStyle,
    #[serde(default)]
    pub report_page: bool,
    #[serde(default)]
    pub remove_printed_items: bool,
    #[serde(default)]
    pub post_processing: PostProcessingSettings,
    /// (job_id, delay) pairs from the per-row inputs; `None` delay = inherit.
    #[serde(default)]
    pub per_job_delays: Vec<(String, Option<u32>)>,
    /// (job_id, style) overrides from the per-row style editors.
    #[serde(default)]
    pub per_job_styles: Vec<(String, PrintStyle)>,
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
    #[serde(default)]
    pub profile_id: String,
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
    #[serde(default)]
    pub profile_id: String,
    pub jobs: Vec<PrintJob>,
    pub phase: BatchPhase,
    pub is_paused: bool,
}

impl Default for BatchState {
    fn default() -> Self {
        BatchState {
            profile_id: "default".to_string(),
            jobs: Vec::new(),
            phase: BatchPhase::Idle,
            is_paused: false,
        }
    }
}

impl BatchState {
    pub fn snapshot(&self, current_job_id: Option<String>, remaining: Option<u32>, message: Option<String>) -> ProgressEvent {
        ProgressEvent {
            profile_id: self.profile_id.clone(),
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
    ResetBatch,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrinterInfo {
    pub name: String,
    pub is_default: bool,
    pub status: String,
}

/// What the selected printer can actually do. Empty lists mean "unknown"
/// (capability query failed) — the UI then leaves every option enabled.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PrinterCapabilities {
    pub printer: String,
    /// Lowercase tokens: "simplex", "long-edge", "short-edge".
    pub duplex: Vec<String>,
    /// Lowercase tokens: "color", "monochrome".
    pub color_modes: Vec<String>,
    /// Lowercase paper names: "a4", "letter", …
    pub paper_sizes: Vec<String>,
    pub trays: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddResult {
    pub snapshot: ProgressEvent,
    pub rejected: Vec<String>,
}
