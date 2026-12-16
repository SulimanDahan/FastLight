#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
mod config;
#[cfg(windows)]
mod i18n;
mod indexer;
#[cfg(windows)]
mod mft;
mod search;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
fn main() {
    if let Err(error) = ui::run() {
        eprintln!("Fast Light could not start: {error}");
        show_startup_error(&error.to_string());
        std::process::exit(1);
    }
}

#[cfg(windows)]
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
fn main() {
    eprintln!("Fast Light is a native Windows application. Build it on Windows for x86_64-pc-windows-msvc.");
}
