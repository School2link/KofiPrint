import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open } from "@tauri-apps/plugin-dialog";

type JobStatus =
  | "queued"
  | "converting"
  | "spooling"
  | "waiting_cooldown"
  | "completed"
  | "failed"
  | "cancelled";

interface PrintJob {
  id: string;
  source_path: string;
  file_name: string;
  format: string;
  status: JobStatus;
  per_job_delay_secs: number | null;
  spool_job_id: string | null;
  error: string | null;
}

interface ProgressEvent {
  jobs: PrintJob[];
  phase: "idle" | "running" | "done" | "cancelled";
  is_paused: boolean;
  current_job_id: string | null;
  completed: number;
  total: number;
  remaining_cooldown_secs: number | null;
  message: string | null;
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
const warningsEl = $<HTMLDivElement>("warnings");
const noticeEl = $<HTMLDivElement>("notice");
const dropzoneEl = $<HTMLDivElement>("dropzone");
const addFilesBtn = $<HTMLButtonElement>("addFilesBtn");
const addFolderBtn = $<HTMLButtonElement>("addFolderBtn");
const clearBtn = $<HTMLButtonElement>("clearBtn");
const queueBody = $<HTMLTableSectionElement>("queueBody");
const queueEmptyEl = $<HTMLParagraphElement>("queueEmpty");
const startBtn = $<HTMLButtonElement>("startBtn");
const pauseBtn = $<HTMLButtonElement>("pauseBtn");
const skipBtn = $<HTMLButtonElement>("skipBtn");
const cancelBtn = $<HTMLButtonElement>("cancelBtn");
const progressTrack = $<HTMLDivElement>("progressTrack");
const progressFill = $<HTMLDivElement>("progressFill");
const progressText = $<HTMLParagraphElement>("progressText");
const messageText = $<HTMLParagraphElement>("messageText");

let snapshot: ProgressEvent | null = null;
/** Per-job delay edits made in the UI, keyed by job id. `null` = inherit global. */
const delayOverrides = new Map<string, number | null>();

const STATUS_LABELS: Record<JobStatus, string> = {
  queued: "Queued",
  converting: "Converting",
  spooling: "Spooling",
  waiting_cooldown: "Cooling down",
  completed: "Completed",
  failed: "Failed",
  cancelled: "Cancelled",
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
      option.textContent = printer.is_default
        ? `${printer.name} (default)`
        : printer.name;
      option.title = `${printer.name} — ${printer.status}`;
      printerSelect.appendChild(option);
      if (printer.is_default) defaultName = printer.name;
    }
    if (previous && printers.some((p) => p.name === previous)) {
      printerSelect.value = previous;
    } else if (defaultName) {
      printerSelect.value = defaultName;
    }
    showNotice(null);
  } catch (err) {
    showNotice(`Could not list printers: ${errorMessage(err)}`);
  } finally {
    refreshPrintersBtn.disabled = snapshot?.phase === "running";
  }
}

async function loadWarnings(): Promise<void> {
  try {
    const warnings = await invoke<string[]>("get_environment_warnings");
    showWarnings(warnings);
  } catch {
    // Warnings are advisory; never block startup on them.
  }
}

function render(next: ProgressEvent): void {
  snapshot = next;
  const running = next.phase === "running";

  startBtn.disabled = running || next.total === 0;
  pauseBtn.disabled = !running;
  pauseBtn.textContent = next.is_paused ? "Resume" : "Pause";
  skipBtn.disabled = !running || next.remaining_cooldown_secs === null;
  cancelBtn.disabled = !running;

  printerSelect.disabled = running;
  refreshPrintersBtn.disabled = running;
  delayInput.disabled = running;
  copiesInput.disabled = running;
  continueCheckbox.disabled = running;
  addFilesBtn.disabled = running;
  addFolderBtn.disabled = running;
  clearBtn.disabled = running || next.total === 0;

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
}

function renderQueue(state: ProgressEvent): void {
  const running = state.phase === "running";
  queueBody.replaceChildren();
  queueEmptyEl.hidden = state.jobs.length > 0;

  state.jobs.forEach((job, index) => {
    const row = document.createElement("tr");

    const orderCell = document.createElement("td");
    orderCell.textContent = String(index + 1);
    row.appendChild(orderCell);

    const nameCell = document.createElement("td");
    const nameEl = document.createElement("div");
    nameEl.className = "file-name";
    nameEl.textContent = job.file_name;
    nameEl.title = job.source_path;
    nameCell.appendChild(nameEl);
    if (job.error) {
      const errorEl = document.createElement("div");
      errorEl.className = "file-error";
      errorEl.textContent = job.error;
      nameCell.appendChild(errorEl);
    }
    row.appendChild(nameCell);

    const formatCell = document.createElement("td");
    formatCell.textContent = job.format.toUpperCase();
    row.appendChild(formatCell);

    const delayCell = document.createElement("td");
    const delayField = document.createElement("input");
    delayField.type = "number";
    delayField.min = "0";
    delayField.step = "1";
    delayField.placeholder = "inherit";
    delayField.disabled = running;
    delayField.setAttribute("aria-label", `Delay override for ${job.file_name} in seconds`);
    const currentDelay = delayOverrides.has(job.id)
      ? delayOverrides.get(job.id)
      : job.per_job_delay_secs;
    if (currentDelay !== null && currentDelay !== undefined) {
      delayField.value = String(currentDelay);
    }
    delayField.addEventListener("change", () => {
      const raw = delayField.value.trim();
      if (raw === "") {
        delayOverrides.set(job.id, null);
      } else {
        const parsed = Number.parseInt(raw, 10);
        delayOverrides.set(job.id, Number.isNaN(parsed) ? null : Math.max(0, parsed));
      }
    });
    delayCell.appendChild(delayField);
    row.appendChild(delayCell);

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

    const actionsCell = document.createElement("td");
    const actions = document.createElement("span");
    actions.className = "row-actions";
    const upBtn = document.createElement("button");
    upBtn.type = "button";
    upBtn.className = "small";
    upBtn.textContent = "Up";
    upBtn.disabled = running || index === 0;
    upBtn.setAttribute("aria-label", `Move ${job.file_name} up`);
    upBtn.addEventListener("click", () => void moveJob(job.id, "up"));
    const downBtn = document.createElement("button");
    downBtn.type = "button";
    downBtn.className = "small";
    downBtn.textContent = "Down";
    downBtn.disabled = running || index === state.jobs.length - 1;
    downBtn.setAttribute("aria-label", `Move ${job.file_name} down`);
    downBtn.addEventListener("click", () => void moveJob(job.id, "down"));
    const removeBtn = document.createElement("button");
    removeBtn.type = "button";
    removeBtn.className = "small danger-ghost";
    removeBtn.textContent = "Remove";
    removeBtn.disabled = running;
    removeBtn.setAttribute("aria-label", `Remove ${job.file_name}`);
    removeBtn.addEventListener("click", () => void removeJob(job.id));
    actions.append(upBtn, downBtn, removeBtn);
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

async function removeJob(id: string): Promise<void> {
  try {
    delayOverrides.delete(id);
    render(await invoke<ProgressEvent>("remove_job", { id }));
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

async function clearQueue(): Promise<void> {
  try {
    delayOverrides.clear();
    render(await invoke<ProgressEvent>("clear_jobs"));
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
    applyAddResult(await invoke<AddResult>("add_files", { paths }));
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

async function pickFiles(): Promise<void> {
  try {
    const selected = await open({
      multiple: true,
      directory: false,
      filters: [
        {
          name: "Printable documents",
          extensions: ["pdf", "docx", "png", "jpg", "jpeg"],
        },
      ],
    });
    if (selected === null) return;
    const paths = Array.isArray(selected) ? selected : [selected];
    await addPaths(paths.filter((p): p is string => typeof p === "string"));
  } catch (err) {
    showNotice(errorMessage(err));
  }
}

async function pickFolder(): Promise<void> {
  try {
    const selected = await open({ multiple: false, directory: true });
    if (typeof selected !== "string") return;
    applyAddResult(await invoke<AddResult>("add_folder", { path: selected }));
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
  const perJobDelays: Array<[string, number | null]> = snapshot.jobs.map((job) => [
    job.id,
    delayOverrides.has(job.id) ? (delayOverrides.get(job.id) ?? null) : job.per_job_delay_secs,
  ]);
  try {
    showNotice(null);
    const started = await invoke<ProgressEvent>("start_batch", {
      config: {
        printer,
        timing: {
          post_job_delay_secs: parseNonNegativeInt(delayInput, 5),
          poll_interval_ms: 1000,
          job_timeout_secs: 600,
          continue_on_error: continueCheckbox.checked,
          copies: Math.max(1, parseNonNegativeInt(copiesInput, 1)),
        },
        page_size: localePageSize(),
        per_job_delays: perJobDelays,
      },
    });
    render(started);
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

async function init(): Promise<void> {
  try {
    render(await invoke<ProgressEvent>("get_snapshot"));
  } catch (err) {
    showNotice(`Could not load initial state: ${errorMessage(err)}`);
  }

  await listen<ProgressEvent>("batch://progress", (event) => {
    render(event.payload);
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
    // Drag & drop is progressive enhancement; the picker buttons always work.
  }

  refreshPrintersBtn.addEventListener("click", () => void refreshPrinters());
  addFilesBtn.addEventListener("click", () => void pickFiles());
  addFolderBtn.addEventListener("click", () => void pickFolder());
  clearBtn.addEventListener("click", () => void clearQueue());
  startBtn.addEventListener("click", () => void startBatch());
  pauseBtn.addEventListener("click", () => {
    void sendControl(snapshot?.is_paused ? "resume_batch" : "pause_batch");
  });
  skipBtn.addEventListener("click", () => void sendControl("skip_cooldown"));
  cancelBtn.addEventListener("click", () => void sendControl("cancel_batch"));

  void loadWarnings();
  void refreshPrinters();
}

void init();
