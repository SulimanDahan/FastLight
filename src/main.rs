//! Fast Light entry point.
//!
//! The binary dispatches to a native Win32 application on Windows and emits
//! a clear unsupported-platform message for other targets.

#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
mod background;
mod config;
mod hotkey;
#[cfg(windows)]
mod i18n;
mod indexer;
#[cfg(windows)]
mod mft;
mod search;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
/// Starts the native application or exits with a Win32 error dialog.
fn main() {
    if let Err(error) = ui::run() {
        eprintln!("Fast Light could not start: {error}");
        show_startup_error(&error.to_string());
        std::process::exit(1);
    }
}

#[cfg(windows)]
/// Shows a modal startup error after the application fails before its main window opens.
fn show_startup_error(message: &str) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        core::PCWSTR,
        Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK},
    };

    fn wide(value: &str) -> Vec<u16> {
        OsStr::new(value).encode_wide().chain(Some(0)).collect()
    }

    let message = wide(message);
    let title = wide("Fast Light");
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(message.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(windows))]
/// Prints the native-Windows requirement for unsupported build targets.
fn main() {
    eprintln!("Fast Light is a native Windows application. Build it on Windows for x86_64-pc-windows-msvc.");
}
