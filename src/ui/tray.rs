use super::settings::{append_submenu, create_settings_submenu, handle_settings_command};
use super::*;

pub(super) fn toggle_window(hwnd: HWND) {
    unsafe {
        if IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_HIDE);
        } else {
            restore_window(hwnd);
        }
    }
}

pub(super) fn restore_window(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = ShowWindow(hwnd, SW_RESTORE);
        center_window(hwnd, true);
        let _ = SetForegroundWindow(hwnd);
        if let Some(state) = APP.get() {
            if let Some(search) = state.lock().expect("application state").search {
                let search = HWND(search as *mut _);
                let _ = SetFocus(search);
                let _ = SendMessageW(search, EM_SETSEL, WPARAM(0), LPARAM(-1));
            }
        }
    }
}

fn add_tray_icon(hwnd: HWND) -> windows::core::Result<()> {
    let icon = unsafe { LoadIconW(None, IDI_APPLICATION)? };
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY_CALLBACK,
        hIcon: icon,
        ..Default::default()
    };
    let tooltip = wide(&localized("app_name"));
    let length = tooltip.len().min(data.szTip.len() - 1);
    data.szTip[..length].copy_from_slice(&tooltip[..length]);
    if !unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool() {
        return Err(windows::core::Error::from_win32());
    }
    Ok(())
}

pub(super) fn attempt_tray_icon(hwnd: HWND) -> bool {
    match add_tray_icon(hwnd) {
        Ok(()) => {
            let _ = unsafe { KillTimer(hwnd, TIMER_TRAY_RETRY) };
            if let Some(app) = APP.get() {
                let mut app = app.lock().expect("application state");
                app.tray_icon_failures = 0;
                app.tray_error_shown = false;
            }
            true
        }
        Err(error) => {
            let (failures, should_show_error) = if let Some(app) = APP.get() {
                let mut app = app.lock().expect("application state");
                app.tray_icon_failures = app.tray_icon_failures.saturating_add(1);
                let should_show_error =
                    app.tray_icon_failures >= TRAY_RETRY_NOTICE_AFTER && !app.tray_error_shown;
                if should_show_error {
                    app.tray_error_shown = true;
                }
                (app.tray_icon_failures, should_show_error)
            } else {
                (TRAY_RETRY_NOTICE_AFTER, true)
            };

            if unsafe { SetTimer(hwnd, TIMER_TRAY_RETRY, TRAY_RETRY_INTERVAL_MS, None) } == 0 {
                let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
                center_window(hwnd, true);
                show_window_creation_error(hwnd, windows::core::Error::from_win32());
                return false;
            }

            // A tray notification can fail during Explorer startup or when the
            // shell is unavailable. Do not leave an elevated/background instance
            // invisible in that case; it can still be used until the tray retries.
            let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
            center_window(hwnd, true);

            if should_show_error && failures >= TRAY_RETRY_NOTICE_AFTER {
                let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
                center_window(hwnd, true);
                // Tray registration is optional. Keep the main window usable when
                // Explorer is temporarily unavailable instead of surfacing a
                // blocking error every time tray setup is retried.
                let _ = error;
            }
            false
        }
    }
}

pub(super) fn remove_tray_icon(hwnd: HWND) {
    let data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        ..Default::default()
    };
    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
}

pub(super) fn show_tray_menu(hwnd: HWND) {
    let menu = match unsafe { CreatePopupMenu() } {
        Ok(menu) => menu,
        Err(error) => {
            show_window_creation_error(hwnd, error);
            return;
        }
    };
    let show_label = wide(&localized("show"));
    let exit_label = wide(&localized("exit"));
    let settings = {
        let app = APP
            .get()
            .expect("application state")
            .lock()
            .expect("application state");
        let locale = app.locale.as_ref().expect("application locale");
        let config = app.config.as_ref().expect("application config");
        create_settings_submenu(locale, config)
    };
    let settings = match settings {
        Ok(settings) => settings,
        Err(error) => {
            let _ = unsafe { DestroyMenu(menu) };
            show_window_creation_error(hwnd, error);
            return;
        }
    };
    let settings_text = localized("settings");
    let settings_result = unsafe {
        AppendMenuW(menu, MF_STRING, TRAY_MENU_SHOW, PCWSTR(show_label.as_ptr()))
            .and_then(|_| AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()))
            .and_then(|_| append_submenu(menu, settings, &settings_text))
    };
    if let Err(error) = settings_result {
        let _ = unsafe { DestroyMenu(settings) };
        let _ = unsafe { DestroyMenu(menu) };
        show_window_creation_error(hwnd, error);
        return;
    }
    let menu_result = unsafe {
        AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())
            .and_then(|_| AppendMenuW(menu, MF_STRING, TRAY_MENU_EXIT, PCWSTR(exit_label.as_ptr())))
    };
    if let Err(error) = menu_result {
        let _ = unsafe { DestroyMenu(menu) };
        show_window_creation_error(hwnd, error);
        return;
    }

    let mut point = POINT::default();
    if let Err(error) = unsafe { GetCursorPos(&mut point) } {
        let _ = unsafe { DestroyMenu(menu) };
        show_window_creation_error(hwnd, error);
        return;
    }
    unsafe {
        let _ = SetForegroundWindow(hwnd);
    }
    let command = unsafe {
        TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            hwnd,
            None,
        )
    }
    .0 as usize;
    let _ = unsafe { DestroyMenu(menu) };
    let _ = unsafe { PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0)) };

    match command {
        TRAY_MENU_SHOW => restore_window(hwnd),
        TRAY_MENU_EXIT => unsafe {
            let _ = DestroyWindow(hwnd);
        },
        _ => handle_settings_command(hwnd, command),
    }
}
