You are a senior Rust & Windows Systems Engineer. Build **Fast Light**, an ultra-lightweight, portable, real-time NTFS file search utility for Windows (similar to *Everything* and *PowerToys Run*) written in pure Rust using native Win32 APIs, with first-class Arabic, RTL, and multilingual support.

---

### 1. Project Identity & Build Targets
- **Project / App Name:** Fast Light
- **Executable Name:** `FastLight.exe`
- **Window Title:** `Fast Light - Search Files Instantly`
- **Language & Toolchain:** Rust (Edition 2021), target `x86_64-pc-windows-msvc`
- **Build Command:** `cargo build --release` (with LTO, `opt-level = "z"` or `"s"`, `codegen-units = 1`, `strip = true`)
- **Compatibility:** Windows 10, Windows 11, Windows 11 LTSC (100% portable single `.exe` + `/locales` folder, no installer).
- **Privileges:** Include a Windows UAC manifest (`build.rs` + `app.manifest` with `requireAdministrator`) since direct NTFS MFT / USN Journal access via `DeviceIoControl` requires elevation.

### 2. Strict Tech Stack & Performance Budgets
- **UI Framework:** **Pure Win32 API** via the `windows` crate ONLY. No Electron, WebView2, Tauri, or heavy GUI frameworks.
- **Allowed Dependencies:**
  - `windows` (with required `Win32_*` features for FileSystem, IO, Ioctl, UI, GDI, DWM, Globalization, Shell)
  - `fst` & `memmap2` (for compressed, memory-mapped prefix/automaton indexing)
  - `crossbeam-channel` (for lock-free background indexing/USN threads to UI communication)
  - `global-hotkey` & `tray-icon` (for system-wide shortcuts and system tray)
  - `serde` & `serde_json` (for `config.json` and `locales/*.json`)
- **Performance & Footprint Targets:**
  - Indexing speed: ~1,000,000 files in `< 1s` on NVMe SSD.
  - Search latency: `< 5ms` (in-RAM only, zero disk I/O during queries).
  - Startup time: `< 200ms` | Idle CPU: `0%` | Binary size: `< 3MB` | Minimal RAM footprint using packed byte arenas (avoid per-file heap `String` allocations).

### 3. Core Architecture & Modules

#### A. NTFS MFT Scanner (`src/mft.rs`)
- Auto-detect fixed NTFS drives (`C:\`, `D:\`, `E:\`, etc.) using `GetLogicalDrives` and `GetDriveTypeW` + `GetVolumeInformationW`.
- Open volume handles (`\\.\C:`) with `CreateFileW` and read MFT records directly using `DeviceIoControl` with `FSCTL_GET_NTFS_VOLUME_DATA` and `FSCTL_ENUM_USN_DATA` (do NOT use `WalkDir` or `FindFirstFile`).
- Reconstruct full parent-child directory paths in memory using File Reference Numbers (`FileReferenceNumber` -> `ParentFileReferenceNumber` map).

#### B. Real-Time USN Journal Watcher (`src/usn.rs`)
- Query and monitor each NTFS volume's USN Change Journal in a background thread using `FSCTL_QUERY_USN_JOURNAL` and `FSCTL_READ_USN_JOURNAL`.
- Handle `USN_REASON_FILE_CREATE`, `USN_REASON_FILE_DELETE`, `USN_REASON_RENAME_OLD_NAME`, and `USN_REASON_RENAME_NEW_NAME` to update the in-memory index instantaneously without rescanning.

#### C. Hybrid Search Engine & Linguistic Pipeline (`src/indexer.rs`, `src/search.rs`)
- **Hybrid Index:** Since `fst` is immutable once built, combine a bulk `fst` / Trie index for the initial MFT snapshot with a fast mutable delta overlay (hash/radix index) for live USN updates, compacting in the background when idle.
- **Text Normalization:**
  - Unicode case-folding for all scripts.
  - **Arabic Normalization:** Strip Tashkeel/diacritics (`U+064B..U+065F`, `U+0670`), unify Alef (`أ إ آ ٱ` -> `ا`), unify Alef Maksura (`ى` -> `ي`), and normalize Teh Marbuta (`ة` -> `ه`) so searching `"احمد"` matches `"أحمد"` and `"أَحْمَد"`.
  - **Phonetic Transliteration:** Built-in lightweight rule-based Latin-to-Arabic phonetic mapper so typing `"ahmed"` matches `"أحمد"` and `"salam"` matches `"سلام"`.
  - **Mixed-Language & CJK Support:** Tokenize CJK (Chinese/Japanese/Korean) by character n-grams; support mixed Arabic+English filenames seamlessly (e.g., `"تقرير Report 2024.pdf"`).
- **Query Syntax:** Support wildcard (`*`, `?`), fuzzy/subsequence matching, and inline filters (`ext:pdf`, `size:>10mb`, `dm:today`, `folder:projects`).

#### D. Multilingual & Full RTL Engine (`src/i18n.rs`, `locales/*.json`)
- Load all UI strings from external JSON files in `/locales/` (`ar.json`, `en.json`, `fr.json`, `de.json`, `es.json`, `zh.json`, `ru.json`, `tr.json`, `fa.json`, `ur.json`, `hi.json`). Zero hardcoded UI strings in Rust code.
- Auto-detect Windows UI language via `GetUserDefaultUILanguage()` when `"follow_system_language": true` (default ON). Support live language switching in Settings without restarting.
- **True RTL Support:** When `ar`, `fa`, `he`, or `ur` is active, apply `WS_EX_LAYOUTRTL` and `WS_EX_RTLREADING` to mirror the window layout, right-align inputs/columns, and move the scrollbar to the left—while explicitly isolating file paths and file sizes with Unicode LRI/PDI markers (`\u{2066}...\u{2069}`) so paths remain LTR.
- **Font Fallback:** Use DirectWrite/GDI font fallback (`Segoe UI`, `Tahoma`, `Noto Naskh Arabic`, `Noto Sans CJK`) to guarantee proper Arabic shaping and ligatures.

#### E. Win32 Dark UI, Global Hotkeys & Tray (`src/ui.rs`, `src/hotkey.rs`, `src/config.rs`)
- **Window:** `800x500` centered borderless/minimal window with PowerToys Run-inspired dark theme (`DwmSetWindowAttribute` with `DWMWA_USE_IMMERSIVE_DARK_MODE`, custom `WM_CTLCOLOREDIT`, and owner-drawn controls).
- **Virtual ListView (`LVS_OWNERDATA`):** Essential to render up to 1,000,000+ results with `< 5ms` scroll/filter latency and minimal RAM. Columns: Name, Path, Size, Date Modified.
- **Keyboard & Context Menu:** `Up/Down` navigation, `Enter` to open (`ShellExecuteW`), `Ctrl+C` to copy path, `Esc` to hide to tray. Right-click context menu: *Open*, *Open Location* (`explorer.exe /select,`), *Copy Path*, *Delete* (to Recycle Bin via `SHFileOperationW`/`IFileOperation`).
- **Hotkeys & Tray:**
  - Global hotkeys: `Alt + Space` (primary) and `Ctrl + Alt + F` (backup) to toggle visibility, center window, bring to foreground (`SetForegroundWindow`), focus search box, and select all text. Detect hotkey registration conflicts and warn the user.
  - System Tray icon (custom GDI-drawn lightning + feather icon) with left-click toggle, double-click focus, and right-click menu (*Open Fast Light*, *Settings*, *Language*, *Change Hotkey*, *Exit*).
  - Settings dialog: Language selector (native names), custom hotkey recorder, *"Follow System Language"*, *"Start Minimized to Tray"* (default ON), *"Start with Windows"* (Registry `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`), and *"Create Desktop Shortcut"* with custom shortcut key.
  - Persist settings in `config.json`.

### 4. Project Structure
```text
FastLight/
├── Cargo.toml
├── build.rs
├── app.manifest
├── README.md
├── locales/
│   ├── ar.json
│   └── en.json
└── src/
    ├── main.rs       # Entry point, message loop, lifecycle
    ├── config.rs     # JSON config persistence & startup registry
    ├── i18n.rs       # Locale loader, live switching, RTL helpers
    ├── mft.rs        # Direct NTFS MFT parser via DeviceIoControl
    ├── usn.rs        # Real-time USN Journal monitor
    ├── indexer.rs    # Packed string arena + FST/delta index builder
    ├── search.rs     # Tokenizer, Arabic normalizer, transliteration, filters
    ├── hotkey.rs     # Global hotkeys, conflict check, tray icon & menu
    └── ui.rs         # Dark Win32 window, Virtual ListView, Settings dialog
