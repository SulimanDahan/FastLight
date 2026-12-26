# Fast Light

Fast Light is a native Win32 file-search prototype written in Rust. Its floating search window uses a Windows 10/11-inspired layout, Windows Common Controls 6 with the Explorer visual style, rounded DWM corners, and the system accent color. It enumerates NTFS records through `FSCTL_ENUM_USN_DATA`, builds an in-memory filename index, and searches Unicode filenames without filesystem access in the query path.

## Build on Windows

Install the Rust MSVC toolchain and the Windows SDK, then build for Windows 10/11 x64:

```powershell
rustup target add x86_64-pc-windows-msvc
cargo build --release --target x86_64-pc-windows-msvc
```

The executable is `target\x86_64-pc-windows-msvc\release\FastLight.exe`. Copy the `locales` directory next to the executable. No installer is needed. NTFS volume access may require running with sufficient permissions; inaccessible volumes are reported in the application.

## Developer guide

### Architecture

Fast Light is a native Win32 application with a small, intentionally independent module layout:

| Module | Responsibility |
| --- | --- |
| `src/main.rs` | Defines the Windows/non-Windows entry points and startup error handling. |
| `src/background.rs` | Owns indexing/search workers, search cancellation, and the event channel exposed to the UI. |
| `src/mft.rs` | Opens NTFS volumes and enumerates filenames with `FSCTL_GET_NTFS_VOLUME_DATA` and `FSCTL_ENUM_USN_DATA`. |
| `src/indexer.rs` | Reconstructs full paths from NTFS parent references and represents indexed files. |
| `src/search.rs` | Builds the in-memory FST/trigram index and performs normalized, cancellable searches. |
| `src/ui.rs` | Owns the Win32 window, message loop, hotkeys, and shared UI state. |
| `src/ui/results.rs` | Creates the results view, debounces searches, and renders background events. |
| `src/ui/settings.rs` | Builds the settings menu and applies language, appearance, startup, and hotkey changes. |
| `src/ui/theme.rs` | Reads the configured/system appearance and applies colors and DWM attributes. |
| `src/ui/tray.rs` | Manages the notification-area icon and its menu. |
| `src/ui/shell.rs` | Opens selected files and forwards native Windows Shell context-menu messages. |
| `src/config.rs` | Loads and saves `%APPDATA%\FastLight\config.json`. |
| `src/i18n.rs` | Loads external locale JSON, detects the Windows UI language, and identifies RTL locales. |
| `build.rs` | Copies locale resources into the build output and embeds the Windows application manifest. |

### Index and search flow

1. `BackgroundService` starts `mft::enumerate_all_volumes` on an indexing worker and exposes its progress/error events to the UI.
2. `mft::enumerate_volume` opens each available volume and reads USN records in batches.
3. `indexer::build_paths` resolves every file-reference number to its parent chain and produces a complete Windows path.
4. `search::SearchIndex::replace` stores the entries and builds a prefix FST plus a trigram candidate map.
5. The UI debounces input and submits query/revision pairs to `BackgroundService`, which performs cancellable searches and publishes results; the UI only updates the result rows.

Searches normalize text before matching. The normalizer lowercases Unicode text, removes Arabic diacritics, and maps common Arabic letter variants. Queries use a prefix FST for fast starts-with matching, trigram intersections for substring matching, and `*`/`?` wildcard matching.

### Threading model

The UI owns a `BackgroundService` handle but does not create worker threads or access the search index. The service runs indexing and search independently, communicates through crossbeam events, and owns the shared cancellation flag. When a newer query starts, the service cancels the older search before starting the replacement.

### Configuration

The configuration file is a flat JSON object at `%APPDATA%\FastLight\config.json`:

```json
{
  "language": "en",
  "followSystemLanguage": true,
  "hotkey": "DoubleAlt",
  "startWithWindows": true,
  "startMinimizedToTray": true,
  "closeToTrayOnClose": true
}
```

Missing keys receive defaults. `startWithWindows` controls whether Fast Light is registered to launch at sign-in. `closeToTrayOnClose` controls whether closing the window keeps the app in the notification area (`true`) or exits completely (`false`). Locale resources are flat JSON objects in `locales/*.json`; keys are looked up by the UI and fallback to the key itself if a translation is unavailable.

### Validation

Run the native Windows cross-target checks when the MSVC toolchain and Windows SDK are available:

```powershell
rustup target add x86_64-pc-windows-msvc
cargo test --target x86_64-pc-windows-msvc
cargo build --release --target x86_64-pc-windows-msvc
```

On a non-Windows host, `cargo test` still validates index/search unit tests where possible, while the Win32 modules are excluded.

## Current functionality

- Native Win32 search window with a live query field and result list.
- Initial NTFS filename enumeration on available drive letters C: through Z: using `FSCTL_GET_NTFS_VOLUME_DATA` and `FSCTL_ENUM_USN_DATA` (no directory-tree walk).
- Indexing progress reports the live NTFS record count and the final search-index build stage; path reconstruction and index construction avoid repeated filename allocations where possible.
- In-memory prefix FST and trigram candidate index, case-insensitive search, wildcard matching, and Arabic diacritic/Alef/Yeh/Teh Marbuta normalization.
- Debounced, cancellable background searches; result rows include the file name, path, and size.
- Global show/hide shortcuts are selectable: Alt+Space, double-press Ctrl, double-press Shift, or double-press Alt (default). The double-tap listener only activates the selected modifier shortcut.
- A notification-area icon keeps the app running when its window is minimized or closed; registration is retried if Explorer is not ready and restored after Explorer restarts.
- Right-click a result to open the native Windows Shell context menu.
- The window has no menu bar. Settings are available from the notification-area icon; they change the interface language or follow Windows, toggle launch at sign-in and minimized startup, and choose whether closing the window keeps Fast Light in the background or exits completely. Changes are saved in `%APPDATA%\FastLight\config.json`.
- Appearance can follow the Windows app theme or be forced to light or dark. Window surfaces use the Windows accent color, rounded Windows 11 corners, and refresh when system colors change; the native controls preserve familiar Windows interaction patterns.
- Windows startup integration is enabled by default and launches Fast Light hidden in the notification area. The `startWithWindows` and `startMinimizedToTray` values in `%APPDATA%\FastLight\config.json` control this behavior. Because the app requests administrator privileges, Windows may require UAC confirmation at sign-in; if elevation is canceled or blocked, it cannot create a tray icon.
- UTF-8 external locale resources for Arabic, English, French, German, Spanish, Hindi, Japanese, Korean, Russian, Turkish, Persian, Urdu, Simplified Chinese, and Traditional Chinese. The Windows UI language selects the initial locale; RTL window layout is enabled for Arabic, Persian, and Urdu.
- Double-click a result to open the indexed path.

## Limitations

This initial version does not yet include continuous USN-journal change tracking, fuzzy/transliteration search, or clipboard actions. Performance targets (including one million records in under one second, sub-5 ms search, and under 15 MB idle memory) require measurement on supported Windows hardware and are not guaranteed here.

The Windows target can be type-checked in this workspace, but its runtime behavior still needs verification on Windows.
