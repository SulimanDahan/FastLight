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
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Fast Light is a native Windows application. Build it on Windows for x86_64-pc-windows-msvc.");
}
