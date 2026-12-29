import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open, save } from "@tauri-apps/plugin-dialog";
import { readText } from "@tauri-apps/plugin-clipboard-manager";

// --- Types mirroring src-tauri/src/models.rs -------------------------------
type JobStatus =
  | "queued"
  | "converting"
  | "spooling"
  | "waiting_cooldown"
  | "completed"
  | "failed"
  | "cancelled";

type ColorMode = "as_in_printer" | "color" | "monochrome";
type DuplexMode = "as_in_printer" | "simplex" | "long_edge" | "short_edge";
type PaperChoice =
  | "as_in_printer"
  | "auto"
  | "a4"
  | "letter"
  | "legal"
  | "a3"
  | "a5"
  | "tabloid";
type OrientationMode = "as_in_document" | "as_in_printer" | "portrait" | "landscape";
type ScaleMode = "as_in_printer" | "fit" | "shrink" | "original" | "fill";
type Collation = "as_in_printer" | "by_documents" | "by_pages";
type OddEven = "all" | "odd" | "even";
type LayoutMode = "normal" | "n_up" | "booklet";
type BookletBinding = "left" | "right";
type CoverPageMode = "none" | "blank" | "filename";
type WatermarkPosition =
  | "diagonal"
  | "top_left"
  | "top_center"
  | "top_right"
  | "bottom_left"
  | "bottom_center"
  | "bottom_right";
type PostAction = "none" | "copy" | "move" | "delete";

interface PrintStyle {
  copies: number | null;
  collation: Collation;
  color: ColorMode;
  duplex: DuplexMode;
  paper: PaperChoice;
  tray: string | null;
  orientation: OrientationMode;
  scale: ScaleMode;
  page_range: string;
  odd_even: OddEven;
  reverse_pages: boolean;
  skip_repeated_pages: boolean;
  remove_blank_pages: boolean;
  layout: LayoutMode;
  layout_cols: number;
  layout_rows: number;
  draw_frame_rect: boolean;
  page_spacing_pt: number | null;
  booklet_binding: BookletBinding;
  cover_page: CoverPageMode;
  extra_empty_even_page: boolean;
  cut_marks: boolean;
  watermark_text: string;
  watermark_position: WatermarkPosition;
  watermark_opacity: number;
  watermark_color: string;
  margin_top_mm: number | null;
  margin_bottom_mm: number | null;
  margin_left_mm: number | null;
  margin_right_mm: number | null;
  watermark_margin_mm: number | null;
  page_numbers: boolean;
  page_number_format: string;
  page_number_position: WatermarkPosition;
  page_number_margin_mm: number | null;
  page_number_start: number;
}

interface PostProcessingSettings {
  success: PostAction;
  failure: PostAction;
  target_dir: string | null;
  suffix_printed: boolean;
}

interface DelayInterval {
  every: number;
  delay_secs: number;
}

interface TimingConfig {
  post_job_delay_secs: number;
  poll_interval_ms: number;
  job_timeout_secs: number;
  continue_on_error: boolean;
  delay_every_pages: DelayInterval | null;
  delay_every_copies: DelayInterval | null;
}

interface AppSettings {
  version: number;
  timing: TimingConfig;
  default_style: PrintStyle;
  last_printer: string | null;
  recursive_folders: boolean;
  report_page: boolean;
  check_for_updates: boolean;
  remove_printed_items: boolean;
  post_processing: PostProcessingSettings;
}

interface FileMetadata {
  file_size_bytes: number;
  page_count: number | null;
  page_width_mm: number | null;
  page_height_mm: number | null;
  image_width_px: number | null;
  image_height_px: number | null;
}

interface PrintJob {
  id: string;
  source_path: string;
  file_name: string;
  format: string;
  status: JobStatus;
  per_job_delay_secs: number | null;
  spool_job_id: string | null;
  error: string | null;
  warning: string | null;
  metadata: FileMetadata;
  print_style: PrintStyle;
}

interface ProgressEvent {
  profile_id: string;
  jobs: PrintJob[];
  phase: "idle" | "running" | "done" | "cancelled";
  is_paused: boolean;
  current_job_id: string | null;
  completed: number;
  total: number;
  remaining_cooldown_secs: number | null;
  message: string | null;
}

type MultiPrinterMode = "parallel" | "sequential";

interface ProfileSummary {
  id: string;
  name: string;
  printer: string | null;
  priority_order: number;
  phase: "idle" | "running" | "done" | "cancelled";
  is_paused: boolean;
  queued_count: number;
  completed_count: number;
  total_count: number;
  default_style: PrintStyle;
  timing: TimingConfig;
  recursive_folders: boolean;
  report_page: boolean;
  remove_printed_items: boolean;
  post_processing: PostProcessingSettings;
}

interface ProfilesOverview {
  profiles: ProfileSummary[];
  active_profile_id: string;
  multi_printer_mode: MultiPrinterMode;
}

interface AddResult {
  snapshot: ProgressEvent;
  rejected: string[];
}

interface PrinterInfo {
  name: string;
  is_default: boolean;
  status: string;
}

interface PrinterCapabilities {
  printer: string;
  duplex: string[];
  color_modes: string[];
  paper_sizes: string[];
  trays: string[];
}

// --- Element refs ------------------------------------------------------------
const $ = <T extends HTMLElement>(id: string): T => {
  const el = document.getElementById(id);
  if (!el) throw new Error(`missing element #${id}`);
  return el as T;
};

const printerSelect = $<HTMLSelectElement>("printerSelect");
const refreshPrintersBtn = $<HTMLButtonElement>("refreshPrintersBtn");
const delayInput = $<HTMLInputElement>("delayInput");
const copiesInput = $<HTMLInputElement>("copiesInput");
const continueCheckbox = $<HTMLInputElement>("continueCheckbox");
const settingsBtn = $<HTMLButtonElement>("settingsBtn");
const warningsEl = $<HTMLDivElement>("warnings");
const noticeEl = $<HTMLDivElement>("notice");
const dropzoneEl = $<HTMLDivElement>("dropzone");
const addFilesBtn = $<HTMLButtonElement>("addFilesBtn");
const addFolderBtn = $<HTMLButtonElement>("addFolderBtn");
const pasteBtn = $<HTMLButtonElement>("pasteBtn");
const importListBtn = $<HTMLButtonElement>("importListBtn");
const exportListBtn = $<HTMLButtonElement>("exportListBtn");
const recursiveCheckbox = $<HTMLInputElement>("recursiveCheckbox");
const clearBtn = $<HTMLButtonElement>("clearBtn");
const bulkBar = $<HTMLDivElement>("bulkBar");
const bulkText = $<HTMLSpanElement>("bulkText");
const bulkStyleBtn = $<HTMLButtonElement>("bulkStyleBtn");
const bulkCopiesInput = $<HTMLInputElement>("bulkCopiesInput");
const bulkCopiesBtn = $<HTMLButtonElement>("bulkCopiesBtn");
const bulkMoveUpBtn = $<HTMLButtonElement>("bulkMoveUpBtn");
const bulkMoveDownBtn = $<HTMLButtonElement>("bulkMoveDownBtn");
const bulkRemoveBtn = $<HTMLButtonElement>("bulkRemoveBtn");
const bulkClearBtn = $<HTMLButtonElement>("bulkClearBtn");
const queueBody = $<HTMLTableSectionElement>("queueBody");
const queueEmptyEl = $<HTMLParagraphElement>("queueEmpty");
const startBtn = $<HTMLButtonElement>("startBtn");
const pauseBtn = $<HTMLButtonElement>("pauseBtn");
const skipBtn = $<HTMLButtonElement>("skipBtn");
const cancelBtn = $<HTMLButtonElement>("cancelBtn");
const resetBtn = $<HTMLButtonElement>("resetBtn");
const exportReportBtn = $<HTMLButtonElement>("exportReportBtn");
const updateBanner = $<HTMLDivElement>("updateBanner");
const updateText = $<HTMLSpanElement>("updateText");
const updateOpenBtn = $<HTMLButtonElement>("updateOpenBtn");
const updateDismissBtn = $<HTMLButtonElement>("updateDismissBtn");
const confirmModal = $<HTMLDivElement>("confirmModal");
const confirmModalClose = $<HTMLButtonElement>("confirmModalClose");
const confirmCancelBtn = $<HTMLButtonElement>("confirmCancelBtn");
const confirmOkBtn = $<HTMLButtonElement>("confirmOkBtn");
const profileTabs = $<HTMLDivElement>("profileTabs");
const newProfileBtn = $<HTMLButtonElement>("newProfileBtn");
const renameProfileBtn = $<HTMLButtonElement>("renameProfileBtn");
const deleteProfileBtn = $<HTMLButtonElement>("deleteProfileBtn");
const viewSavedProfilesBtn = $<HTMLButtonElement>("viewSavedProfilesBtn");
const savedProfilesModal = $<HTMLDivElement>("savedProfilesModal");
const savedProfilesClose = $<HTMLButtonElement>("savedProfilesClose");
const savedProfilesDone = $<HTMLButtonElement>("savedProfilesDone");
const savedProfileSearch = $<HTMLInputElement>("savedProfileSearch");
const savedProfilesList = $<HTMLDivElement>("savedProfilesList");
const savedProfilesLocation = $<HTMLParagraphElement>("savedProfilesLocation");
const orchestrateBtn = $<HTMLButtonElement>("orchestrateBtn");
const profilesModal = $<HTMLDivElement>("profilesModal");
const profilesModalClose = $<HTMLButtonElement>("profilesModalClose");
const profilesModalCancel = $<HTMLButtonElement>("profilesModalCancel");
const multiPrinterModeSelect = $<HTMLSelectElement>("multiPrinterModeSelect");
const profilesOrderBody = $<HTMLTableSectionElement>("profilesOrderBody");
const startAllProfilesBtn = $<HTMLButtonElement>("startAllProfilesBtn");
let profileNameTargetId: string | null = null;
const addFilesNewProfileBtn = $<HTMLButtonElement>("addFilesNewProfileBtn");
const copySettingsBtn = $<HTMLButtonElement>("copySettingsBtn");
const copySettingsModal = $<HTMLDivElement>("copySettingsModal");
const copySettingsClose = $<HTMLButtonElement>("copySettingsClose");
const copySettingsCancel = $<HTMLButtonElement>("copySettingsCancel");
const copySettingsApply = $<HTMLButtonElement>("copySettingsApply");
const copySourceSelect = $<HTMLSelectElement>("copySourceSelect");
const copyTargetSelect = $<HTMLSelectElement>("copyTargetSelect");
const bulkStatusSelect = $<HTMLSelectElement>("bulkStatusSelect");
const bulkStatusBtn = $<HTMLButtonElement>("bulkStatusBtn");
const setPagesEvery = $<HTMLInputElement>("setPagesEvery");
const setPagesDelay = $<HTMLInputElement>("setPagesDelay");
const setCopiesEvery = $<HTMLInputElement>("setCopiesEvery");
const setCopiesDelay = $<HTMLInputElement>("setCopiesDelay");
const profilesLocationNote = $<HTMLParagraphElement>("profilesLocationNote");
const confirmModalTitle = $<HTMLHeadingElement>("confirmModalTitle");
const confirmModalText = $<HTMLParagraphElement>("confirmModalText");
const profileNameModal = $<HTMLDivElement>("profileNameModal");
const profileNameModalTitle = $<HTMLHeadingElement>("profileNameModalTitle");
const profileNameClose = $<HTMLButtonElement>("profileNameClose");
const profileNameInput = $<HTMLInputElement>("profileNameInput");
const profileCopySource = $<HTMLSelectElement>("profileCopySource");
const profileNameCancel = $<HTMLButtonElement>("profileNameCancel");
const profileNameSave = $<HTMLButtonElement>("profileNameSave");
const progressTrack = $<HTMLDivElement>("progressTrack");
const progressFill = $<HTMLDivElement>("progressFill");
const progressText = $<HTMLParagraphElement>("progressText");
const messageText = $<HTMLParagraphElement>("messageText");
const styleModal = $<HTMLDivElement>("styleModal");
const styleModalTitle = $<HTMLHeadingElement>("styleModalTitle");
const styleModalClose = $<HTMLButtonElement>("styleModalClose");
const styleFormContainer = $<HTMLDivElement>("styleFormContainer");
const styleSummaryEl = $<HTMLParagraphElement>("styleSummary");
const styleCapsNote = $<HTMLParagraphElement>("styleCapsNote");
const styleCancelBtn = $<HTMLButtonElement>("styleCancelBtn");
const styleSaveBtn = $<HTMLButtonElement>("styleSaveBtn");
const settingsModal = $<HTMLDivElement>("settingsModal");
const settingsClose = $<HTMLButtonElement>("settingsClose");
const settingsStyleContainer = $<HTMLDivElement>("settingsStyleContainer");
const setDelay = $<HTMLInputElement>("setDelay");
const setPoll = $<HTMLInputElement>("setPoll");
const setTimeoutInput = $<HTMLInputElement>("setTimeout");
const setContinue = $<HTMLInputElement>("setContinue");
const setRecursive = $<HTMLInputElement>("setRecursive");
const setReport = $<HTMLInputElement>("setReport");
const setRemovePrinted = $<HTMLInputElement>("setRemovePrinted");
const setCheckUpdates = $<HTMLInputElement>("setCheckUpdates");
const checkUpdatesBtn = $<HTMLButtonElement>("checkUpdatesBtn");
const appVersionLabel = $<HTMLSpanElement>("appVersionLabel");
const setPostSuccess = $<HTMLSelectElement>("setPostSuccess");
const setPostFailure = $<HTMLSelectElement>("setPostFailure");
const setPostTarget = $<HTMLInputElement>("setPostTarget");
const setPostTargetBtn = $<HTMLButtonElement>("setPostTargetBtn");
const setPostSuffix = $<HTMLInputElement>("setPostSuffix");
const settingsExportBtn = $<HTMLButtonElement>("settingsExportBtn");
const settingsImportBtn = $<HTMLButtonElement>("settingsImportBtn");
const settingsResetBtn = $<HTMLButtonElement>("settingsResetBtn");
const settingsCancelBtn = $<HTMLButtonElement>("settingsCancelBtn");
const settingsSaveBtn = $<HTMLButtonElement>("settingsSaveBtn");

// --- State -------------------------------------------------------------------
let snapshot: ProgressEvent | null = null;
let settings: AppSettings = defaultSettings();
let capabilities: PrinterCapabilities | null = null;
const delayOverrides = new Map<string, number | null>();
const styleOverrides = new Map<string, PrintStyle>();
const selectedIds = new Set<string>();
let anchorId: string | null = null;
let editorJobIds: string[] = [];
let editorForm: StyleForm | null = null;
let settingsForm: StyleForm | null = null;
let modalSettings: AppSettings = defaultSettings();
let sortBy: string | null = null;
let sortAscending = true;
let latestReleaseUrl: string | null = null;
let profilesOverview: ProfilesOverview | null = null;
let profileNameMode: "create" | "rename" = "create";

const clone = <T,>(value: T): T => JSON.parse(JSON.stringify(value)) as T;

function defaultStyle(): PrintStyle {
  return {
    copies: null,
    collation: "as_in_printer",
    color: "as_in_printer",
    duplex: "as_in_printer",
    paper: "as_in_printer",
    tray: null,
    orientation: "as_in_document",
    scale: "as_in_printer",
    page_range: "",
    odd_even: "all",
    reverse_pages: false,
    skip_repeated_pages: false,
    remove_blank_pages: false,
    layout: "normal",
    layout_cols: 2,
    layout_rows: 2,
    draw_frame_rect: false,
    page_spacing_pt: null,
    booklet_binding: "left",
    cover_page: "none",
    extra_empty_even_page: false,
    cut_marks: false,
    watermark_text: "",
    watermark_position: "diagonal",
    watermark_opacity: 35,
    watermark_color: "#000000",
    margin_top_mm: null,
    margin_bottom_mm: null,
    margin_left_mm: null,
    margin_right_mm: null,
    watermark_margin_mm: null,
    page_numbers: false,
    page_number_format: "{page} / {total}",
    page_number_position: "bottom_center",
    page_number_margin_mm: null,
    page_number_start: 1,
  };
}

function defaultSettings(): AppSettings {
  return {
    version: 1,
    timing: {
      post_job_delay_secs: 5,
      poll_interval_ms: 1000,
      job_timeout_secs: 600,
      continue_on_error: true,
      delay_every_pages: null,
      delay_every_copies: null,
    },
    default_style: { ...defaultStyle(), copies: 1 },
    last_printer: null,
    recursive_folders: false,
    report_page: false,
    check_for_updates: true,
    remove_printed_items: false,
    post_processing: {
      success: "none",
      failure: "none",
      target_dir: null,
      suffix_printed: false,
    },
  };
}

const STATUS_LABELS: Record<JobStatus, string> = {
  queued: "Queued",
  converting: "Converting",
  spooling: "Spooling",
  waiting_cooldown: "Cooling down",
  completed: "Completed",
  failed: "Failed",
  cancelled: "Cancelled",
};

const DUPLEX_LABELS: Record<string, string> = {
  simplex: "Single-sided",
  long_edge: "Duplex (long edge)",
  short_edge: "Duplex (short edge)",
};
const COLOR_LABELS: Record<string, string> = {
  color: "Colour",
  monochrome: "B&W",
};
const PAPER_LABELS: Record<string, string> = {
  auto: "Paper: auto",
  a4: "A4",
  letter: "Letter",
  legal: "Legal",
  a3: "A3",
  a5: "A5",
  tabloid: "Tabloid",
};
const SCALE_LABELS: Record<string, string> = {
  fit: "Fit to page",
  shrink: "Shrink to fit",
  original: "Actual size",
  fill: "Fill page",
};

function showNotice(text: string | null): void {
  if (text) {
    noticeEl.textContent = text;
    noticeEl.hidden = false;
  } else {
    noticeEl.hidden = true;
    noticeEl.textContent = "";
  }
}

function showWarnings(warnings: string[]): void {
  if (warnings.length === 0) {
    warningsEl.hidden = true;
    warningsEl.replaceChildren();
    return;
  }
  const list = document.createElement("ul");
  for (const warning of warnings) {
    const item = document.createElement("li");
    item.textContent = warning;
    list.appendChild(item);
  }
  warningsEl.replaceChildren(list);
  warningsEl.hidden = false;
}

function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

// --- Confirmation dialog -----------------------------------------------------
let confirmResolver: ((ok: boolean) => void) | null = null;

function confirmAction(title: string, text: string, okLabel: string, danger = true): Promise<boolean> {
  confirmModalTitle.textContent = title;
  confirmModalText.textContent = text;
  confirmOkBtn.textContent = okLabel;
  confirmOkBtn.className = danger ? "danger" : "primary";
  confirmModal.hidden = false;
  return new Promise<boolean>((resolve) => {
    confirmResolver = resolve;
  });
}

function answerConfirm(ok: boolean): void {
  confirmModal.hidden = true;
  const resolver = confirmResolver;
  confirmResolver = null;
  resolver?.(ok);
}

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function orientationOf(job: PrintJob): string | null {
  const m = job.metadata;
  if (m.page_width_mm !== null && m.page_height_mm !== null) {
    return m.page_width_mm > m.page_height_mm ? "Landscape" : "Portrait";
  }
  if (m.image_width_px !== null && m.image_height_px !== null) {
    return m.image_width_px > m.image_height_px ? "Landscape" : "Portrait";
  }
  return null;
}

/** Human summary of the effective style for display (not backend resolution). */
function summarizeStyle(style: PrintStyle, fallback: PrintStyle): string {
  const tokens: string[] = [];
  const copies = style.copies ?? fallback.copies ?? 1;
  if (copies > 1) {
    tokens.push(`${copies} copies`);
    const collation = style.collation !== "as_in_printer" ? style.collation : fallback.collation;
    if (collation === "by_pages") tokens.push("collated by page");
    else if (collation === "by_documents") tokens.push("collated by document");
  }
  const duplex = style.duplex !== "as_in_printer" ? style.duplex : fallback.duplex;
  if (duplex !== "as_in_printer") tokens.push(DUPLEX_LABELS[duplex] ?? duplex);
  const color = style.color !== "as_in_printer" ? style.color : fallback.color;
  if (color !== "as_in_printer") tokens.push(COLOR_LABELS[color] ?? color);
  const paper = style.paper !== "as_in_printer" ? style.paper : fallback.paper;
  if (paper !== "as_in_printer") tokens.push(PAPER_LABELS[paper] ?? paper);
  const tray = style.tray ?? fallback.tray;
  if (tray) tokens.push(`Tray: ${tray}`);
  const orientation =
    style.orientation !== "as_in_document" ? style.orientation : fallback.orientation;
  if (orientation === "portrait" || orientation === "landscape") {
    tokens.push(orientation === "portrait" ? "Portrait" : "Landscape");
  }
  const scale = style.scale !== "as_in_printer" ? style.scale : fallback.scale;
  if (scale !== "as_in_printer") tokens.push(SCALE_LABELS[scale] ?? scale);
  if (style.page_range.trim()) tokens.push(`pp. ${style.page_range.trim()}`);
  if (style.odd_even !== "all") tokens.push(style.odd_even === "odd" ? "Odd pages" : "Even pages");
  if (style.reverse_pages || fallback.reverse_pages) tokens.push("Reverse order");
  if (style.remove_blank_pages || fallback.remove_blank_pages) tokens.push("Skip blank pages");
  const effLayout = style.layout !== "normal" ? style.layout : fallback.layout;
  const effCols = style.layout !== "normal" ? style.layout_cols : fallback.layout_cols;
  const effRows = style.layout !== "normal" ? style.layout_rows : fallback.layout_rows;
  if (effLayout === "booklet") tokens.push("Booklet");
  else if (effLayout === "n_up") tokens.push(`${effCols}×${effRows} per sheet`);
  if (style.draw_frame_rect || fallback.draw_frame_rect) tokens.push("Page border");
  if (style.extra_empty_even_page || fallback.extra_empty_even_page) tokens.push("Even duplex pad");
  if (style.cut_marks || fallback.cut_marks) tokens.push("Cut marks");
  const effWm = style.watermark_text.trim() || fallback.watermark_text.trim();
  if (effWm) tokens.push(`Watermark: "${effWm}"`);
  const marginVals = [
    style.margin_top_mm ?? fallback.margin_top_mm,
    style.margin_bottom_mm ?? fallback.margin_bottom_mm,
    style.margin_left_mm ?? fallback.margin_left_mm,
    style.margin_right_mm ?? fallback.margin_right_mm,
  ];
  if (marginVals.some((v) => v !== null && v !== undefined)) tokens.push("Custom margins");
  if (style.page_numbers || fallback.page_numbers) {
    const fmt = (style.page_numbers ? style.page_number_format : fallback.page_number_format) || "{page}";
    tokens.push(`Page numbers: ${fmt}`);
  }
  const effCover = style.cover_page !== "none" ? style.cover_page : fallback.cover_page;
  if (effCover === "blank") tokens.push("Blank cover");
  else if (effCover === "filename") tokens.push("Filename cover");
  return tokens.length > 0 ? tokens.join(" · ") : "Default style";
}

function jobStyle(job: PrintJob): PrintStyle {
  return styleOverrides.get(job.id) ?? job.print_style;
}

function unsupportedNotes(style: PrintStyle): string[] {
  if (!capabilities) return [];
  const notes: string[] = [];
  const check = (label: string, token: string, supported: string[]) => {
    if (supported.length > 0 && !supported.includes(token)) {
      notes.push(`${label} is not supported by "${capabilities?.printer}" — the printer default will be used`);
    }
  };
  if (style.duplex === "long_edge") check("Duplex (long edge)", "long-edge", capabilities.duplex);
  if (style.duplex === "short_edge") check("Duplex (short edge)", "short-edge", capabilities.duplex);
  if (style.duplex === "simplex") check("Single-sided", "simplex", capabilities.duplex);
  if (style.color !== "as_in_printer") check(style.color === "color" ? "Colour" : "B&W", style.color, capabilities.color_modes);
  if (style.paper !== "as_in_printer" && style.paper !== "auto") {
    check(`Paper ${PAPER_LABELS[style.paper] ?? style.paper}`, style.paper, capabilities.paper_sizes);
  }
  if (style.tray && capabilities.trays.length > 0 && !capabilities.trays.includes(style.tray)) {
    check(`Tray ${style.tray}`, style.tray, capabilities.trays);
  }
  return notes;
}

// --- Print style form builder -------------------------------------------------
interface StyleForm {
  read: () => PrintStyle;
  refreshCaps: (caps: PrinterCapabilities | null) => void;
}

function createStyleForm(
  container: HTMLElement,
  initial: PrintStyle,
  caps: PrinterCapabilities | null,
  onChange: () => void,
): StyleForm {
  container.replaceChildren();
  // Fields are grouped under labelled sub-sections; `section()` switches
  // the grid that the make* helpers below append to.
  let activeGrid: HTMLDivElement = document.createElement("div");
  const section = (title: string): void => {
    const heading = document.createElement("h3");
    heading.className = "style-section-title";
    heading.textContent = title;
    container.appendChild(heading);
    activeGrid = document.createElement("div");
    activeGrid.className = "form-grid";
    container.appendChild(activeGrid);
  };
  section("Copies & collation");
  let layoutSectionGrid: HTMLDivElement = activeGrid;

  const makeSelect = (
    label: string,
    options: Array<[string, string]>,
    value: string,
  ): HTMLSelectElement => {
    const wrap = document.createElement("label");
    wrap.className = "field";
    const span = document.createElement("span");
    span.textContent = label;
    const select = document.createElement("select");
    for (const [v, text] of options) {
      const option = document.createElement("option");
      option.value = v;
      option.textContent = text;
      select.appendChild(option);
    }
    select.value = value;
    wrap.append(span, select);
    activeGrid.appendChild(wrap);
    return select;
  };

  const makeNumber = (
    label: string,
    value: string,
    placeholder: string,
    min: string,
  ): HTMLInputElement => {
    const wrap = document.createElement("label");
    wrap.className = "field";
    const span = document.createElement("span");
    span.textContent = label;
    const input = document.createElement("input");
    input.type = "number";
    input.min = min;
    input.placeholder = placeholder;
    input.value = value;
    wrap.append(span, input);
    activeGrid.appendChild(wrap);
    return input;
  };

  const makeText = (label: string, value: string, placeholder: string): HTMLInputElement => {
    const wrap = document.createElement("label");
    wrap.className = "field";
    const span = document.createElement("span");
    span.textContent = label;
    const input = document.createElement("input");
    input.type = "text";
    input.placeholder = placeholder;
    input.value = value;
    wrap.append(span, input);
    activeGrid.appendChild(wrap);
    return input;
  };

  const makeCheckbox = (label: string, checked: boolean): HTMLInputElement => {
    const wrap = document.createElement("label");
    wrap.className = "field checkbox inline";
    const input = document.createElement("input");
    input.type = "checkbox";
    input.checked = checked;
    const span = document.createElement("span");
    span.textContent = label;
    wrap.append(input, span);
    activeGrid.appendChild(wrap);
    return input;
  };

  const makeColor = (label: string, value: string): HTMLInputElement => {
    const wrap = document.createElement("label");
    wrap.className = "field";
    const span = document.createElement("span");
    span.textContent = label;
    const input = document.createElement("input");
    input.type = "color";
    input.value = /^#[0-9a-f]{6}$/i.test(value) ? value : "#000000";
    wrap.append(span, input);
    activeGrid.appendChild(wrap);
    return input;
  };

  const copiesInput = makeNumber("Copies (blank = inherit)", initial.copies?.toString() ?? "", "Inherit", "1");
  const collationSel = makeSelect(
    "Collation",
    [
      ["as_in_printer", "As in printer"],
      ["by_documents", "By documents (all copies of doc 1, then doc 2…)"],
      ["by_pages", "By pages (page 1 of every copy, then page 2…)"],
    ],
    initial.collation,
  );
  section("Paper, colour & trays");
  const colorSel = makeSelect(
    "Colour",
    [
      ["as_in_printer", "As in printer"],
      ["color", "Colour"],
      ["monochrome", "Black & white"],
    ],
    initial.color,
  );
  section("Sides, orientation & scaling");
  const duplexSel = makeSelect(
    "Sides",
    [
      ["as_in_printer", "As in printer"],
      ["simplex", "Single-sided"],
      ["long_edge", "Double-sided (long-edge binding)"],
      ["short_edge", "Double-sided (short-edge binding)"],
    ],
    initial.duplex,
  );
  const paperSel = makeSelect(
    "Paper size",
    [
      ["as_in_printer", "As in printer"],
      ["auto", "Auto (match document)"],
      ["a4", "A4"],
      ["letter", "Letter"],
      ["legal", "Legal"],
      ["a3", "A3"],
      ["a5", "A5"],
      ["tabloid", "Tabloid"],
    ],
    initial.paper,
  );
  const traySel = makeSelect("Paper tray", [["", "As in printer"]], initial.tray ?? "");
  let traySelectEl: HTMLSelectElement = traySel;
  const orientationSel = makeSelect(
    "Orientation",
    [
      ["as_in_document", "As in document"],
      ["as_in_printer", "As in printer"],
      ["portrait", "Portrait"],
      ["landscape", "Landscape"],
    ],
    initial.orientation,
  );
  const scaleSel = makeSelect(
    "Scaling",
    [
      ["as_in_printer", "As in printer"],
      ["fit", "Fit to page"],
      ["shrink", "Shrink if larger"],
      ["original", "Actual size"],
      ["fill", "Fill page"],
    ],
    initial.scale,
  );
  section("Pages & order");
  const rangeInput = makeText("Page range", initial.page_range, "All pages (e.g. 1,3-5,last)");
  const oddEvenSel = makeSelect(
    "Pages",
    [
      ["all", "All pages"],
      ["odd", "Odd pages only"],
      ["even", "Even pages only"],
    ],
    initial.odd_even,
  );
  const reverseCb = makeCheckbox("Reverse page order", initial.reverse_pages);
  const skipRepeatedCb = makeCheckbox("Skip repeated pages", initial.skip_repeated_pages);
  const removeBlankCb = makeCheckbox("Skip blank pages", initial.remove_blank_pages);
  const extraEvenCb = makeCheckbox("Pad odd pages for duplex", initial.extra_empty_even_page);
  section("Layout & margins");
  layoutSectionGrid = activeGrid;
  const cutMarksCb = makeCheckbox("Print corner cut marks", initial.cut_marks);
  const layoutSel = makeSelect(
    "Layout",
    [
      ["normal", "Normal (1 page per sheet)"],
      ["n_up", "Multiple pages per sheet"],
      ["booklet", "Booklet"],
    ],
    initial.layout,
  );

  // N-up grid fields
  const layoutWrap = document.createElement("div");
  layoutWrap.className = "form-grid layout-fields";
  activeGrid.appendChild(layoutWrap);
  const subField = (parent: HTMLElement, label: string, control: HTMLElement): void => {
    const wrap = document.createElement("label");
    wrap.className = "field";
    const span = document.createElement("span");
    span.textContent = label;
    wrap.append(span, control);
    parent.appendChild(wrap);
  };
  const presetSel = document.createElement("select");
  for (const [v, t] of [
    ["custom", "Custom grid"],
    ["2x1", "2 pages per sheet (2×1)"],
    ["2x2", "4 pages per sheet (2×2)"],
    ["3x2", "6 pages per sheet (3×2)"],
    ["3x3", "9 pages per sheet (3×3)"],
    ["4x4", "16 pages per sheet (4×4)"],
  ] as Array<[string, string]>) {
    const opt = document.createElement("option");
    opt.value = v;
    opt.textContent = t;
    presetSel.appendChild(opt);
  }
  const initialPreset = `${initial.layout_cols}x${initial.layout_rows}`;
  presetSel.value = ["2x1", "2x2", "3x2", "3x3", "4x4"].includes(initialPreset) ? initialPreset : "custom";
  subField(layoutWrap, "N-Up preset", presetSel);

  const colsInput = document.createElement("input");
  colsInput.type = "number";
  colsInput.min = "1";
  colsInput.max = "8";
  colsInput.value = String(initial.layout_cols);
  subField(layoutWrap, "Pages across", colsInput);
  const rowsInput = document.createElement("input");
  rowsInput.type = "number";
  rowsInput.min = "1";
  rowsInput.max = "8";
  rowsInput.value = String(initial.layout_rows);
  subField(layoutWrap, "Pages down", rowsInput);
  presetSel.addEventListener("change", () => {
    if (presetSel.value !== "custom") {
      const [c, r] = presetSel.value.split("x");
      colsInput.value = c;
      rowsInput.value = r;
      onChange();
    }
  });
  const syncPreset = (): void => {
    const key = `${colsInput.value}x${rowsInput.value}`;
    presetSel.value = ["2x1", "2x2", "3x2", "3x3", "4x4"].includes(key) ? key : "custom";
  };
  colsInput.addEventListener("input", syncPreset);
  rowsInput.addEventListener("input", syncPreset);

  const spacingInput = document.createElement("input");
  spacingInput.type = "number";
  spacingInput.min = "0";
  spacingInput.max = "72";
  spacingInput.placeholder = "12";
  spacingInput.value = initial.page_spacing_pt !== null ? String(initial.page_spacing_pt) : "";
  subField(layoutWrap, "Page spacing (pt)", spacingInput);

  const frameRectCb = document.createElement("input");
  frameRectCb.type = "checkbox";
  frameRectCb.checked = initial.draw_frame_rect;
  {
    const wrap = document.createElement("label");
    wrap.className = "field checkbox inline";
    const span = document.createElement("span");
    span.textContent = "Draw border around pages";
    wrap.append(frameRectCb, span);
    layoutWrap.appendChild(wrap);
  }

  const bindingSel = document.createElement("select");
  for (const [v, t] of [
    ["left", "Left binding"],
    ["right", "Right binding"],
  ] as Array<[string, string]>) {
    const option = document.createElement("option");
    option.value = v;
    option.textContent = t;
    bindingSel.appendChild(option);
  }
  bindingSel.value = initial.booklet_binding;
  subField(layoutWrap, "Booklet binding", bindingSel);

  const coverSel = makeSelect(
    "Cover page",
    [
      ["none", "None"],
      ["blank", "Blank sheet before each document"],
      ["filename", "Filename slip sheet before each document"],
    ],
    initial.cover_page,
  );
  section("Overlays — watermark & page numbers");
  const watermarkInput = makeText(
    "Watermark / stamp",
    initial.watermark_text,
    "Optional (e.g. DRAFT or {page}/{total})",
  );
  watermarkInput.title =
    "Long text wraps to fit at edge positions. Diagonal watermarks shrink to fit the page.";
  const watermarkPosSel = makeSelect(
    "Watermark position",
    [
      ["diagonal", "Center diagonal"],
      ["top_left", "Top left"],
      ["top_center", "Top center"],
      ["top_right", "Top right"],
      ["bottom_left", "Bottom left"],
      ["bottom_center", "Bottom center"],
      ["bottom_right", "Bottom right"],
    ],
    initial.watermark_position,
  );
  const watermarkOpacityInput = makeNumber(
    "Watermark opacity (%)",
    String(initial.watermark_opacity ?? 35),
    "35",
    "10",
  );
  watermarkOpacityInput.max = "100";
  const watermarkColorInput = makeColor("Watermark colour", initial.watermark_color);
  const marginTopInput = makeNumber(
    "Top margin (mm, blank = 12.7)",
    initial.margin_top_mm !== null && initial.margin_top_mm !== undefined ? String(initial.margin_top_mm) : "",
    "12.7",
    "0",
  );
  const marginBottomInput = makeNumber(
    "Bottom margin (mm, blank = 12.7)",
    initial.margin_bottom_mm !== null && initial.margin_bottom_mm !== undefined ? String(initial.margin_bottom_mm) : "",
    "12.7",
    "0",
  );
  const marginLeftInput = makeNumber(
    "Left margin (mm, blank = 12.7)",
    initial.margin_left_mm !== null && initial.margin_left_mm !== undefined ? String(initial.margin_left_mm) : "",
    "12.7",
    "0",
  );
  const marginRightInput = makeNumber(
    "Right margin (mm, blank = 12.7)",
    initial.margin_right_mm !== null && initial.margin_right_mm !== undefined ? String(initial.margin_right_mm) : "",
    "12.7",
    "0",
  );
  const marginPresetSel = makeSelect(
    "Margin preset",
    [
      ["normal", "Normal margins (12.7 mm)"],
      ["narrow", "Narrow margins (6.35 mm)"],
      ["none", "No margins"],
      ["custom", "Custom margins"],
    ],
    "normal",
  );
  const marginValues = [
    marginTopInput,
    marginBottomInput,
    marginLeftInput,
    marginRightInput,
  ];
  const syncMarginPreset = (): void => {
    const values = marginValues.map((input) => input.value.trim());
    if (values.every((value) => value === "")) {
      marginPresetSel.value = "normal";
    } else if (values.every((value) => Number.parseFloat(value) === 0)) {
      marginPresetSel.value = "none";
    } else if (values.every((value) => Number.parseFloat(value) === 6.35)) {
      marginPresetSel.value = "narrow";
    } else {
      marginPresetSel.value = "custom";
    }
    // The four mm inputs are only needed for a custom preset; the chosen
    // preset values stay in the (hidden) inputs either way.
    const showCustom = marginPresetSel.value === "custom";
    for (const input of marginValues) {
      input.closest(".field")?.classList.toggle("caps-hidden", !showCustom);
    }
  };
  syncMarginPreset();
  marginPresetSel.addEventListener("change", () => {
    const preset = marginPresetSel.value;
    for (const input of marginValues) {
      input.value =
        preset === "normal" ? "" : preset === "narrow" ? "6.35" : preset === "none" ? "0" : input.value;
    }
    syncMarginPreset();
    onChange();
  });
  for (const input of marginValues) {
    input.addEventListener("input", syncMarginPreset);
  }
  // Margin controls visually belong to Layout & margins (created after the
  // overlay fields in code, so move their wrappers into that section grid).
  marginPresetSel.title =
    "Normal = 12.7 mm (unchanged pass-through), Narrow = 6.35 mm, None = 0 mm (borderless; your printer may still enforce its own minimum margin).";
  {
    const presetWrap = marginPresetSel.closest(".field");
    if (presetWrap) layoutSectionGrid.appendChild(presetWrap);
    for (const input of marginValues) {
      const wrap = input.closest(".field");
      if (wrap) layoutSectionGrid.appendChild(wrap);
    }
  }
  const wmMarginInput = makeNumber(
    "Watermark margin from edge (mm, blank = 8.5)",
    initial.watermark_margin_mm !== null && initial.watermark_margin_mm !== undefined
      ? String(initial.watermark_margin_mm)
      : "",
    "8.5",
    "0",
  );
  const pageNumbersCb = makeCheckbox("Add automatic page numbers", initial.page_numbers);
  const pageNumberFormatInput = makeText(
    "Page number format",
    initial.page_number_format ?? "{page} / {total}",
    "e.g. Page {page} of {total}",
  );
  const pageNumberPosSel = makeSelect(
    "Page number position",
    [
      ["bottom_center", "Bottom center"],
      ["bottom_left", "Bottom left"],
      ["bottom_right", "Bottom right"],
      ["top_left", "Top left"],
      ["top_center", "Top center"],
      ["top_right", "Top right"],
    ],
    initial.page_number_position ?? "bottom_center",
  );
  const pageNumberMarginInput = makeNumber(
    "Page number margin from edge (mm, blank = 8.5)",
    initial.page_number_margin_mm !== null && initial.page_number_margin_mm !== undefined
      ? String(initial.page_number_margin_mm)
      : "",
    "8.5",
    "0",
  );
  const pageNumberStartInput = makeNumber(
    "Start page number at",
    String(initial.page_number_start ?? 1),
    "1",
    "1",
  );

  const updateLayoutVisibility = (): void => {
    layoutWrap.hidden = layoutSel.value !== "n_up" && layoutSel.value !== "booklet";
    presetSel.closest(".field")?.classList.toggle("caps-hidden", layoutSel.value === "booklet");
    colsInput.closest(".field")?.classList.toggle("caps-hidden", layoutSel.value === "booklet");
    rowsInput.closest(".field")?.classList.toggle("caps-hidden", layoutSel.value === "booklet");
    bindingSel.closest(".field")?.classList.toggle("caps-hidden", layoutSel.value !== "booklet");
    // Margin preset is always visible (easy Normal/Narrow/None choice);
    // its mm inputs show only for Custom — see syncMarginPreset.
    syncMarginPreset();
  };
  layoutSel.addEventListener("change", updateLayoutVisibility);
  updateLayoutVisibility();

  const disableUnsupported = (
    select: HTMLSelectElement,
    tokenOf: (value: string) => string | null,
    supported: string[],
  ): void => {
    if (supported.length === 0) return;
    for (const option of Array.from(select.options)) {
      if (option.value === select.value) {
        option.disabled = false;
        continue;
      }
      const token = tokenOf(option.value);
      option.disabled = token !== null && !supported.includes(token);
    }
  };

  const refreshCaps = (current: PrinterCapabilities | null): void => {
    // Rebuild tray options from capabilities (keep current selection).
    const currentTray = traySelectEl.value;
    const fresh = document.createElement("select");
    fresh.setAttribute("aria-label", "Paper tray");
    const noneOpt = document.createElement("option");
    noneOpt.value = "";
    noneOpt.textContent = "As in printer";
    fresh.appendChild(noneOpt);
    for (const tray of current?.trays ?? []) {
      const option = document.createElement("option");
      option.value = tray;
      option.textContent = tray;
      fresh.appendChild(option);
    }
    if (currentTray && !(current?.trays ?? []).includes(currentTray)) {
      const option = document.createElement("option");
      option.value = currentTray;
      option.textContent = `${currentTray} (not on this printer)`;
      option.disabled = true;
      fresh.appendChild(option);
    }
    fresh.value = currentTray;
    fresh.addEventListener("input", onChange);
    fresh.addEventListener("change", onChange);
    traySelectEl.replaceWith(fresh);
    traySelectEl = fresh;
    disableUnsupported(
      duplexSel,
      (v) =>
        v === "simplex"
          ? "simplex"
          : v === "long_edge"
            ? "long-edge"
            : v === "short_edge"
              ? "short-edge"
              : null,
      current?.duplex ?? [],
    );
    disableUnsupported(colorSel, (v) => (v === "as_in_printer" ? null : v), current?.color_modes ?? []);
    disableUnsupported(paperSel, (v) => (v === "as_in_printer" || v === "auto" ? null : v), current?.paper_sizes ?? []);
  };
  refreshCaps(caps);

  container.addEventListener("input", onChange);
  container.addEventListener("change", onChange);

  const parseOptionalFloat = (input: HTMLInputElement, min: number, max: number): number | null => {
    const raw = input.value.trim();
    if (raw === "") return null;
    const value = Number.parseFloat(raw);
    if (Number.isNaN(value)) return null;
    return Math.min(max, Math.max(min, value));
  };

  const read = (): PrintStyle => {
    const trayValue = traySelectEl.value;
    const copiesRaw = copiesInput.value.trim();
    const copies = copiesRaw === "" ? null : Math.max(1, Number.parseInt(copiesRaw, 10) || 1);
    const cols = Math.min(8, Math.max(1, Number.parseInt(colsInput.value, 10) || 2));
    const rows = Math.min(8, Math.max(1, Number.parseInt(rowsInput.value, 10) || 2));
    const spacingRaw = spacingInput.value.trim();
    const page_spacing_pt =
      spacingRaw === "" ? null : Math.min(72, Math.max(0, Number.parseFloat(spacingRaw) || 12));
    const watermark_opacity = Math.min(
      100,
      Math.max(10, Number.parseInt(watermarkOpacityInput.value, 10) || 35),
    );
    return {
      copies,
      collation: collationSel.value as Collation,
      color: colorSel.value as ColorMode,
      duplex: duplexSel.value as DuplexMode,
      paper: paperSel.value as PaperChoice,
      tray: trayValue === "" ? null : trayValue,
      orientation: orientationSel.value as OrientationMode,
      scale: scaleSel.value as ScaleMode,
      page_range: rangeInput.value.trim(),
      odd_even: oddEvenSel.value as OddEven,
      reverse_pages: reverseCb.checked,
      skip_repeated_pages: skipRepeatedCb.checked,
      remove_blank_pages: removeBlankCb.checked,
      layout: layoutSel.value as LayoutMode,
      layout_cols: cols,
      layout_rows: rows,
      draw_frame_rect: frameRectCb.checked,
      page_spacing_pt,
      booklet_binding: bindingSel.value as BookletBinding,
      cover_page: coverSel.value as CoverPageMode,
      extra_empty_even_page: extraEvenCb.checked,
      cut_marks: cutMarksCb.checked,
      watermark_text: watermarkInput.value,
      watermark_position: watermarkPosSel.value as WatermarkPosition,
      watermark_opacity,
      watermark_color: watermarkColorInput.value,
      margin_top_mm: parseOptionalFloat(marginTopInput, 0, 100),
      margin_bottom_mm: parseOptionalFloat(marginBottomInput, 0, 100),
      margin_left_mm: parseOptionalFloat(marginLeftInput, 0, 100),
      margin_right_mm: parseOptionalFloat(marginRightInput, 0, 100),
      watermark_margin_mm: parseOptionalFloat(wmMarginInput, 0, 100),
      page_numbers: pageNumbersCb.checked,
      page_number_format: pageNumberFormatInput.value.trim() || "{page} / {total}",
      page_number_position: pageNumberPosSel.value as WatermarkPosition,
      page_number_margin_mm: parseOptionalFloat(pageNumberMarginInput, 0, 100),
      page_number_start: Math.max(1, Number.parseInt(pageNumberStartInput.value, 10) || 1),
    };
  };

  return { read, refreshCaps };
}

// --- Printer / environment -----------------------------------------------------
async function refreshPrinters(): Promise<void> {
  refreshPrintersBtn.disabled = true;
  try {
    const printers = await invoke<PrinterInfo[]>("list_printers");
    const previous = printerSelect.value;
    printerSelect.replaceChildren();
    if (printers.length === 0) {
      const option = document.createElement("option");
      option.value = "";
      option.textContent = "No printers found";
      printerSelect.appendChild(option);
    }
    let defaultName: string | null = null;
    for (const printer of printers) {
      const option = document.createElement("option");
      option.value = printer.name;
      option.textContent = printer.is_default ? `${printer.name} (default)` : printer.name;
      option.title = `${printer.name} — ${printer.status}`;
      printerSelect.appendChild(option);
      if (printer.is_default) defaultName = printer.name;
    }
    const remembered = settings.last_printer;
    if (previous && printers.some((p) => p.name === previous)) {
      printerSelect.value = previous;
    } else if (remembered && printers.some((p) => p.name === remembered)) {
      printerSelect.value = remembered;
    } else if (defaultName) {
      printerSelect.value = defaultName;
    }
    showNotice(null);
    await refreshCapabilities();
  } catch (err) {
    showNotice(`Could not list printers: ${errorMessage(err)}`);
  } finally {
    refreshPrintersBtn.disabled = snapshot?.phase === "running";
  }
}

async function refreshCapabilities(): Promise<void> {
  const name = printerSelect.value;
  if (!name) {
    capabilities = null;
    return;
  }
  try {
    capabilities = await invoke<PrinterCapabilities>("get_printer_capabilities", { printer: name });
  } catch {
    capabilities = null;
  }
  editorForm?.refreshCaps(capabilities);
  settingsForm?.refreshCaps(capabilities);
}

async function loadWarnings(): Promise<void> {
  try {
    showWarnings(await invoke<string[]>("get_environment_warnings"));
  } catch {
    // Advisory only.
  }
}

// --- Settings ------------------------------------------------------------------
function applySettingsToTopbar(): void {
  delayInput.value = String(settings.timing.post_job_delay_secs);
  copiesInput.value = String(settings.default_style.copies ?? 1);
  continueCheckbox.checked = settings.timing.continue_on_error;
  recursiveCheckbox.checked = settings.recursive_folders;
}

function syncTopbarInto(settingsObj: AppSettings): AppSettings {
  const copy = clone(settingsObj);
  copy.timing.post_job_delay_secs = Math.max(0, Number.parseInt(delayInput.value, 10) || 0);
  copy.timing.continue_on_error = continueCheckbox.checked;
  copy.default_style.copies = Math.max(1, Number.parseInt(copiesInput.value, 10) || 1);
  copy.recursive_folders = recursiveCheckbox.checked;
  if (printerSelect.value) copy.last_printer = printerSelect.value;
  return copy;
}

function populateSettingsModal(): void {
  setDelay.value = String(modalSettings.timing.post_job_delay_secs);
  setPoll.value = String(modalSettings.timing.poll_interval_ms);
  setTimeoutInput.value = String(modalSettings.timing.job_timeout_secs);
  const pageRule = modalSettings.timing.delay_every_pages;
  setPagesEvery.value = pageRule ? String(pageRule.every) : "";
  setPagesDelay.value = pageRule ? String(pageRule.delay_secs) : "";
  const copyRule = modalSettings.timing.delay_every_copies;
  setCopiesEvery.value = copyRule ? String(copyRule.every) : "";
  setCopiesDelay.value = copyRule ? String(copyRule.delay_secs) : "";
  setContinue.checked = modalSettings.timing.continue_on_error;
  setRecursive.checked = modalSettings.recursive_folders;
  setReport.checked = modalSettings.report_page;
  setRemovePrinted.checked = modalSettings.remove_printed_items;
  setCheckUpdates.checked = modalSettings.check_for_updates;
  setPostSuccess.value = modalSettings.post_processing.success;
  setPostFailure.value = modalSettings.post_processing.failure;
  setPostTarget.value = modalSettings.post_processing.target_dir ?? "";
  setPostSuffix.checked = modalSettings.post_processing.suffix_printed;
  settingsForm = createStyleForm(settingsStyleContainer, clone(modalSettings.default_style), capabilities, () => {});
}

function gatherModalSettings(): AppSettings {
  const gathered = clone(modalSettings);
  gathered.timing.post_job_delay_secs = Math.max(0, Number.parseInt(setDelay.value, 10) || 0);
  gathered.timing.poll_interval_ms = Math.max(100, Number.parseInt(setPoll.value, 10) || 1000);
  gathered.timing.job_timeout_secs = Math.max(30, Number.parseInt(setTimeoutInput.value, 10) || 600);
  gathered.timing.continue_on_error = setContinue.checked;
  const readInterval = (everyInput: HTMLInputElement, delayInput: HTMLInputElement): DelayInterval | null => {
    const ev = Number.parseInt(everyInput.value, 10);
    const dl = Number.parseInt(delayInput.value, 10);
    if (everyInput.value.trim() === "" || delayInput.value.trim() === "") return null;
    if (Number.isNaN(ev) || Number.isNaN(dl) || ev < 1 || dl < 0) return null;
    return { every: ev, delay_secs: dl };
  };
  gathered.timing.delay_every_pages = readInterval(setPagesEvery, setPagesDelay);
  gathered.timing.delay_every_copies = readInterval(setCopiesEvery, setCopiesDelay);
  gathered.recursive_folders = setRecursive.checked;
  gathered.report_page = setReport.checked;
  gathered.remove_printed_items = setRemovePrinted.checked;
  gathered.check_for_updates = setCheckUpdates.checked;
  gathered.post_processing = {
    success: setPostSuccess.value as PostAction,
    failure: setPostFailure.value as PostAction,
    target_dir: setPostTarget.value.trim() === "" ? null : setPostTarget.value.trim(),
    suffix_printed: setPostSuffix.checked,
  };
  if (settingsForm) {
    gathered.default_style = settingsForm.read();
    if (gathered.default_style.copies === null) gathered.default_style.copies = 1;
  }
  if (printerSelect.value) gathered.last_printer = printerSelect.value;
  return gathered;
}

async function openSettings(): Promise<void> {
  modalSettings = syncTopbarInto(settings);
  populateSettingsModal();
  settingsModal.hidden = false;
  void refreshCapabilities();
  void invoke<string>("get_profiles_location")
    .then((path) => {
      profilesLocationNote.textContent = `Profiles are saved automatically to: ${path}`;
      savedProfilesLocation.textContent = `Saved in the app profiles folder: ${path}`;
    })
    .catch(() => {
      profilesLocationNote.textContent = "Profiles are saved automatically in the app's profiles folder.";
      savedProfilesLocation.textContent =
        "Saved automatically in the app's profiles folder.";
    });
}

// --- Style editor (per-file / bulk) --------------------------------------------
function openStyleEditor(ids: string[]): void {
  if (!snapshot || ids.length === 0) return;
  const jobs = snapshot.jobs.filter((j) => ids.includes(j.id));
  if (jobs.length === 0) return;
  editorJobIds = ids;
  const first = jobs[0];
  const initial = clone(jobStyle(first));
  styleModalTitle.textContent =
    ids.length === 1 ? `Print style — ${first.file_name}` : `Print style — ${ids.length} files`;
  const updateSummary = (): void => {
    if (!editorForm) return;
    const style = editorForm.read();
    styleSummaryEl.textContent = `Effective: ${summarizeStyle(style, settings.default_style)}`;
    const notes = unsupportedNotes(style);
    styleCapsNote.hidden = notes.length === 0;
    styleCapsNote.textContent = notes.join(". ");
  };
  editorForm = createStyleForm(styleFormContainer, initial, capabilities, updateSummary);
  updateSummary();
  styleModal.hidden = false;
  void refreshCapabilities().then(() => editorForm?.refreshCaps(capabilities));
}

function closeStyleEditor(): void {
  styleModal.hidden = true;
  editorForm = null;
  editorJobIds = [];
}

// --- Rendering ------------------------------------------------------------------
function render(next: ProgressEvent): void {
  snapshot = next;
  // Prune selection to jobs that still exist.
  const existing = new Set(next.jobs.map((j) => j.id));
  for (const id of Array.from(selectedIds)) {
    if (!existing.has(id)) selectedIds.delete(id);
  }
  if (anchorId !== null && !existing.has(anchorId)) anchorId = null;

  const running = next.phase === "running";
  const paused = running && next.is_paused;
  const queueEditable = !running || paused;
  startBtn.disabled = running || next.total === 0;
  pauseBtn.disabled = !running;
  pauseBtn.textContent = next.is_paused ? "Resume" : "Pause";
  skipBtn.disabled = !running || next.remaining_cooldown_secs === null;
  cancelBtn.disabled = !running;
  resetBtn.disabled = next.total === 0 || (running && !next.is_paused);
  exportReportBtn.disabled = running || next.total === 0;

  printerSelect.disabled = running;
  refreshPrintersBtn.disabled = running;
  delayInput.disabled = running;
  copiesInput.disabled = running;
  continueCheckbox.disabled = running;
  recursiveCheckbox.disabled = !queueEditable;
  addFilesBtn.disabled = !queueEditable;
  addFolderBtn.disabled = !queueEditable;
  pasteBtn.disabled = !queueEditable;
  importListBtn.disabled = !queueEditable;
  clearBtn.disabled = !queueEditable || next.total === 0;

  const pct = next.total === 0 ? 0 : Math.round((next.completed / next.total) * 100);
  progressFill.style.width = `${pct}%`;
  progressTrack.setAttribute("aria-valuenow", String(pct));
  progressText.textContent = `${next.completed}/${next.total}`;

  if (next.message) {
    messageText.textContent = next.message;
  } else if (running) {
    messageText.textContent = next.is_paused ? "Paused" : "Running…";
  } else if (next.phase === "done") {
    messageText.textContent = "Batch finished";
  } else if (next.phase === "cancelled") {
    messageText.textContent = "Batch cancelled";
  } else {
    messageText.textContent = "";
  }

  renderQueue(next);
  refreshSelectionUI();
  updateBrandMark();
}

/** Animate the header mark while any profile is printing (not paused). */
function updateBrandMark(): void {
  const activeId = profilesOverview?.active_profile_id;
  const here = snapshot?.phase === "running" && !snapshot.is_paused;
  const elsewhere =
    profilesOverview?.profiles.some((p) => p.id !== activeId && p.phase === "running" && !p.is_paused) ?? false;
  document.getElementById("brandMark")?.classList.toggle("printing", here || elsewhere);
}

function refreshSelectionUI(): void {
  const running = snapshot?.phase === "running";
  const paused = Boolean(running && snapshot?.is_paused);
  const count = selectedIds.size;
  const hasSelectedQueued =
    snapshot?.jobs.some((j) => selectedIds.has(j.id) && j.status === "queued") ?? false;
  bulkBar.hidden = count === 0;
  bulkText.textContent = `${count} selected`;
  const bulkEditable = count > 0 && (!running || (paused && hasSelectedQueued));
  const statusEditable = count > 0 && (!running || paused);
  bulkStyleBtn.disabled = !bulkEditable;
  bulkMoveUpBtn.disabled = !bulkEditable;
  bulkMoveDownBtn.disabled = !bulkEditable;
  bulkRemoveBtn.disabled = !bulkEditable;
  bulkStatusBtn.disabled = !statusEditable;
  bulkStatusSelect.disabled = !statusEditable;
  bulkClearBtn.disabled = count === 0;
  for (const row of Array.from(queueBody.querySelectorAll<HTMLTableRowElement>("tr[data-job-id]"))) {
    const id = row.dataset.jobId ?? "";
    row.classList.toggle("selected", selectedIds.has(id));
    const box = row.querySelector<HTMLInputElement>("input.row-select");
    if (box) box.checked = selectedIds.has(id);
  }
}

function toggleSelection(id: string, index: number, evt: MouseEvent): void {
  if (!snapshot) return;
  if (evt.shiftKey && anchorId !== null) {
    const anchorIndex = snapshot.jobs.findIndex((j) => j.id === anchorId);
    if (anchorIndex >= 0) {
      const [lo, hi] = anchorIndex < index ? [anchorIndex, index] : [index, anchorIndex];
      selectedIds.clear();
      for (let i = lo; i <= hi; i++) selectedIds.add(snapshot.jobs[i].id);
      refreshSelectionUI();
      return;
    }
  }
  if (evt.ctrlKey || evt.metaKey) {
    if (selectedIds.has(id)) selectedIds.delete(id);
    else selectedIds.add(id);
  } else if (evt.shiftKey) {
    selectedIds.add(id);
  } else {
    selectedIds.clear();
    selectedIds.add(id);
  }
  anchorId = id;
  refreshSelectionUI();
}

async function openJob(id: string): Promise<void> {
  try {
    await invoke("open_job", { id });
  } catch (err) {
    showNotice(`Could not open file: ${errorMessage(err)}`);
  }
}

function renderQueue(state: ProgressEvent): void {
  const running = state.phase === "running";
  const paused = running && state.is_paused;
  queueBody.replaceChildren();
  queueEmptyEl.hidden = state.jobs.length > 0;

  state.jobs.forEach((job, index) => {
    const canEditStyle = !running || (paused && job.status === "queued");
    const canSelect = !running || paused;
    const row = document.createElement("tr");
    row.dataset.jobId = job.id;
    row.addEventListener("click", (evt) => {
      if ((evt.target as HTMLElement).closest("button, input, select, textarea, a")) return;
      toggleSelection(job.id, index, evt);
    });

    // Selection checkbox
    const selectCell = document.createElement("td");
    const box = document.createElement("input");
    box.type = "checkbox";
    box.className = "row-select";
    box.checked = selectedIds.has(job.id);
    box.disabled = !canSelect;
    box.setAttribute("aria-label", `Select ${job.file_name}`);
    box.addEventListener("change", () => {
      if (box.checked) selectedIds.add(job.id);
      else selectedIds.delete(job.id);
      anchorId = job.id;
      refreshSelectionUI();
    });
    selectCell.appendChild(box);
    row.appendChild(selectCell);

    const orderCell = document.createElement("td");
    orderCell.textContent = String(index + 1);
    row.appendChild(orderCell);

    // Filename + metadata subtext
    const nameCell = document.createElement("td");
    const nameBtn = document.createElement("button");
    nameBtn.type = "button";
    nameBtn.className = "file-open";
    nameBtn.textContent = job.file_name;
    nameBtn.title = `Open ${job.source_path} with the default app`;
    nameBtn.addEventListener("click", () => void openJob(job.id));
    nameCell.appendChild(nameBtn);

    const metaParts: string[] = [formatSize(job.metadata.file_size_bytes)];
    const orient = orientationOf(job);
    if (orient) metaParts.push(orient);
    if (job.metadata.image_width_px && job.metadata.image_height_px) {
      metaParts.push(`${job.metadata.image_width_px}×${job.metadata.image_height_px}px`);
    }
    const metaEl = document.createElement("div");
    metaEl.className = "file-meta";
    metaEl.textContent = metaParts.join(" · ");
    nameCell.appendChild(metaEl);

    if (job.error) {
      const errorEl = document.createElement("div");
      errorEl.className = "file-error";
      errorEl.textContent = job.error;
      nameCell.appendChild(errorEl);
    }
    if (job.warning) {
      const warnEl = document.createElement("div");
      warnEl.className = "file-warning";
      warnEl.textContent = job.warning;
      nameCell.appendChild(warnEl);
    }
    row.appendChild(nameCell);

    // Format / pages — never show a bogus "0 pp"; unknown stays "—".
    const formatCell = document.createElement("td");
    const pages = job.metadata.page_count;
    formatCell.textContent =
      job.format === "pdf" || job.format === "docx"
        ? `${job.format.toUpperCase()} · ${pages !== null && pages > 0 ? pages : "—"} pp`
        : job.format.toUpperCase();
    if (pages === null || pages === 0) {
      formatCell.title = "Page count could not be read for this file";
    }
    row.appendChild(formatCell);

    // Copies
    const copiesCell = document.createElement("td");
    const copiesField = document.createElement("input");
    copiesField.type = "number";
    copiesField.min = "1";
    copiesField.step = "1";
    copiesField.className = "copies-field";
    copiesField.disabled = !canEditStyle;
    copiesField.setAttribute("aria-label", `Copies for ${job.file_name}`);
    copiesField.value = String(
      jobStyle(job).copies ?? settings.default_style.copies ?? 1,
    );
    copiesField.addEventListener("change", () => {
      const copies = Math.max(1, Number.parseInt(copiesField.value, 10) || 1);
      const style = clone(jobStyle(job));
      style.copies = copies;
      styleOverrides.set(job.id, style);
      if (running && paused) {
        void invoke<ProgressEvent>("update_job_styles", {
          updates: [[job.id, clone(style)]],
        })
          .then((next) => render(next))
          .catch((err) => showNotice(errorMessage(err)));
      } else if (snapshot) {
        render(snapshot);
      }
    });
    copiesCell.appendChild(copiesField);
    row.appendChild(copiesCell);

    // Print style summary
    const styleCell = document.createElement("td");
    styleCell.className = "style-summary-cell";
    styleCell.textContent = summarizeStyle(jobStyle(job), settings.default_style);
    row.appendChild(styleCell);

    // Delay override
    const delayCell = document.createElement("td");
    const delayField = document.createElement("input");
    delayField.type = "number";
    delayField.min = "0";
    delayField.step = "1";
    delayField.placeholder = "inherit";
    delayField.disabled = !canEditStyle;
    delayField.setAttribute("aria-label", `Delay override for ${job.file_name} in seconds`);
    const currentDelay = delayOverrides.has(job.id)
      ? delayOverrides.get(job.id)
      : job.per_job_delay_secs;
    if (currentDelay !== null && currentDelay !== undefined) {
      delayField.value = String(currentDelay);
    }
    delayField.addEventListener("change", () => {
      const raw = delayField.value.trim();
      const parsed = raw === "" ? null : Number.parseInt(raw, 10);
      const val = parsed === null || Number.isNaN(parsed) ? null : Math.max(0, parsed);
      delayOverrides.set(job.id, val);
      if (!running || (paused && job.status === "queued")) {
        void invoke("update_job_delay", { id: job.id, delay: val }).catch((err) =>
          showNotice(errorMessage(err)),
        );
      }
    });
    delayCell.appendChild(delayField);
    row.appendChild(delayCell);

    // Status badge
    const statusCell = document.createElement("td");
    const badge = document.createElement("span");
    badge.className = `badge ${job.status}`;
    let label = STATUS_LABELS[job.status];
    if (
      job.id === state.current_job_id &&
      state.remaining_cooldown_secs !== null &&
      job.status === "waiting_cooldown"
    ) {
      label = `${state.remaining_cooldown_secs}s remaining…`;
    }
    badge.textContent = label;
    statusCell.appendChild(badge);
    row.appendChild(statusCell);

    // Actions
    const actionsCell = document.createElement("td");
    const actions = document.createElement("span");
    actions.className = "row-actions";
    const mkBtn = (text: string, label: string, disabled: boolean, onclick: () => void, danger = false): HTMLButtonElement => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = danger ? "small danger-ghost" : "small";
      btn.textContent = text;
      btn.disabled = disabled;
      btn.setAttribute("aria-label", label);
      btn.addEventListener("click", onclick);
      return btn;
    };
    actions.append(
      mkBtn("Open", `Open ${job.file_name} with the default app`, false, () => void openJob(job.id)),
      mkBtn("Style…", `Print style for ${job.file_name}`, !canEditStyle, () => openStyleEditor([job.id])),
      mkBtn("Up", `Move ${job.file_name} up`, !canEditStyle || index === 0, () => void moveJob(job.id, "up")),
      mkBtn("Down", `Move ${job.file_name} down`, !canEditStyle || index === state.jobs.length - 1, () => void moveJob(job.id, "down")),
      mkBtn("Remove", `Remove ${job.file_name}`, !canEditStyle, () => void removeJob(job.id), true),
    );
    actionsCell.appendChild(actions);
    row.appendChild(actionsCell);

    queueBody.appendChild(row);
  });
}

async function moveJob(id: string, direction: "up" | "down"): Promise<void> {
  try {
    render(await invoke<ProgressEvent>("move_job", { id, direction }));
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

async function moveSelected(direction: "up" | "down"): Promise<void> {
  try {
    render(await invoke<ProgressEvent>("move_jobs", { ids: Array.from(selectedIds), direction }));
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

async function removeJob(id: string): Promise<void> {
  const job = snapshot?.jobs.find((j) => j.id === id);
  const ok = await confirmAction(
    "Remove file?",
    `Remove "${job?.file_name ?? "this file"}" from the queue?`,
    "Remove",
    true,
  );
  if (!ok) return;
  try {
    delayOverrides.delete(id);
    styleOverrides.delete(id);
    selectedIds.delete(id);
    render(await invoke<ProgressEvent>("remove_job", { id }));
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

async function removeSelected(): Promise<void> {
  const ids = Array.from(selectedIds);
  if (ids.length === 0) return;
  const ok = await confirmAction(
    "Remove selected files?",
    `Remove ${ids.length} selected file(s) from the queue?`,
    "Remove selected",
    true,
  );
  if (!ok) return;
  try {
    for (const id of ids) {
      delayOverrides.delete(id);
      styleOverrides.delete(id);
    }
    selectedIds.clear();
    anchorId = null;
    render(await invoke<ProgressEvent>("remove_jobs", { ids }));
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

async function clearQueue(): Promise<void> {
  const count = snapshot?.jobs.length ?? 0;
  const ok = await confirmAction(
    "Clear the queue?",
    `Remove all ${count} file(s) from the queue?`,
    "Clear queue",
    true,
  );
  if (!ok) return;
  try {
    delayOverrides.clear();
    styleOverrides.clear();
    selectedIds.clear();
    anchorId = null;
    render(await invoke<ProgressEvent>("clear_jobs"));
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

async function setSelectedStatus(): Promise<void> {
  const ids = Array.from(selectedIds);
  if (ids.length === 0) return;
  const status = bulkStatusSelect.value as JobStatus;
  const selectedJobs = snapshot?.jobs.filter((j) => ids.includes(j.id)) ?? [];
  const hasCompleted = selectedJobs.some((j) => j.status === "completed");
  if (hasCompleted && status !== "completed") {
    const ok = await confirmAction(
      "Change status of completed files?",
      `${selectedJobs.filter((j) => j.status === "completed").length} selected file(s) are marked Completed. Change them to "${STATUS_LABELS[status]}"?`,
      "Change status",
      true,
    );
    if (!ok) return;
  }
  try {
    const next = await invoke<ProgressEvent>("set_jobs_status", { ids, status });
    render(next);
    showNotice(`Status changed to "${STATUS_LABELS[status]}" for ${ids.length} file(s).`);
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

function applyAddResult(result: AddResult): void {
  render(result.snapshot);
  if (result.rejected.length > 0) {
    showNotice(`Skipped: ${result.rejected.join(" | ")}`);
  } else {
    showNotice(null);
  }
}

async function addPaths(paths: string[]): Promise<void> {
  if (paths.length === 0) return;
  try {
    applyAddResult(
      await invoke<AddResult>("add_pasted_paths", {
        paths,
        recursive: recursiveCheckbox.checked,
      }),
    );
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

async function pickFiles(): Promise<void> {
  try {
    const selected = await open({
      multiple: true,
      directory: false,
      filters: [{ name: "Printable documents", extensions: ["pdf", "docx", "png", "jpg", "jpeg"] }],
    });
    if (selected === null) return;
    await addPaths(Array.isArray(selected) ? selected.filter((p): p is string => typeof p === "string") : [selected as string]);
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

async function pickFolder(): Promise<void> {
  try {
    const selected = await open({ multiple: false, directory: true });
    if (typeof selected !== "string") return;
    applyAddResult(
      await invoke<AddResult>("add_folder", { path: selected, recursive: recursiveCheckbox.checked }),
    );
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

function parseUriList(text: string): string[] {
  const out: string[] = [];
  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("#")) continue;
    if (line.startsWith("file://")) {
      let p = line.slice("file://".length);
      if (p.startsWith("localhost/")) p = p.slice("localhost".length);
      try {
        p = decodeURIComponent(p);
      } catch {
        // keep raw
      }
      if (/^\/[a-zA-Z]:\//.test(p)) p = p.slice(1).replace(/\//g, "\\");
      out.push(p);
    } else if (/^[a-zA-Z]:[\\/]/.test(line) || line.startsWith("/")) {
      out.push(line);
    }
  }
  return out;
}

async function pasteFromClipboard(): Promise<void> {
  if (snapshot?.phase === "running") {
    showNotice("Cannot paste while a batch is running.");
    return;
  }
  try {
    let paths: string[] = [];
    try {
      paths = await invoke<string[]>("read_clipboard_files");
    } catch {
      paths = [];
    }
    if (paths.length === 0) {
      const text = await readText().catch(() => "");
      paths = parseUriList(text);
    }
    if (paths.length === 0) {
      showNotice("No files found on the clipboard. Copy files in your file manager first, then paste here.");
      return;
    }
    await addPaths(paths);
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

async function importList(): Promise<void> {
  try {
    const selected = await open({
      multiple: false,
      directory: false,
      filters: [{ name: "Text file lists", extensions: ["txt"] }],
    });
    if (typeof selected !== "string") return;
    applyAddResult(
      await invoke<AddResult>("import_list_file", {
        path: selected,
        recursive: recursiveCheckbox.checked,
      }),
    );
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

async function exportList(): Promise<void> {
  try {
    const path = await save({
      defaultPath: "kofiprint-queue.txt",
      filters: [{ name: "Text file lists", extensions: ["txt"] }],
    });
    if (typeof path !== "string") return;
    const count = await invoke<number>("export_list_file", { path });
    showNotice(`Exported ${count} file path(s) to ${path}`);
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

async function exportReport(): Promise<void> {
  try {
    const path = await save({
      defaultPath: "kofiprint-report.csv",
      filters: [{ name: "CSV reports", extensions: ["csv"] }],
    });
    if (typeof path !== "string") return;
    const count = await invoke<number>("export_report", { path });
    showNotice(`Report for ${count} file(s) saved to ${path}`);
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

function parseNonNegativeInt(input: HTMLInputElement, fallback: number): number {
  const parsed = Number.parseInt(input.value, 10);
  return Number.isNaN(parsed) || parsed < 0 ? fallback : parsed;
}

function localePageSize(): "a4" | "letter" {
  const lang = (navigator.language ?? "").toLowerCase();
  return lang === "en-us" || lang.startsWith("en-us") ? "letter" : "a4";
}

async function startBatch(): Promise<void> {
  if (!snapshot || snapshot.total === 0) {
    showNotice("Add at least one file to the queue first.");
    return;
  }
  const printer = printerSelect.value;
  if (!printer) {
    showNotice("Select a printer first (click Refresh if the list is empty).");
    return;
  }
  // Warn (but don't block) on styles the selected printer doesn't support.
  const warnings: string[] = [];
  for (const job of snapshot.jobs) {
    for (const note of unsupportedNotes(jobStyle(job))) {
      const text = `${job.file_name}: ${note}`;
      if (!warnings.includes(text)) warnings.push(text);
    }
  }
  const perJobDelays: Array<[string, number | null]> = snapshot.jobs.map((job) => [
    job.id,
    delayOverrides.has(job.id) ? (delayOverrides.get(job.id) ?? null) : job.per_job_delay_secs,
  ]);
  try {
    showNotice(warnings.length > 0 ? warnings.join(" | ") : null);
    selectedIds.clear();
    anchorId = null;
    const started = await invoke<ProgressEvent>("start_batch", {
      config: {
        printer,
        timing: {
          post_job_delay_secs: parseNonNegativeInt(delayInput, 5),
          poll_interval_ms: settings.timing.poll_interval_ms,
          job_timeout_secs: settings.timing.job_timeout_secs,
          continue_on_error: continueCheckbox.checked,
          delay_every_pages: settings.timing.delay_every_pages,
          delay_every_copies: settings.timing.delay_every_copies,
        },
        page_size: localePageSize(),
        default_style: {
          ...settings.default_style,
          copies: Math.max(1, parseNonNegativeInt(copiesInput, 1)),
        },
        report_page: settings.report_page,
        remove_printed_items: settings.remove_printed_items,
        post_processing: settings.post_processing,
        per_job_delays: perJobDelays,
        per_job_styles: Array.from(styleOverrides.entries()),
      },
    });
    render(started);
    // Remember the printer for next launch (best effort).
    settings = { ...settings, last_printer: printer };
    void invoke("save_settings", { settings }).catch(() => undefined);
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

async function sendControl(command: "pause_batch" | "resume_batch" | "skip_cooldown" | "cancel_batch"): Promise<void> {
  try {
    await invoke(command);
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

function updateSortIndicators(): void {
  for (const btn of Array.from(document.querySelectorAll<HTMLButtonElement>(".sort-btn"))) {
    const key = btn.dataset.sort ?? "";
    const active = key === sortBy;
    btn.classList.toggle("active", active);
    const base = key.charAt(0).toUpperCase() + key.slice(1);
    btn.textContent = active ? `${base} ${sortAscending ? "▲" : "▼"}` : base;
  }
  for (const hdr of Array.from(document.querySelectorAll<HTMLButtonElement>(".sort-header"))) {
    const ind = hdr.querySelector<HTMLSpanElement>(".sort-ind");
    if (!ind) continue;
    ind.textContent = hdr.dataset.sort === sortBy ? (sortAscending ? "▲" : "▼") : "";
  }
}

async function sortQueue(by: string): Promise<void> {
  if (snapshot?.phase === "running" && !snapshot.is_paused) {
    showNotice("Pause or finish the batch before sorting the queue.");
    return;
  }
  if (sortBy === by) {
    sortAscending = !sortAscending;
  } else {
    sortBy = by;
    sortAscending = true;
  }
  updateSortIndicators();
  try {
    render(await invoke<ProgressEvent>("sort_jobs", { by, ascending: sortAscending }));
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

function isNewerVersion(latest: string, current: string): boolean {
  const parse = (v: string): number[] =>
    v
      .replace(/^v/i, "")
      .split("-")[0]
      .split(".")
      .map((n) => Number.parseInt(n, 10) || 0);
  const a = parse(latest);
  const b = parse(current);
  const len = Math.max(a.length, b.length);
  for (let i = 0; i < len; i++) {
    const av = a[i] ?? 0;
    const bv = b[i] ?? 0;
    if (av > bv) return true;
    if (av < bv) return false;
  }
  return false;
}

async function checkForUpdates(manual: boolean): Promise<void> {
  try {
    const current = await invoke<string>("get_app_version");
    appVersionLabel.textContent = `Current: v${current}`;
    const res = await fetch("https://api.github.com/repos/School2link/KofiPrint/releases/latest", {
      headers: { Accept: "application/vnd.github+json" },
    });
    if (!res.ok) {
      if (manual) showNotice(`Could not check for updates (HTTP ${res.status}).`);
      return;
    }
    const data = (await res.json()) as { tag_name?: string; html_url?: string };
    const latest = (data.tag_name ?? "").trim();
    const url = data.html_url ?? "https://github.com/School2link/KofiPrint/releases";
    if (latest && isNewerVersion(latest, current)) {
      latestReleaseUrl = url;
      updateText.textContent = `Update available: KofiPrint ${latest} (you are on v${current})`;
      updateBanner.hidden = false;
      if (manual) showNotice(`New version ${latest} is available!`);
    } else if (manual) {
      showNotice(`You are up to date (v${current}).`);
    }
  } catch (err) {
    if (manual) showNotice(`Could not check for updates: ${errorMessage(err)}`);
  }
}

async function refreshProfilesOverview(): Promise<void> {
  try {
    profilesOverview = await invoke<ProfilesOverview>("get_profiles_overview");
    renderProfilesBar();
    if (!profilesModal.hidden) renderProfilesModal();
  } catch {
    // ignore
  }
}

function activeProfileSummary(): ProfileSummary | undefined {
  if (!profilesOverview) return undefined;
  return profilesOverview.profiles.find((p) => p.id === profilesOverview?.active_profile_id);
}

function applyProfileSummaryToSettings(prof: ProfileSummary): void {
  settings = {
    ...settings,
    last_printer: prof.printer,
    timing: clone(prof.timing),
    default_style: clone(prof.default_style),
    recursive_folders: prof.recursive_folders,
    report_page: prof.report_page,
    remove_printed_items: prof.remove_printed_items,
    post_processing: clone(prof.post_processing),
  };
  applySettingsToTopbar();
  if (prof.printer && Array.from(printerSelect.options).some((o) => o.value === prof.printer)) {
    printerSelect.value = prof.printer;
    void refreshCapabilities();
  }
}

async function syncActiveProfileSettings(): Promise<void> {
  const prof = activeProfileSummary();
  if (!prof) return;
  const synced = syncTopbarInto(settings);
  settings = synced;
  try {
    profilesOverview = await invoke<ProfilesOverview>("update_profile_settings", {
      profileId: prof.id,
      printer: synced.last_printer,
      timing: synced.timing,
      defaultStyle: synced.default_style,
      recursiveFolders: synced.recursive_folders,
      reportPage: synced.report_page,
      removePrintedItems: synced.remove_printed_items,
      postProcessing: synced.post_processing,
    });
    renderProfilesBar();
  } catch {
    // ignore
  }
}

function renderProfilesBar(): void {
  if (!profilesOverview) return;
  profileTabs.replaceChildren();
  const activeId = profilesOverview.active_profile_id;
  // Search lives in the saved-profiles browser, not the compact tab bar.
  for (const prof of profilesOverview.profiles) {
    const tab = document.createElement("button");
    tab.type = "button";
    tab.className = prof.id === activeId ? "profile-tab active" : "profile-tab";
    tab.setAttribute("role", "tab");
    tab.setAttribute("aria-selected", String(prof.id === activeId));

    const dot = document.createElement("span");
    dot.className =
      prof.phase === "running"
        ? prof.is_paused
          ? "profile-dot paused"
          : "profile-dot running"
        : "profile-dot";
    tab.appendChild(dot);

    const nameSpan = document.createElement("span");
    nameSpan.textContent = prof.name;
    tab.appendChild(nameSpan);

    const meta = document.createElement("span");
    meta.className = "tab-meta";
    const printerShort = prof.printer ? prof.printer.slice(0, 18) : "No printer";
    meta.textContent = `(${prof.queued_count}/${prof.total_count} · ${printerShort})`;
    tab.appendChild(meta);

    tab.addEventListener("click", () => {
      if (prof.id === activeId) return;
      void switchToProfile(prof.id);
    });
    profileTabs.appendChild(tab);
  }
  const activeProf = activeProfileSummary();
  deleteProfileBtn.disabled =
    profilesOverview.profiles.length <= 1 || activeProf?.phase === "running";
  updateBrandMark();
}

async function switchToProfile(profileId: string): Promise<void> {
  try {
    selectedIds.clear();
    anchorId = null;
    delayOverrides.clear();
    styleOverrides.clear();
    const snap = await invoke<ProgressEvent>("switch_profile", { profileId });
    await refreshProfilesOverview();
    const nextProf = activeProfileSummary();
    if (nextProf) applyProfileSummaryToSettings(nextProf);
    render(snap);
    renderProfilesBar();
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

function openRenameProfile(prof: ProfileSummary): void {
  profileNameMode = "rename";
  profileNameTargetId = prof.id;
  profileNameModalTitle.textContent = "Rename Profile";
  profileNameInput.value = prof.name;
  const copyField = profileCopySource.closest(".field") as HTMLElement | null;
  if (copyField) copyField.hidden = true;
  profileNameSave.textContent = "Rename";
  profileNameModal.hidden = false;
  profileNameInput.focus();
}

function renderSavedProfiles(): void {
  if (!profilesOverview) return;
  const query = savedProfileSearch.value.trim().toLowerCase();
  const visible = query
    ? profilesOverview.profiles.filter(
        (p) =>
          p.name.toLowerCase().includes(query) ||
          (p.printer ?? "").toLowerCase().includes(query),
      )
    : profilesOverview.profiles;
  const activeId = profilesOverview.active_profile_id;
  savedProfilesList.replaceChildren();
  if (visible.length === 0) {
    const empty = document.createElement("p");
    empty.className = "saved-profiles-empty";
    empty.textContent = query
      ? `No saved profiles match "${savedProfileSearch.value.trim()}"`
      : "No saved profiles yet — create one with + New Profile.";
    savedProfilesList.appendChild(empty);
    return;
  }
  for (const prof of visible) {
    const isActive = prof.id === activeId;
    const row = document.createElement("div");
    row.className = isActive ? "saved-profile-row active" : "saved-profile-row";

    const main = document.createElement("div");
    main.className = "saved-profile-main";
    const nameEl = document.createElement("div");
    nameEl.className = "saved-profile-name";
    nameEl.textContent = prof.name;
    if (isActive) {
      const badge = document.createElement("span");
      badge.className = "saved-profile-badge";
      badge.textContent = "Active";
      nameEl.appendChild(badge);
    }
    const meta = document.createElement("div");
    meta.className = "saved-profile-meta";
    meta.textContent = `${prof.queued_count} queued · ${prof.total_count} files · ${
      prof.printer ?? "No printer"
    }`;
    main.append(nameEl, meta);

    const actions = document.createElement("span");
    actions.className = "saved-profile-actions";
    const openBtn = document.createElement("button");
    openBtn.type = "button";
    openBtn.className = "small";
    openBtn.textContent = isActive ? "Active" : "Open";
    openBtn.disabled = isActive;
    openBtn.setAttribute("aria-label", `Open profile ${prof.name}`);
    openBtn.addEventListener("click", () => {
      void switchToProfile(prof.id).then(() => renderSavedProfiles());
    });
    const renameBtn = document.createElement("button");
    renameBtn.type = "button";
    renameBtn.className = "small";
    renameBtn.textContent = "Rename";
    renameBtn.setAttribute("aria-label", `Rename profile ${prof.name}`);
    renameBtn.addEventListener("click", () => openRenameProfile(prof));
    const deleteBtn = document.createElement("button");
    deleteBtn.type = "button";
    deleteBtn.className = "small danger-ghost";
    deleteBtn.textContent = "Delete";
    deleteBtn.disabled = profilesOverview.profiles.length <= 1 || prof.phase === "running";
    deleteBtn.setAttribute("aria-label", `Delete profile ${prof.name}`);
    deleteBtn.addEventListener("click", () => {
      void (async () => {
        const ok = await confirmAction(
          "Delete profile?",
          `Delete profile "${prof.name}" and all files in its queue? This cannot be undone.`,
          "Delete profile",
          true,
        );
        if (!ok) return;
        try {
          profilesOverview = await invoke<ProfilesOverview>("delete_profile", {
            profileId: prof.id,
          });
          const nextProf = activeProfileSummary();
          if (nextProf) applyProfileSummaryToSettings(nextProf);
          render(await invoke<ProgressEvent>("get_snapshot"));
          renderProfilesBar();
          renderSavedProfiles();
        } catch (err) {
          showNotice(errorMessage(err));
        }
      })();
    });
    actions.append(openBtn, renameBtn, deleteBtn);
    row.append(main, actions);
    savedProfilesList.appendChild(row);
  }
}

function fillProfileSelect(
  select: HTMLSelectElement,
  includeEmpty: boolean,
  selectedId: string | null,
): void {
  select.replaceChildren();
  if (includeEmpty) {
    const none = document.createElement("option");
    none.value = "";
    none.textContent = "None (app defaults)";
    select.appendChild(none);
  }
  for (const prof of profilesOverview?.profiles ?? []) {
    const option = document.createElement("option");
    option.value = prof.id;
    option.textContent = prof.name;
    select.appendChild(option);
  }
  if (selectedId && Array.from(select.options).some((o) => o.value === selectedId)) {
    select.value = selectedId;
  }
}

function openCopySettingsModal(): void {
  if (!profilesOverview) return;
  const activeId = profilesOverview.active_profile_id;
  fillProfileSelect(copySourceSelect, false, activeId);
  const other = profilesOverview.profiles.find((p) => p.id !== activeId);
  fillProfileSelect(copyTargetSelect, false, other?.id ?? activeId);
  copySettingsModal.hidden = false;
}

function renderProfilesModal(): void {
  if (!profilesOverview) return;
  multiPrinterModeSelect.value = profilesOverview.multi_printer_mode;
  profilesOrderBody.replaceChildren();
  const list = profilesOverview.profiles;
  list.forEach((prof, idx) => {
    const tr = document.createElement("tr");
    const tdOrder = document.createElement("td");
    tdOrder.textContent = String(idx + 1);
    const tdName = document.createElement("td");
    tdName.textContent = prof.name;
    const tdPrinter = document.createElement("td");
    tdPrinter.textContent = prof.printer || "Not selected";
    const tdQueue = document.createElement("td");
    tdQueue.textContent = `${prof.queued_count} queued / ${prof.total_count} total`;
    const tdStatus = document.createElement("td");
    tdStatus.textContent =
      prof.phase === "running" ? (prof.is_paused ? "Paused" : "Printing") : prof.phase;
    const tdAct = document.createElement("td");
    const wrap = document.createElement("span");
    wrap.className = "row-actions";

    const upBtn = document.createElement("button");
    upBtn.type = "button";
    upBtn.className = "small";
    upBtn.textContent = "Up";
    upBtn.disabled = idx === 0;
    upBtn.addEventListener("click", () => {
      const ids = list.map((p) => p.id);
      [ids[idx - 1], ids[idx]] = [ids[idx], ids[idx - 1]];
      void invoke<ProfilesOverview>("set_profile_order", { orderedIds: ids })
        .then((ov) => {
          profilesOverview = ov;
          renderProfilesBar();
          renderProfilesModal();
        })
        .catch((err) => showNotice(errorMessage(err)));
    });

    const downBtn = document.createElement("button");
    downBtn.type = "button";
    downBtn.className = "small";
    downBtn.textContent = "Down";
    downBtn.disabled = idx === list.length - 1;
    downBtn.addEventListener("click", () => {
      const ids = list.map((p) => p.id);
      [ids[idx], ids[idx + 1]] = [ids[idx + 1], ids[idx]];
      void invoke<ProfilesOverview>("set_profile_order", { orderedIds: ids })
        .then((ov) => {
          profilesOverview = ov;
          renderProfilesBar();
          renderProfilesModal();
        })
        .catch((err) => showNotice(errorMessage(err)));
    });

    wrap.append(upBtn, downBtn);
    tdAct.appendChild(wrap);
    tr.append(tdOrder, tdName, tdPrinter, tdQueue, tdStatus, tdAct);
    profilesOrderBody.appendChild(tr);
  });
}

// --- Resizable / auto-fit queue columns --------------------------------------
const COL_WIDTH_KEY = "kofiprint.queueColWidths.v1";

function initColumnResizing(): void {
  const table = document.querySelector<HTMLTableElement>("section.queue-wrap table.queue");
  if (!table) return;
  const headers = Array.from(table.querySelectorAll<HTMLTableCellElement>("thead th"));
  if (headers.length === 0) return;

  const saveWidths = (widths: Array<number | null>): void => {
    try {
      localStorage.setItem(COL_WIDTH_KEY, JSON.stringify(widths));
    } catch {
      // storage may be disabled; resizing still works for this session
    }
  };

  const applyWidths = (widths: Array<number | null>): void => {
    let total = 0;
    let allSet = true;
    headers.forEach((th, i) => {
      const w = widths[i];
      if (typeof w === "number" && w > 20) {
        th.style.width = `${w}px`;
        th.style.minWidth = `${w}px`;
        th.style.maxWidth = `${w}px`;
        total += w;
      } else {
        th.style.width = "";
        th.style.minWidth = "";
        th.style.maxWidth = "";
        allSet = false;
      }
    });
    if (allSet && total > 0) {
      table.classList.add("cols-fixed");
      table.style.width = `${total}px`;
      table.style.minWidth = `${total}px`;
    } else {
      table.classList.remove("cols-fixed");
      table.style.width = "";
      table.style.minWidth = "";
    }
  };

  const currentWidths = (): number[] =>
    headers.map((th) => Math.round(th.getBoundingClientRect().width));

  const measureCanvas = document.createElement("canvas");
  const measureCtx = measureCanvas.getContext("2d");
  const measureTextWidth = (text: string, font: string): number => {
    const ctx = measureCtx;
    if (!ctx) return text.length * 7;
    ctx.font = font;
    return ctx.measureText(text).width;
  };

  const autoFitColumn = (idx: number): void => {
    const th = headers[idx];
    if (!th) return;
    const thStyle = window.getComputedStyle(th);
    const thFont = `${thStyle.fontWeight} ${thStyle.fontSize} ${thStyle.fontFamily}`;
    const headerLabel = (th.textContent ?? "").replace(/[▲▼]/g, "").trim();
    let maxWidth = Math.max(48, measureTextWidth(headerLabel, thFont) + 40);
    for (const row of Array.from(queueBody.rows)) {
      const cell = row.cells[idx];
      if (!cell) continue;
      const cs = window.getComputedStyle(cell);
      const font = `${cs.fontWeight} ${cs.fontSize} ${cs.fontFamily}`;
      const buttons = cell.querySelectorAll("button");
      if (buttons.length > 0) {
        let needed = 0;
        buttons.forEach((btn) => {
          needed += measureTextWidth(btn.textContent ?? "", font) + 24;
        });
        needed += cell.querySelectorAll("input, select").length * 96;
        maxWidth = Math.max(maxWidth, needed + 22);
      } else if (cell.querySelectorAll("input, select").length > 0) {
        maxWidth = Math.max(maxWidth, 130);
      } else {
        const text = (cell.textContent ?? "").trim();
        for (const line of text.split(/\n+/)) {
          if (line) maxWidth = Math.max(maxWidth, measureTextWidth(line, font) + 24);
        }
      }
    }
    maxWidth = Math.min(720, Math.max(48, Math.ceil(maxWidth)));
    const widths: Array<number | null> = currentWidths();
    widths[idx] = maxWidth;
    applyWidths(widths);
    saveWidths(currentWidths());
  };

  headers.forEach((th, idx) => {
    const resizer = document.createElement("span");
    resizer.className = "col-resizer";
    resizer.title = "Drag to resize column — double-click to fit content";
    resizer.addEventListener("click", (evt) => {
      evt.stopPropagation();
    });
    resizer.addEventListener("dblclick", (evt) => {
      evt.preventDefault();
      evt.stopPropagation();
      autoFitColumn(idx);
    });
    resizer.addEventListener("pointerdown", (evt) => {
      evt.preventDefault();
      evt.stopPropagation();
      const startX = evt.clientX;
      const startWidths = currentWidths();
      resizer.classList.add("dragging");
      document.body.style.userSelect = "none";
      const onMove = (moveEvt: PointerEvent): void => {
        const delta = moveEvt.clientX - startX;
        const next: Array<number | null> = startWidths.map((w, i) =>
          i === idx ? Math.max(36, w + delta) : w,
        );
        applyWidths(next);
      };
      const onUp = (): void => {
        resizer.classList.remove("dragging");
        document.body.style.userSelect = "";
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", onUp);
        saveWidths(currentWidths());
      };
      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", onUp);
    });
    th.appendChild(resizer);
    // Clicking the header (not the sort button or the resize handle) fits the column.
    th.addEventListener("click", (evt) => {
      const target = evt.target as HTMLElement | null;
      if (target?.closest(".col-resizer, .sort-header, button")) return;
      autoFitColumn(idx);
    });
  });

  try {
    const raw = localStorage.getItem(COL_WIDTH_KEY);
    if (raw) {
      const parsed: unknown = JSON.parse(raw);
      if (Array.isArray(parsed)) {
        const widths: Array<number | null> = parsed.map((v) =>
          typeof v === "number" && Number.isFinite(v) ? v : null,
        );
        if (widths.length === headers.length) applyWidths(widths);
      }
    }
  } catch {
    // ignore corrupt saved widths
  }
}

async function init(): Promise<void> {
  try {
    settings = await invoke<AppSettings>("get_settings");
  } catch {
    settings = defaultSettings();
  }
  await refreshProfilesOverview();
  const initialProf = activeProfileSummary();
  if (initialProf) {
    applyProfileSummaryToSettings(initialProf);
  } else {
    applySettingsToTopbar();
  }

  try {
    render(await invoke<ProgressEvent>("get_snapshot"));
  } catch (err) {
    showNotice(`Could not load initial state: ${errorMessage(err)}`);
  }

  await listen<ProgressEvent>("batch://progress", (event) => {
    const activeId = profilesOverview?.active_profile_id;
    if (!event.payload.profile_id || !activeId || event.payload.profile_id === activeId) {
      render(event.payload);
    }
    void refreshProfilesOverview();
  }).catch((err: unknown) => {
    showNotice(`Could not subscribe to progress events: ${errorMessage(err)}`);
  });

  try {
    await getCurrentWebview().onDragDropEvent((event) => {
      const payload = event.payload;
      if (payload.type === "drop") {
        dropzoneEl.classList.remove("drag-over");
        void addPaths(payload.paths);
      } else if (payload.type === "enter" || payload.type === "over") {
        dropzoneEl.classList.add("drag-over");
      } else {
        dropzoneEl.classList.remove("drag-over");
      }
    });
  } catch {
    // Drag & drop is progressive enhancement; picker/paste always work.
  }

  refreshPrintersBtn.addEventListener("click", () => void refreshPrinters());
  printerSelect.addEventListener("change", () => void refreshCapabilities());
  addFilesBtn.addEventListener("click", () => void pickFiles());
  addFolderBtn.addEventListener("click", () => void pickFolder());
  pasteBtn.addEventListener("click", () => void pasteFromClipboard());
  importListBtn.addEventListener("click", () => void importList());
  exportListBtn.addEventListener("click", () => void exportList());
  clearBtn.addEventListener("click", () => void clearQueue());
  startBtn.addEventListener("click", () => void startBatch());
  pauseBtn.addEventListener("click", () => {
    void sendControl(snapshot?.is_paused ? "resume_batch" : "pause_batch");
  });
  skipBtn.addEventListener("click", () => void sendControl("skip_cooldown"));
  cancelBtn.addEventListener("click", () => {
    void (async () => {
      if (snapshot?.phase !== "running") return;
      const ok = await confirmAction(
        "Cancel the batch?",
        "Stop printing new files and mark the remaining queued files as Cancelled?",
        "Cancel batch",
        true,
      );
      if (ok) await sendControl("cancel_batch");
    })();
  });
  resetBtn.addEventListener("click", () => {
    void (async () => {
      const ok = await confirmAction(
        "Reset printing task?",
        "This will reset all files in the queue (including already printed files) back to Queued.",
        "Reset all to Queued",
        true,
      );
      if (!ok) return;
      try {
        render(await invoke<ProgressEvent>("reset_batch"));
        showNotice("All files in the queue have been reset to Queued.");
      } catch (err) {
        showNotice(errorMessage(err));
      }
    })();
  });
  confirmModalClose.addEventListener("click", () => answerConfirm(false));
  confirmCancelBtn.addEventListener("click", () => answerConfirm(false));
  confirmOkBtn.addEventListener("click", () => answerConfirm(true));
  exportReportBtn.addEventListener("click", () => void exportReport());

  for (const btn of Array.from(document.querySelectorAll<HTMLButtonElement>(".sort-btn, .sort-header"))) {
    btn.addEventListener("click", () => {
      const key = btn.dataset.sort;
      if (key) void sortQueue(key);
    });
  }

  updateOpenBtn.addEventListener("click", () => {
    if (latestReleaseUrl) {
      void invoke("open_url", { url: latestReleaseUrl }).catch((err) => showNotice(errorMessage(err)));
    }
  });
  updateDismissBtn.addEventListener("click", () => {
    updateBanner.hidden = true;
  });
  checkUpdatesBtn.addEventListener("click", () => void checkForUpdates(true));

  bulkStyleBtn.addEventListener("click", () => openStyleEditor(Array.from(selectedIds)));
  bulkCopiesBtn.addEventListener("click", () => {
    if (!snapshot || selectedIds.size === 0) return;
    const copies = Math.max(1, Number.parseInt(bulkCopiesInput.value, 10) || 1);
    const updates: Array<[string, PrintStyle]> = [];
    for (const job of snapshot.jobs) {
      if (!selectedIds.has(job.id)) continue;
      const style = clone(jobStyle(job));
      style.copies = copies;
      styleOverrides.set(job.id, style);
      updates.push([job.id, clone(style)]);
    }
    if (snapshot.phase === "running" && snapshot.is_paused && updates.length > 0) {
      void invoke<ProgressEvent>("update_job_styles", { updates })
        .then((next) => render(next))
        .catch((err) => showNotice(errorMessage(err)));
    } else if (snapshot) {
      render(snapshot);
    }
    showNotice(`Set ${copies} ${copies === 1 ? "copy" : "copies"} on ${updates.length} selected file(s).`);
  });
  bulkMoveUpBtn.addEventListener("click", () => void moveSelected("up"));
  bulkMoveDownBtn.addEventListener("click", () => void moveSelected("down"));
  bulkRemoveBtn.addEventListener("click", () => void removeSelected());
  bulkClearBtn.addEventListener("click", () => {
    selectedIds.clear();
    anchorId = null;
    refreshSelectionUI();
  });
  bulkStatusBtn.addEventListener("click", () => void setSelectedStatus());
  copySettingsBtn.addEventListener("click", () => openCopySettingsModal());
  copySettingsClose.addEventListener("click", () => {
    copySettingsModal.hidden = true;
  });
  copySettingsCancel.addEventListener("click", () => {
    copySettingsModal.hidden = true;
  });
  copySettingsApply.addEventListener("click", () => {
    void (async () => {
      try {
        profilesOverview = await invoke<ProfilesOverview>("apply_profile_settings", {
          sourceProfileId: copySourceSelect.value,
          targetProfileId: copyTargetSelect.value,
        });
        copySettingsModal.hidden = true;
        const activeProf = activeProfileSummary();
        if (activeProf) applyProfileSummaryToSettings(activeProf);
        renderProfilesBar();
        showNotice("Profile settings copied.");
      } catch (err) {
        showNotice(errorMessage(err));
      }
    })();
  });
  addFilesNewProfileBtn.addEventListener("click", () => {
    void (async () => {
      try {
        const selected = await open({
          multiple: true,
          directory: false,
          filters: [{ name: "Printable documents", extensions: ["pdf", "docx", "png", "jpg", "jpeg"] }],
        });
        if (selected === null) return;
        const paths = Array.isArray(selected)
          ? selected.filter((p): p is string => typeof p === "string")
          : [selected as string];
        if (paths.length === 0) return;
        profilesOverview = await invoke<ProfilesOverview>("create_profile_with_files", {
          name: null,
          paths,
          recursive: recursiveCheckbox.checked,
        });
        selectedIds.clear();
        anchorId = null;
        delayOverrides.clear();
        styleOverrides.clear();
        const nextProf = activeProfileSummary();
        if (nextProf) applyProfileSummaryToSettings(nextProf);
        render(await invoke<ProgressEvent>("get_snapshot"));
        renderProfilesBar();
        showNotice(`Opened ${paths.length} file(s) in a new profile.`);
      } catch (err) {
        showNotice(errorMessage(err));
      }
    })();
  });

  styleModalClose.addEventListener("click", closeStyleEditor);
  styleCancelBtn.addEventListener("click", closeStyleEditor);
  styleSaveBtn.addEventListener("click", () => {
    if (editorForm) {
      const style = editorForm.read();
      const targetIds =
        snapshot?.phase === "running" && snapshot.is_paused
          ? editorJobIds.filter((id) => snapshot?.jobs.find((j) => j.id === id)?.status === "queued")
          : editorJobIds;
      for (const id of targetIds) styleOverrides.set(id, clone(style));
      if (snapshot?.phase === "running" && snapshot.is_paused && targetIds.length > 0) {
        const updates: Array<[string, PrintStyle]> = targetIds.map((id) => [id, clone(style)]);
        void invoke<ProgressEvent>("update_job_styles", { updates })
          .then((next) => render(next))
          .catch((err) => showNotice(errorMessage(err)));
      }
    }
    closeStyleEditor();
    if (snapshot) render(snapshot);
  });

  settingsBtn.addEventListener("click", () => void openSettings());
  // Settings accordion: exactly one category open at a time (the `name`
  // attribute groups <details> natively; this covers older WebViews).
  document
    .querySelectorAll<HTMLDetailsElement>("#settingsModal details.settings-card")
    .forEach((card) => {
      card.addEventListener("toggle", () => {
        if (!card.open) return;
        document
          .querySelectorAll<HTMLDetailsElement>("#settingsModal details.settings-card")
          .forEach((other) => {
            if (other !== card) other.open = false;
          });
      });
    });
  settingsClose.addEventListener("click", () => {
    settingsModal.hidden = true;
  });
  settingsCancelBtn.addEventListener("click", () => {
    settingsModal.hidden = true;
  });
  settingsSaveBtn.addEventListener("click", () => {
    void (async () => {
      try {
        const gathered = gatherModalSettings();
        settings = await invoke<AppSettings>("save_settings", { settings: gathered });
        applySettingsToTopbar();
        await syncActiveProfileSettings();
        settingsModal.hidden = true;
        showNotice("Settings saved.");
        if (snapshot) render(snapshot);
      } catch (err) {
        showNotice(errorMessage(err));
      }
    })();
  });
  settingsResetBtn.addEventListener("click", () => {
    modalSettings = defaultSettings();
    populateSettingsModal();
    showNotice("Defaults restored in the dialog — Save settings to persist.");
  });
  // Export/Import here are the ONLY profile actions that use a file dialog:
  // they share a portable settings package with other users. Internal saved
  // profiles auto-save in the app profiles folder (View saved profiles…).
  settingsExportBtn.addEventListener("click", () => {
    void (async () => {
      try {
        const prof = activeProfileSummary();
        const stamp = prof?.name.replace(/[^a-z0-9_-]/gi, "_") ?? "profile";
        const path = await save({
          defaultPath: `${stamp}.kofiprofile.json`,
          filters: [{ name: "KofiPrint Profile", extensions: ["json"] }],
        });
        if (typeof path !== "string") return;
        await invoke("export_portable_profile", {
          profileId: prof?.id ?? profilesOverview?.active_profile_id ?? "",
          settings: gatherModalSettings(),
          path,
        });
        showNotice(`Profile exported to ${path} — send this file to another user to share these settings.`);
      } catch (err) {
        showNotice(errorMessage(err));
      }
    })();
  });
  settingsImportBtn.addEventListener("click", () => {
    void (async () => {
      try {
        const selected = await open({
          multiple: false,
          directory: false,
          filters: [{ name: "KofiPrint Profile", extensions: ["json"] }],
        });
        if (typeof selected !== "string") return;
        profilesOverview = await invoke<ProfilesOverview>("import_portable_profile", {
          path: selected,
        });
        const nextProf = activeProfileSummary();
        if (nextProf) applyProfileSummaryToSettings(nextProf);
        modalSettings = syncTopbarInto(settings);
        populateSettingsModal();
        render(await invoke<ProgressEvent>("get_snapshot"));
        renderProfilesBar();
        showNotice(
          `Imported profile "${nextProf?.name ?? ""}" — saved in your profiles folder and now active. Save settings to keep these values as the app defaults too.`,
        );
      } catch (err) {
        showNotice(errorMessage(err));
      }
    })();
  });
  setPostTargetBtn.addEventListener("click", () => {
    void (async () => {
      try {
        const selected = await open({ multiple: false, directory: true });
        if (typeof selected === "string") setPostTarget.value = selected;
      } catch (err) {
        showNotice(errorMessage(err));
      }
    })();
  });

  document.addEventListener("keydown", (evt) => {
    const target = evt.target as HTMLElement | null;
    const typing = !!target?.closest("input, textarea, select");
    const key = evt.key.toLowerCase();
    if ((evt.ctrlKey || evt.metaKey) && key === "v" && !typing) {
      evt.preventDefault();
      void pasteFromClipboard();
      return;
    }
    const queueEditable = !snapshot || snapshot.phase !== "running" || snapshot.is_paused;
    if ((evt.ctrlKey || evt.metaKey) && key === "a" && !typing && snapshot) {
      evt.preventDefault();
      selectedIds.clear();
      for (const job of snapshot.jobs) selectedIds.add(job.id);
      refreshSelectionUI();
      return;
    }
    if (
      (evt.ctrlKey || evt.metaKey) &&
      (evt.key === "ArrowDown" || evt.key === "ArrowUp") &&
      !typing &&
      snapshot &&
      snapshot.jobs.length > 0
    ) {
      evt.preventDefault();
      const jobs = snapshot.jobs;
      const cur = anchorId !== null ? jobs.findIndex((j) => j.id === anchorId) : -1;
      let next: number;
      if (evt.key === "ArrowDown") {
        next = cur < 0 ? 0 : Math.min(jobs.length - 1, cur + 1);
      } else {
        next = cur < 0 ? jobs.length - 1 : Math.max(0, cur - 1);
      }
      if (evt.shiftKey && anchorId !== null) {
        const anchorIdx = jobs.findIndex((j) => j.id === anchorId);
        const [lo, hi] = anchorIdx < next ? [anchorIdx, next] : [next, anchorIdx];
        selectedIds.clear();
        for (let i = lo; i <= hi; i++) selectedIds.add(jobs[i].id);
      } else {
        selectedIds.clear();
        selectedIds.add(jobs[next].id);
        anchorId = jobs[next].id;
      }
      refreshSelectionUI();
      queueBody
        .querySelector<HTMLTableRowElement>(`tr[data-job-id="${jobs[next].id}"]`)
        ?.scrollIntoView({ block: "nearest" });
      return;
    }
    if (evt.key === "Delete" && !typing && selectedIds.size > 0 && queueEditable) {
      evt.preventDefault();
      void removeSelected();
    }
  });

  printerSelect.addEventListener("change", () => {
    void refreshCapabilities();
    void syncActiveProfileSettings();
  });
  delayInput.addEventListener("change", () => void syncActiveProfileSettings());
  copiesInput.addEventListener("change", () => void syncActiveProfileSettings());
  continueCheckbox.addEventListener("change", () => void syncActiveProfileSettings());
  recursiveCheckbox.addEventListener("change", () => void syncActiveProfileSettings());

  newProfileBtn.addEventListener("click", () => {
    profileNameMode = "create";
    profileNameModalTitle.textContent = "New Profile";
    profileNameInput.value = "";
    fillProfileSelect(profileCopySource, true, profilesOverview?.active_profile_id ?? null);
    const copyField = profileCopySource.closest(".field") as HTMLElement | null;
    if (copyField) copyField.hidden = false;
    profileNameSave.textContent = "Create";
    profileNameModal.hidden = false;
    profileNameInput.focus();
  });
  renameProfileBtn.addEventListener("click", () => {
    const prof = activeProfileSummary();
    if (!prof) return;
    openRenameProfile(prof);
  });
  profileNameClose.addEventListener("click", () => {
    profileNameModal.hidden = true;
  });
  profileNameCancel.addEventListener("click", () => {
    profileNameModal.hidden = true;
  });
  profileNameSave.addEventListener("click", () => {
    const name = profileNameInput.value.trim();
    if (!name) {
      showNotice("Enter a profile name.");
      return;
    }
    profileNameModal.hidden = true;
    void (async () => {
      try {
        if (profileNameMode === "create") {
          profilesOverview = await invoke<ProfilesOverview>("create_profile", {
            name,
            duplicateFromActive: false,
            sourceProfileId: profileCopySource.value || null,
          });
          selectedIds.clear();
          anchorId = null;
          delayOverrides.clear();
          styleOverrides.clear();
          const nextProf = activeProfileSummary();
          if (nextProf) applyProfileSummaryToSettings(nextProf);
          render(await invoke<ProgressEvent>("get_snapshot"));
        } else {
          const targetId = profileNameTargetId ?? activeProfileSummary()?.id;
          if (targetId) {
            profilesOverview = await invoke<ProfilesOverview>("rename_profile", {
              profileId: targetId,
              name,
            });
          }
        }
        profileNameTargetId = null;
        renderProfilesBar();
        if (!savedProfilesModal.hidden) renderSavedProfiles();
      } catch (err) {
        showNotice(errorMessage(err));
      }
    })();
  });
  deleteProfileBtn.addEventListener("click", () => {
    const prof = activeProfileSummary();
    if (!prof) return;
    void (async () => {
      const ok = await confirmAction(
        "Delete profile?",
        `Delete profile "${prof.name}" and all files in its queue? This cannot be undone.`,
        "Delete profile",
        true,
      );
      if (!ok) return;
      try {
        profilesOverview = await invoke<ProfilesOverview>("delete_profile", { profileId: prof.id });
        const nextProf = activeProfileSummary();
        if (nextProf) applyProfileSummaryToSettings(nextProf);
        render(await invoke<ProgressEvent>("get_snapshot"));
        renderProfilesBar();
      } catch (err) {
        showNotice(errorMessage(err));
      }
    })();
  });
  // Saved profiles live in the app profiles folder and save automatically —
  // browsing/searching them never opens a file dialog. Sharing a profile
  // with another user is Settings → Export/Import profile (only there).
  viewSavedProfilesBtn.addEventListener("click", () => {
    void (async () => {
      try {
        await syncActiveProfileSettings();
      } catch {
        // Best effort: opening the browser matters more.
      }
      await refreshProfilesOverview();
      renderSavedProfiles();
      savedProfilesModal.hidden = false;
      savedProfileSearch.focus();
      void invoke<string>("get_profiles_location")
        .then((path) => {
          savedProfilesLocation.textContent = `Saved in the app profiles folder: ${path}`;
        })
        .catch(() => {
          savedProfilesLocation.textContent =
            "Saved automatically in the app's profiles folder.";
        });
    })();
  });
  savedProfilesClose.addEventListener("click", () => {
    savedProfilesModal.hidden = true;
  });
  savedProfilesDone.addEventListener("click", () => {
    savedProfilesModal.hidden = true;
  });
  savedProfileSearch.addEventListener("input", () => renderSavedProfiles());
  orchestrateBtn.addEventListener("click", () => {
    void syncActiveProfileSettings().then(() => {
      renderProfilesModal();
      profilesModal.hidden = false;
    });
  });
  profilesModalClose.addEventListener("click", () => {
    profilesModal.hidden = true;
  });
  profilesModalCancel.addEventListener("click", () => {
    profilesModal.hidden = true;
  });
  multiPrinterModeSelect.addEventListener("change", () => {
    void invoke<ProfilesOverview>("set_multi_printer_mode", {
      mode: multiPrinterModeSelect.value as MultiPrinterMode,
    })
      .then((ov) => {
        profilesOverview = ov;
        renderProfilesModal();
      })
      .catch((err) => showNotice(errorMessage(err)));
  });
  startAllProfilesBtn.addEventListener("click", () => {
    void (async () => {
      try {
        profilesOverview = await invoke<ProfilesOverview>("start_all_profiles", {
          pageSize: localePageSize(),
        });
        profilesModal.hidden = true;
        renderProfilesBar();
        render(await invoke<ProgressEvent>("get_snapshot"));
        showNotice("Started all queued profiles.");
      } catch (err) {
        showNotice(errorMessage(err));
      }
    })();
  });

  initColumnResizing();
  void loadWarnings();
  void refreshPrinters();
  void invoke<string>("get_app_version")
    .then((v) => {
      appVersionLabel.textContent = `Current: v${v}`;
    })
    .catch(() => undefined);
  if (settings.check_for_updates) {
    void checkForUpdates(false);
  }
}

void init();
