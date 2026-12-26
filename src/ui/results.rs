use super::*;
use windows::Win32::{
    Foundation::COLORREF,
    Graphics::Gdi::{
        CreatePen, CreateSolidBrush, DeleteObject, GetStockObject, RoundRect, SelectObject,
        SetBkMode, SetTextColor, TextOutW, HGDIOBJ, NULL_BRUSH, PS_SOLID,
    },
    UI::Controls::SetScrollInfo,
    UI::WindowsAndMessaging::{
        GetScrollInfo, SB_LINEDOWN, SB_LINEUP, SB_PAGEDOWN, SB_PAGEUP, SB_THUMBPOSITION,
        SB_THUMBTRACK, SCROLLBAR_COMMAND, SCROLLINFO, SIF_ALL, SIF_PAGE, SIF_POS, SIF_RANGE,
        WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_MOUSEWHEEL, WM_RBUTTONUP, WM_VSCROLL,
    },
};

const RESULT_CLASS: PCWSTR = w!("FastLightTileResults");
const TILE_HEIGHT: i32 = 68;
const TILE_GAP: i32 = 10;
const TILE_TOP: i32 = 12;
const SCROLL_STEP: i32 = TILE_HEIGHT + TILE_GAP;

pub(super) fn create_results_view(parent: HWND) -> windows::core::Result<HWND> {
    let instance = unsafe { GetModuleHandleW(None)? }.into();
    let class = WNDCLASSW {
        style: CS_DBLCLKS,
        hInstance: instance,
        lpszClassName: RESULT_CLASS,
        lpfnWndProc: Some(results_proc),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
        hbrBackground: HBRUSH::default(),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&class) } == 0 {
        return Err(windows::core::Error::from_win32());
    }

    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            RESULT_CLASS,
            w!(""),
            WS_CHILD | WS_VISIBLE | WS_VSCROLL | WS_TABSTOP,
            CONTENT_MARGIN,
            RESULTS_TOP,
            WINDOW_WIDTH - CONTENT_MARGIN * 2,
            WINDOW_HEIGHT - RESULTS_TOP - BOTTOM_MARGIN,
            parent,
            HMENU(ID_RESULTS as *mut _),
            instance,
            None,
        )
    }
}

unsafe extern "system" fn results_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_ERASEBKGND => {
            if system_backdrop_enabled() {
                LRESULT(1)
            } else {
                let hdc = HDC(wparam.0 as *mut _);
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                let _ = FillRect(hdc, &client, window_brush());
                LRESULT(1)
            }
        }
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut paint);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let colors = theme_colors();
            let (entries, first_entry, selected, scroll) = APP
                .get()
                .and_then(|state| state.lock().ok())
                .map(|state| {
                    let first_entry =
                        (state.result_scroll / SCROLL_STEP).saturating_sub(1) as usize;
                    let visible_count = (client.bottom / SCROLL_STEP + 4).max(4) as usize;
                    let entries: Vec<FileEntry> = state
                        .result_rows
                        .iter()
                        .skip(first_entry)
                        .take(visible_count)
                        .cloned()
                        .collect();
                    (
                        entries,
                        first_entry,
                        state.selected_result,
                        state.result_scroll,
                    )
                })
                .unwrap_or_default();
            let old_mode = SetBkMode(hdc, TRANSPARENT);
            let font = GetStockObject(DEFAULT_GUI_FONT);
            let old_font = SelectObject(hdc, font);

            for (offset, entry) in entries.iter().enumerate() {
                let index = first_entry + offset;
                let top = TILE_TOP + index as i32 * SCROLL_STEP - scroll;
                if top + TILE_HEIGHT < 0 || top > client.bottom {
                    continue;
                }
                let is_selected = selected == Some(index);
                let fill = if is_selected {
                    colors.accent
                } else {
                    colors.surface
                };
                let edge = if is_selected {
                    colors.accent
                } else {
                    colors.border
                };
                let brush = CreateSolidBrush(fill);
                let pen = CreatePen(PS_SOLID, 1, edge);
                let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
                let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
                let left = 8;
                let right = (client.right - 8).max(left + 40);
                let _ = RoundRect(hdc, left, top, right, top + TILE_HEIGHT, 12, 12);

                let icon_brush = CreateSolidBrush(if is_selected {
                    COLORREF(0x00ff_ffff)
                } else {
                    colors.window
                });
                let old_icon_brush = SelectObject(hdc, HGDIOBJ(icon_brush.0));
                let old_icon_pen = SelectObject(hdc, GetStockObject(NULL_BRUSH));
                let _ = RoundRect(hdc, left + 14, top + 14, left + 52, top + 52, 9, 9);
                let _ = SelectObject(hdc, old_icon_pen);
                let _ = SelectObject(hdc, old_icon_brush);

                let text_color = if is_selected {
                    COLORREF(0x00ff_ffff)
                } else {
                    colors.text
                };
                let _ = SetTextColor(hdc, text_color);
                draw_text(
                    hdc,
                    left + 64,
                    top + 12,
                    &entry.name,
                    ((right - left - 175) / 8).max(12) as usize,
                );
                let secondary_color = if is_selected {
                    COLORREF(0x00f0_f0_f0)
                } else if colors.dark {
                    COLORREF(0x00b8_b8_b8)
                } else {
                    COLORREF(0x006e_6e_6e)
                };
                let _ = SetTextColor(hdc, secondary_color);
                let isolated_path = format!("\u{2066}{}\u{2069}", entry.path);
                draw_text(
                    hdc,
                    left + 64,
                    top + 39,
                    &isolated_path,
                    ((right - left - 170) / 7).max(16) as usize,
                );
                let size = format_file_size(entry.size);
                draw_text(
                    hdc,
                    (right - (size.chars().count() as i32 * 8) - 18).max(left + 64),
                    top + 39,
                    &size,
                    16,
                );

                let _ = SelectObject(hdc, old_pen);
                let _ = SelectObject(hdc, old_brush);
                let _ = DeleteObject(HGDIOBJ(pen.0));
                let _ = DeleteObject(HGDIOBJ(brush.0));
                let _ = DeleteObject(HGDIOBJ(icon_brush.0));
            }

            let _ = SelectObject(hdc, old_font);
            let _ = SetBkMode(hdc, BACKGROUND_MODE(old_mode as u32));
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        }
        WM_SIZE => {
            update_scrollbar(hwnd);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16 as i32).signum();
            scroll_results(hwnd, -delta * SCROLL_STEP * 3);
            LRESULT(0)
        }
        WM_VSCROLL => {
            let mut info = SCROLLINFO {
                cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                fMask: SIF_ALL,
                ..Default::default()
            };
            let _ = GetScrollInfo(hwnd, SB_VERT, &mut info);
            let next = match SCROLLBAR_COMMAND((wparam.0 & 0xffff) as i32) {
                SB_LINEUP => info.nPos - SCROLL_STEP,
                SB_LINEDOWN => info.nPos + SCROLL_STEP,
                SB_PAGEUP => info.nPos - info.nPage as i32,
                SB_PAGEDOWN => info.nPos + info.nPage as i32,
                SB_THUMBPOSITION | SB_THUMBTRACK => info.nTrackPos,
                _ => info.nPos,
            };
            scroll_results(hwnd, next - info.nPos);
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
            let y = ((lparam.0 >> 16) as i16 as i32) + current_scroll();
            if y >= TILE_TOP {
                let index = ((y - TILE_TOP) / SCROLL_STEP) as usize;
                if y - (TILE_TOP + index as i32 * SCROLL_STEP) < TILE_HEIGHT {
                    select_result(hwnd, index);
                    if message == WM_LBUTTONDBLCLK {
                        shell::open_selected();
                    }
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let y = ((lparam.0 >> 16) as i16 as i32) + current_scroll();
            if y >= TILE_TOP {
                let index = ((y - TILE_TOP) / SCROLL_STEP) as usize;
                if y - (TILE_TOP + index as i32 * SCROLL_STEP) < TILE_HEIGHT {
                    select_result(hwnd, index);
                    if let Ok(parent) = GetParent(hwnd) {
                        if let Err(error) = shell::show_selected_context_menu(parent) {
                            show_window_creation_error(parent, error);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

fn draw_text(hdc: HDC, x: i32, y: i32, text: &str, max_chars: usize) {
    let clipped = text.chars().take(max_chars).collect::<String>();
    let text = wide(&clipped);
    unsafe {
        let _ = TextOutW(hdc, x, y, &text[..text.len().saturating_sub(1)]);
    }
}

pub(super) fn resize_results(hwnd: HWND) {
    update_scrollbar(hwnd);
    unsafe {
        let _ = InvalidateRect(hwnd, None, true);
    }
}

fn update_scrollbar(hwnd: HWND) {
    let mut client = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut client) };
    let Some(app) = APP.get() else { return };
    let mut app = app.lock().expect("application state");
    let content_height = TILE_TOP + app.result_rows.len() as i32 * SCROLL_STEP;
    let max_scroll = (content_height - client.bottom).max(0);
    app.result_scroll = app.result_scroll.clamp(0, max_scroll);
    let info = SCROLLINFO {
        cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
        fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
        nMin: 0,
        nMax: content_height.saturating_sub(1).max(0),
        nPage: client.bottom.max(0) as u32,
        nPos: app.result_scroll,
        ..Default::default()
    };
    unsafe {
        let _ = SetScrollInfo(hwnd, SB_VERT, &info, true);
    }
}

fn current_scroll() -> i32 {
    APP.get()
        .and_then(|state| state.lock().ok())
        .map(|state| state.result_scroll)
        .unwrap_or(0)
}

fn scroll_results(hwnd: HWND, delta: i32) {
    if let Some(app) = APP.get() {
        let mut app = app.lock().expect("application state");
        app.result_scroll = (app.result_scroll + delta).max(0);
    }
    update_scrollbar(hwnd);
    unsafe {
        let _ = InvalidateRect(hwnd, None, true);
    }
}

fn select_result(hwnd: HWND, index: usize) {
    let Some(app) = APP.get() else { return };
    {
        let mut app = app.lock().expect("application state");
        if index >= app.result_rows.len() {
            return;
        }
        app.selected_result = Some(index);
    }
    ensure_selection_visible(hwnd, index);
    unsafe {
        let _ = InvalidateRect(hwnd, None, true);
    }
}

fn ensure_selection_visible(hwnd: HWND, index: usize) {
    let mut client = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut client) };
    let top = TILE_TOP + index as i32 * SCROLL_STEP;
    let bottom = top + TILE_HEIGHT;
    let scroll = current_scroll();
    if top - scroll < 0 {
        scroll_results(hwnd, top - scroll);
    } else if bottom - scroll > client.bottom {
        scroll_results(hwnd, bottom - scroll - client.bottom);
    }
}

pub(super) fn move_selection(delta: i32) {
    let Some(app) = APP.get() else { return };
    let results = {
        let mut app = app.lock().expect("application state");
        if app.result_rows.is_empty() {
            return;
        }
        let last = app.result_rows.len() - 1;
        let index = app.selected_result.unwrap_or(0);
        let index = if delta < 0 {
            index.saturating_sub(delta.unsigned_abs() as usize)
        } else {
            (index + delta as usize).min(last)
        };
        app.selected_result = Some(index);
        app.results
    };
    if let Some(results) = results {
        let results = HWND(results as *mut _);
        let index = app
            .lock()
            .expect("application state")
            .selected_result
            .unwrap_or(0);
        ensure_selection_visible(results, index);
        unsafe {
            let _ = InvalidateRect(results, None, true);
        }
    }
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
    let (results, status) = {
        let mut app = app.lock().expect("application state");
        app.result_rows.clear();
        app.selected_result = None;
        app.result_scroll = 0;
        (app.results, app.status)
    };
    if let Some(results) = results {
        resize_results(HWND(results as *mut _));
    }
    if let Some(status) = status {
        let app = app.lock().expect("application state");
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
                let (results, status, empty) = {
                    let mut app = app.lock().expect("application state");
                    if app.search_revision != revision {
                        continue;
                    }
                    app.result_rows = entries;
                    app.selected_result = (!app.result_rows.is_empty()).then_some(0);
                    app.result_scroll = 0;
                    (app.results, app.status, app.result_rows.is_empty())
                };
                if let Some(results) = results {
                    resize_results(HWND(results as *mut _));
                }
                if let Some(status) = status {
                    let text = if empty {
                        localized("no_results")
                    } else {
                        String::new()
                    };
                    set_status_text(status, &text, empty);
                }
            }
        };
    }
}
