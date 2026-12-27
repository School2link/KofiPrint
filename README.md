# KofiPrint — Batch Print

[![CI](https://github.com/School2link/KofiPrint/actions/workflows/ci.yml/badge.svg)](https://github.com/School2link/KofiPrint/actions/workflows/ci.yml)

A cross-platform batch printing desktop application for **Windows and Linux**, written in Rust with [Tauri v2](https://tauri.app/) and a lightweight vanilla TypeScript frontend.

Queue PDF, DOCX, PNG and JPG files, then print them **strictly one at a time, in queue order**, with a configurable post-job cooldown between jobs — a Print Conductor-style workflow for when your printer needs a breath between documents.

## Features

- **Sequential single-lane printing** — files print in exactly the order shown in the queue.
- **Timing engine** — after each job finishes spooling/printing, a countdown (`WaitingCooldown`) runs before the next dispatch. Global delay with optional per-file overrides; live 1-second countdown in the UI.
- **Transport controls** — Start, Pause/Resume (freezes the countdown), Skip Wait, and Cancel.
- **Formats** — `.pdf`, `.docx`, `.png`, `.jpg`/`.jpeg` (spreadsheets and cloud printing intentionally out of scope).
- **Document normalisation** — PDFs pass through untouched; images are centred on an A4/US Letter page (locale-detected, EXIF orientation applied, alpha flattened); `.docx` is converted via headless **LibreOffice**, or on Windows via **Microsoft Word automation** when LibreOffice isn't installed.
- **Resilience** — per-file errors are logged on the row and the batch continues (`Continue on error` toggle); per-batch temp files are always cleaned up.
- **Windows printing** — SumatraPDF CLI when available, shell print-verb fallback otherwise; spool completion is polled via PowerShell `Get-PrintJob`.
- **Linux printing** — CUPS via `lp`/`lpstat`, including job-ID tracking and completion polling.

## Prerequisites

### Windows
- [Rust](https://rustup.rs/) (stable, MSVC toolchain)
- Visual Studio 2022 **Build Tools** with the *Desktop development with C++* workload (MSVC linker + Windows SDK)
- [Node.js](https://nodejs.org/) 22 LTS (frontend bundle only — no bundler framework)
- Microsoft Edge **WebView2** runtime (preinstalled on most Windows 11 systems)
- Optional but recommended: [SumatraPDF](https://www.sumatrapdfreader.org/) for silent PDF printing
- For `.docx`: **LibreOffice** *or* Microsoft Word

### Linux
- Rust stable, Node.js 22 LTS
- Tauri system dependencies, e.g. on Ubuntu/Debian:
  ```bash
  sudo apt-get install -y libwebkit2gtk-4.1-dev build-essential curl wget file \
    libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev
  ```
- LibreOffice (for `.docx`), a CUPS printer (CUPS-PDF works well for testing)

## Build & run

```bash
npm ci            # frontend dependencies (esbuild + Tauri JS APIs)
npm run build     # bundle ui/main.ts -> ui/main.js

cargo install tauri-cli   # once, for release bundles
cargo tauri build         # release installers/bundles
# or development:
cargo run --manifest-path src-tauri/Cargo.toml
```

Maintainers cut a release by pushing a version tag (`v0.1.0`); GitHub Actions then builds **draft** Windows (`.msi`/`-setup.exe`) and Linux (`.deb`/`.AppImage`) installers for review before publishing.

## Test the full loop safely

Use a virtual printer so you don't waste paper:

1. Launch the app, select **Microsoft Print to PDF** (Windows) or **CUPS-PDF** (Linux).
2. Add a couple of PDFs/PNGs (drag & drop, *Add Files…*, or *Add Folder…*).
3. Set the post-job delay to **5 seconds**, press **Start Batch**.
4. Microsoft Print to PDF opens a *Save Print Output As* dialog per job — type a filename and save. Each row should move `Spooling → Cooling down (5s…) → Completed`.
5. Try **Skip Wait** during a cooldown and **Pause** mid-countdown (the timer freezes).

## Development

```bash
cargo test --manifest-path src-tauri/Cargo.toml   # 12 tests
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets
npx tsc --noEmit
```

Tests for external converters (LibreOffice/Word) self-skip when the relevant application isn't installed, so the suite stays green on converter-less machines.

## Project layout

```
batch-print/
├── ui/                 # index.html, styles.css, main.ts (vanilla TS, esbuild)
├── package.json        # frontend build script (esbuild only)
└── src-tauri/
    ├── Cargo.toml
    ├── tauri.conf.json
    └── src/
        ├── models.rs       # PrintJob, JobStatus, TimingConfig, BatchState
        ├── converter.rs    # PDF pass-through, image->PDF, docx (LibreOffice/Word)
        ├── printer/        # PrintBackend trait; windows.rs (PowerShell/Sumatra), linux.rs (CUPS)
        ├── engine.rs       # sequential queue + cooldown state machine (tokio::select!)
        ├── commands.rs     # Tauri IPC commands
        └── error.rs        # structured errors (thiserror)
```

Design decisions taken during implementation — including alternatives considered — are logged in [TASTE-DECISIONS.md](TASTE-DECISIONS.md).

## License

[MIT](LICENSE)
