use super::*;

pub(super) fn create_results_view(parent: HWND) -> windows::core::Result<HWND> {
    let list = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("SysListView32"),
            w!(""),
            WS_CHILD
                | WS_VISIBLE
                | WS_VSCROLL
                | WS_TABSTOP
                | WINDOW_STYLE(LVS_REPORT | LVS_SHOWSELALWAYS | LVS_SINGLESEL),
            CONTENT_MARGIN,
            RESULTS_TOP,
            WINDOW_WIDTH - CONTENT_MARGIN * 2,
            WINDOW_HEIGHT - RESULTS_TOP - BOTTOM_MARGIN,
            parent,
            HMENU(ID_RESULTS as *mut _),
            HINSTANCE::default(),
            None,
        )
    }?;
    unsafe { SetWindowTheme(list, w!("Explorer"), PCWSTR::null())? };
    let extended_style = LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER;
    let _ = unsafe {
        SendMessageW(
            list,
            LVM_SETEXTENDEDLISTVIEWSTYLE,
            WPARAM(extended_style as usize),
            LPARAM(extended_style as isize),
        )
    };
    let colors = theme_colors();
    for (message, color) in [
        (LVM_SETBKCOLOR, colors.window),
        (LVM_SETTEXTBKCOLOR, colors.window),
        (LVM_SETTEXTCOLOR, colors.text),
    ] {
        let _ = unsafe { SendMessageW(list, message, WPARAM(0), LPARAM(color.0 as isize)) };
    }

    for (index, (key, width)) in [("file_name", 220), ("file_path", 412), ("file_size", 120)]
        .into_iter()
        .enumerate()
    {
        let mut title = wide(&localized(key));
        let mut column = LVCOLUMNW {
            mask: LVCF_TEXT | LVCF_WIDTH,
            cx: width,
            pszText: PWSTR(title.as_mut_ptr()),
            iSubItem: index as i32,
            ..Default::default()
        };
        let inserted = unsafe {
            SendMessageW(
                list,
                LVM_INSERTCOLUMNW,
                WPARAM(index),
                LPARAM(&mut column as *mut LVCOLUMNW as isize),
            )
        };
        if inserted.0 < 0 {
            return Err(windows::core::Error::from_win32());
        }
    }
    let header = unsafe { SendMessageW(list, LVM_GETHEADER, WPARAM(0), LPARAM(0)) };
    if header.0 != 0 {
        let _ = unsafe { ShowWindow(HWND(header.0 as *mut _), SW_HIDE) };
    }

    Ok(list)
}

pub(super) fn schedule_search(hwnd: HWND) {
    if let Some(app) = APP.get() {
        let mut app = app.lock().expect("application state");
        app.search_revision = app.search_revision.wrapping_add(1);
        if let Some(background) = app.background.as_ref() {
            background.cancel_search();
        }
    }

    unsafe {
        let _ = KillTimer(hwnd, TIMER_SEARCH);
        let _ = SetTimer(hwnd, TIMER_SEARCH, SEARCH_DEBOUNCE_MS, None);
    }
}

pub(super) fn clear_results() {
    let Some(app) = APP.get() else { return };
    let mut app = app.lock().expect("application state");
    if let Some(results) = app.results {
        let _ = unsafe {
            SendMessageW(
                HWND(results as *mut _),
                LVM_DELETEALLITEMS,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
    app.result_rows.clear();
    if let Some(status) = app.status {
        let text = app
            .locale
            .as_ref()
            .map(|locale| locale.text("search_hint"))
            .unwrap_or("search_hint");
        set_status_text(status, text, true);
    }
}

pub(super) fn start_search(hwnd: HWND) {
    let Some(app) = APP.get() else { return };
    let search = {
        let app = app.lock().expect("application state");
        if !app.index_ready {
            return;
        }
        let Some(search) = app.search else { return };
        HWND(search as *mut _)
    };

    let length = unsafe { GetWindowTextLengthW(search) };
    let mut text = vec![0u16; length as usize + 1];
    unsafe {
        let _ = GetWindowTextW(search, &mut text);
    }
    let query = String::from_utf16_lossy(&text[..length as usize]);
    if query.trim().is_empty() {
        clear_results();
        return;
    }

    let revision = app.lock().expect("application state").search_revision;
    if let Some(status) = APP
        .get()
        .and_then(|state| state.lock().ok())
        .and_then(|state| state.status)
    {
        set_status_text(status, &localized("searching_query"), true);
    }
    let result = {
        let app = app.lock().expect("application state");
        match app.background.as_ref() {
            Some(background) => background.search(query, revision),
            None => Err(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "background service is unavailable",
            )),
        }
    };
    if let Err(error) = result {
        show_window_creation_error(
            hwnd,
            windows::core::Error::new(
                windows::core::HRESULT(0x8000_4005u32 as i32),
                error.to_string(),
            ),
        );
    }
}

fn display_results(results: HWND, entries: Vec<FileEntry>) -> Vec<FileEntry> {
    let _ = unsafe { SendMessageW(results, WM_SETREDRAW, WPARAM(0), LPARAM(0)) };
    let _ = unsafe { SendMessageW(results, LVM_DELETEALLITEMS, WPARAM(0), LPARAM(0)) };
    let mut visible_entries = Vec::with_capacity(entries.len());
    for entry in entries {
        let mut name = wide(&entry.name);
        let mut item = LVITEMW {
            mask: LVIF_TEXT,
            iItem: visible_entries.len() as i32,
            pszText: PWSTR(name.as_mut_ptr()),
            ..Default::default()
        };
        let inserted = unsafe {
            SendMessageW(
                results,
                LVM_INSERTITEMW,
                WPARAM(0),
                LPARAM(&mut item as *mut LVITEMW as isize),
            )
        };
        if inserted.0 < 0 {
            continue;
        }

        for (sub_item, value) in [(1, entry.path.clone()), (2, format_file_size(entry.size))] {
            let mut value = wide(&value);
            let mut item = LVITEMW {
                mask: LVIF_TEXT,
                iSubItem: sub_item,
                pszText: PWSTR(value.as_mut_ptr()),
                ..Default::default()
            };
            let _ = unsafe {
                SendMessageW(
                    results,
                    LVM_SETITEMTEXTW,
                    WPARAM(inserted.0 as usize),
                    LPARAM(&mut item as *mut LVITEMW as isize),
                )
            };
        }
        visible_entries.push(entry);
    }
    let _ = unsafe { SendMessageW(results, WM_SETREDRAW, WPARAM(1), LPARAM(0)) };
    let _ = unsafe { InvalidateRect(results, None, true) };
    visible_entries
}

fn update_index_status(app: &AppState, count: usize, building: bool) {
    let Some(status) = app.status else {
        return;
    };
    let key = if building {
        "indexing_building"
    } else {
        "indexing_progress"
    };
    let message = app
        .locale
        .as_ref()
        .map(|locale| locale.text(key))
        .unwrap_or(key)
        .replace("{count}", &count.to_string());
    set_status_text(status, &message, true);
}

pub(super) fn poll_background(hwnd: HWND) {
    let Some(app) = APP.get() else { return };
    loop {
        let event = app
            .lock()
            .expect("application state")
            .background
            .as_ref()
            .and_then(|background| background.try_recv().ok());
        let Some(event) = event else {
            break;
        };
        match event {
            BackgroundEvent::IndexingProgress(count) => {
                let app = app.lock().expect("application state");
                update_index_status(&app, count, false);
            }
            BackgroundEvent::IndexingBuilding(count) => {
                let app = app.lock().expect("application state");
                update_index_status(&app, count, true);
            }
            BackgroundEvent::IndexingError(message) => {
                let app = app.lock().expect("application state");
                let text = wide(&message);
                let app_name = wide(
                    app.locale
                        .as_ref()
                        .map(|locale| locale.text("app_name"))
                        .unwrap_or("app_name"),
                );
                unsafe {
                    let _ = MessageBoxW(
                        hwnd,
                        PCWSTR(text.as_ptr()),
                        PCWSTR(app_name.as_ptr()),
                        MB_OK | MB_ICONWARNING,
                    );
                }
            }
            BackgroundEvent::IndexReady => {
                app.lock().expect("application state").index_ready = true;
                schedule_search(hwnd);
            }
            BackgroundEvent::SearchComplete { revision, entries } => {
                let mut app = app.lock().expect("application state");
                if app.search_revision != revision {
                    continue;
                }
                let Some(results) = app.results else {
                    continue;
                };
                let empty = entries.is_empty();
                app.result_rows = display_results(HWND(results as *mut _), entries);
                if let Some(status) = app.status {
                    let text = if empty {
                        app.locale
                            .as_ref()
                            .map(|locale| locale.text("no_results"))
                            .unwrap_or("no_results")
                    } else {
                        ""
                    };
                    set_status_text(status, text, empty);
                }
            }
        };
    }
}
