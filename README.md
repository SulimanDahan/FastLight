# Fast Light

Fast Light is a native Win32 file-search prototype written in Rust. It enumerates NTFS records through `FSCTL_ENUM_USN_DATA`, builds an in-memory filename index, and searches Unicode filenames without filesystem access in the query path.

## Build on Windows

Install the Rust MSVC toolchain and the Windows SDK, then build for Windows 10/11 x64:

```powershell
rustup target add x86_64-pc-windows-msvc
cargo build --release --target x86_64-pc-windows-msvc
```

The executable is `target\x86_64-pc-windows-msvc\release\FastLight.exe`. Copy the `locales` directory next to the executable. No installer is needed. NTFS volume access may require running with sufficient permissions; inaccessible volumes are reported in the application.

## Current functionality

- Native Win32 search window with a live query field and result list.
- Initial NTFS filename enumeration on available drive letters C: through Z: using `FSCTL_GET_NTFS_VOLUME_DATA` and `FSCTL_ENUM_USN_DATA` (no directory-tree walk).
- In-memory prefix FST and trigram candidate index, case-insensitive search, wildcard matching, and Arabic diacritic/Alef/Yeh/Teh Marbuta normalization.
- Alt+Space and Ctrl+Alt+F global show/hide shortcuts; conflicting registrations are reported.
- UTF-8 external locale resources for Arabic, English, French, German, Spanish, Chinese, Russian, Turkish, Persian, Urdu, and Hindi. The Windows UI language selects the initial locale; RTL window layout is enabled for Arabic, Persian, and Urdu.
- Double-click a result to open the indexed path.

## Limitations

This initial version does not yet include continuous USN-journal change tracking, a tray icon, settings UI/hotkey customization, Windows startup integration, fuzzy/transliteration search, file metadata filters, or context-menu/clipboard actions. The shipped locale resources and persisted configuration are foundations, not a claim that those settings are already exposed in the UI. Performance targets (including one million records in under one second, sub-5 ms search, and under 15 MB idle memory) require measurement on supported Windows hardware and are not guaranteed here.

The current execution environment has no Rust toolchain or Windows host, so the Windows binary could not be built or exercised in this workspace.
