use crate::{config::Config, i18n::Locale, indexer::FileEntry, mft, search::SearchIndex};
use crossbeam_channel::{unbounded, Receiver};
use std::{
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    sync::{Mutex, OnceLock},
    thread,
};
use windows::{
    core::{w, PCWSTR, PWSTR},
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::{COLOR_WINDOW, HBRUSH},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{
                InitCommonControlsEx, EM_SETSEL, ICC_LISTVIEW_CLASSES, INITCOMMONCONTROLSEX,
                LVCF_TEXT, LVCF_WIDTH, LVCOLUMNW, LVIF_TEXT, LVITEMW, LVM_DELETEALLITEMS,
                LVM_GETNEXTITEM, LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVM_SETCOLUMNWIDTH,
                LVM_SETITEMTEXTW, LVNI_SELECTED, LVS_REPORT, LVS_SHOWSELALWAYS, LVS_SINGLESEL,
                NMHDR, NM_DBLCLK,
            },
            Input::KeyboardAndMouse::{
                RegisterHotKey, SetFocus, UnregisterHotKey, MOD_ALT, MOD_CONTROL, VK_ESCAPE, VK_F,
                VK_RETURN, VK_SPACE,
            },
            Shell::ShellExecuteW,
            WindowsAndMessaging::*,
        },
    },
};

const ID_SEARCH: usize = 100;
const ID_RESULTS: usize = 101;
const HOTKEY_PRIMARY: i32 = 1;
const HOTKEY_BACKUP: i32 = 2;
#[derive(Default)]
struct AppState {
    search: Option<isize>,
    results: Option<isize>,
    index: SearchIndex,
    receiver: Option<Receiver<IndexMessage>>,
    result_rows: Vec<FileEntry>,
    config: Option<Config>,
    locale: Option<Locale>,
}

pub enum IndexMessage {
    Progress(usize),
    Complete(Vec<FileEntry>),
    Error(String),
}

static APP: OnceLock<Mutex<AppState>> = OnceLock::new();

pub fn run() -> windows::core::Result<()> {
    let config = Config::load().map_err(|error| {
        windows::core::Error::new(
            windows::core::HRESULT(0x8000_4005u32 as i32),
            error.to_string(),
        )
    })?;
    let language = if config.follow_system_language || config.language.is_empty() {
        Locale::system_code().to_owned()
    } else {
        config.language.clone()
    };
    let locale = Locale::load(&language).or_else(|_| Locale::load("en"))?;
    let (sender, receiver) = unbounded();
    *APP.get_or_init(|| Mutex::new(AppState::default()))
        .lock()
        .expect("application state") = AppState {
        receiver: Some(receiver),
        config: Some(config),
        locale: Some(locale),
        ..Default::default()
    };
    thread::Builder::new()
        .name("FastLight-MFT".to_owned())
        .spawn(move || mft::enumerate_all_volumes(sender))
        .map_err(|error| {
            windows::core::Error::new(
                windows::core::HRESULT(0x8000_4005u32 as i32),
                error.to_string(),
            )
        })?;

    let instance = unsafe { GetModuleHandleW(None)? }.into();
    let hwnd = create_main_window(instance)?;
    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0).as_bool() } {
        if message.message == WM_KEYDOWN {
            if message.wParam.0 as u32 == VK_ESCAPE.0 as u32 {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                continue;
            } else if message.wParam.0 as u32 == VK_RETURN.0 as u32 {
                open_selected();
                continue;
            }
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

fn create_main_window(instance: HINSTANCE) -> windows::core::Result<HWND> {
    let common_controls = INITCOMMONCONTROLSEX {
        dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_LISTVIEW_CLASSES,
    };
    if !unsafe { InitCommonControlsEx(&common_controls) }.as_bool() {
        return Err(windows::core::Error::from_win32());
    }

    let class_name = w!("FastLightWindow");
    let window_class = WNDCLASSW {
        hInstance: instance,
        lpszClassName: class_name,
        lpfnWndProc: Some(window_proc),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
        hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as *mut _),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&window_class) } == 0 {
        return Err(windows::core::Error::from_win32());
    }
    let title = {
        let state = APP
            .get()
            .expect("application initialized")
            .lock()
            .expect("application state");
        wide(
            state
                .locale
                .as_ref()
                .map(|locale| locale.text("window_title"))
                .unwrap_or("window_title"),
        )
    };
    let rtl = APP
        .get()
        .and_then(|state| state.lock().ok())
        .and_then(|state| state.locale.as_ref().map(Locale::is_rtl))
        .unwrap_or(false);
    let extended_style = if rtl {
        WS_EX_LAYOUTRTL | WS_EX_RTLREADING
    } else {
        WINDOW_EX_STYLE(0)
    };
    let hwnd = unsafe {
        CreateWindowExW(
            extended_style,
            class_name,
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            800,
            500,
            HWND::default(),
            HMENU::default(),
            instance,
            None,
        )
    }?;
    center_window(hwnd);
    unsafe {
        if RegisterHotKey(hwnd, HOTKEY_PRIMARY, MOD_ALT, VK_SPACE.0 as u32).is_err() {
            let message = wide(&localized("hotkey_conflict"));
            let app_name = wide(&localized("app_name"));
            let _ = MessageBoxW(
                hwnd,
                PCWSTR(message.as_ptr()),
                PCWSTR(app_name.as_ptr()),
                MB_OK | MB_ICONWARNING,
            );
        }
        if RegisterHotKey(hwnd, HOTKEY_BACKUP, MOD_CONTROL | MOD_ALT, VK_F.0 as u32).is_err() {
            let message = wide(&localized("hotkey_conflict"));
            let app_name = wide(&localized("app_name"));
            let _ = MessageBoxW(
                hwnd,
                PCWSTR(message.as_ptr()),
                PCWSTR(app_name.as_ptr()),
                MB_OK | MB_ICONWARNING,
            );
        }
        let _ = SetTimer(hwnd, 1, 150, None);
    }
    Ok(hwnd)
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_CREATE => {
            let edit = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                w!(""),
                WS_CHILD | WS_VISIBLE | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                16,
                16,
                752,
                34,
                hwnd,
                HMENU(ID_SEARCH as *mut _),
                HINSTANCE::default(),
                None,
            );
            let edit = match edit {
                Ok(edit) => edit,
                Err(error) => {
                    show_window_creation_error(hwnd, error);
                    return LRESULT(-1);
                }
            };
            let results = match create_results_view(hwnd) {
                Ok(results) => results,
                Err(error) => {
                    show_window_creation_error(hwnd, error);
                    return LRESULT(-1);
                }
            };
            if let Some(state) = APP.get() {
                let mut state = state.lock().expect("application state");
                state.search = Some(edit.0 as isize);
                state.results = Some(results.0 as isize);
            }
            let _ = SetFocus(edit);
            LRESULT(0)
        }
        WM_SIZE => {
            let width = (lparam.0 as u32 & 0xffff) as i32;
            let height = ((lparam.0 as u32 >> 16) & 0xffff) as i32;
            if let Some(state) = APP.get() {
                let state = state.lock().expect("application state");
                if let Some(search) = state.search {
                    let _ = SetWindowPos(
                        HWND(search as *mut _),
                        HWND::default(),
                        16,
                        16,
                        (width - 32).max(100),
                        34,
                        SWP_NOZORDER,
                    );
                }
                if let Some(results) = state.results {
                    let results = HWND(results as *mut _);
                    let list_width = (width - 32).max(100);
                    let _ = SetWindowPos(
                        results,
                        HWND::default(),
                        16,
                        62,
                        list_width,
                        (height - 78).max(100),
                        SWP_NOZORDER,
                    );
                    let _ = SendMessageW(results, LVM_SETCOLUMNWIDTH, WPARAM(0), LPARAM(240));
                    let _ = SendMessageW(
                        results,
                        LVM_SETCOLUMNWIDTH,
                        WPARAM(1),
                        LPARAM((list_width - 240).max(160) as isize),
                    );
                }
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let command_id = (wparam.0 & 0xffff) as usize;
            let notification = ((wparam.0 >> 16) & 0xffff) as u16;
            if command_id == ID_SEARCH && notification == EN_CHANGE as u16 {
                update_results();
            }
            LRESULT(0)
        }
        WM_NOTIFY => {
            if lparam.0 != 0 {
                let notification = &*(lparam.0 as *const NMHDR);
                if notification.idFrom == ID_RESULTS && notification.code == NM_DBLCLK {
                    open_selected();
                }
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            toggle_window(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            poll_index(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = UnregisterHotKey(hwnd, HOTKEY_PRIMARY);
            let _ = UnregisterHotKey(hwnd, HOTKEY_BACKUP);
            let _ = KillTimer(hwnd, 1);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

fn create_results_view(parent: HWND) -> windows::core::Result<HWND> {
    let list = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("SysListView32"),
            w!(""),
            WS_CHILD
                | WS_VISIBLE
                | WS_BORDER
                | WS_VSCROLL
                | WS_TABSTOP
                | WINDOW_STYLE(LVS_REPORT | LVS_SHOWSELALWAYS | LVS_SINGLESEL),
            16,
            62,
            752,
            380,
            parent,
            HMENU(ID_RESULTS as *mut _),
            HINSTANCE::default(),
            None,
        )
    }?;

    for (index, (key, width)) in [("file_name", 240), ("file_path", 512)]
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

    Ok(list)
}

fn update_results() {
    let Some(state) = APP.get() else { return };
    let mut state = state.lock().expect("application state");
    let (Some(search), Some(results)) = (state.search, state.results) else {
        return;
    };
    let search = HWND(search as *mut _);
    let results = HWND(results as *mut _);
    let length = unsafe { GetWindowTextLengthW(search) };
    let mut text = vec![0u16; length as usize + 1];
    unsafe {
        let _ = GetWindowTextW(search, &mut text);
    }
    let query = String::from_utf16_lossy(&text[..length as usize]);
    let found = state.index.results(&query, 1000);
    let _ = unsafe { SendMessageW(results, LVM_DELETEALLITEMS, WPARAM(0), LPARAM(0)) };
    state.result_rows.clear();
    for entry in found {
        let mut name = wide(&entry.name);
        let mut item = LVITEMW {
            mask: LVIF_TEXT,
            iItem: state.result_rows.len() as i32,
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

        let mut path = wide(&entry.path);
        let mut path_item = LVITEMW {
            iSubItem: 1,
            pszText: PWSTR(path.as_mut_ptr()),
            ..Default::default()
        };
        let _ = unsafe {
            SendMessageW(
                results,
                LVM_SETITEMTEXTW,
                WPARAM(inserted.0 as usize),
                LPARAM(&mut path_item as *mut LVITEMW as isize),
            )
        };
        state.result_rows.push(entry);
    }
}

fn poll_index(hwnd: HWND) {
    let Some(app) = APP.get() else { return };
    let mut app = app.lock().expect("application state");
    let Some(receiver) = app.receiver.as_ref() else {
        return;
    };
    let mut completed = None;
    loop {
        match receiver.try_recv() {
            Ok(IndexMessage::Progress(_count)) => {}
            Ok(IndexMessage::Error(message)) => {
                let text = wide(&message);
                let app_name = wide(&localized("app_name"));
                unsafe {
                    let _ = MessageBoxW(
                        hwnd,
                        PCWSTR(text.as_ptr()),
                        PCWSTR(app_name.as_ptr()),
                        MB_OK | MB_ICONWARNING,
                    );
                }
            }
            Ok(IndexMessage::Complete(entries)) => {
                completed = Some(entries);
                break;
            }
            Err(_) => break,
        }
    }
    if let Some(entries) = completed {
        app.index.replace(entries);
        app.receiver = None;
        drop(app);
        update_results();
    }
}

fn toggle_window(hwnd: HWND) {
    unsafe {
        if IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_HIDE);
        } else {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            center_window(hwnd);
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
}

fn open_selected() {
    let Some(app) = APP.get() else { return };
    let app = app.lock().expect("application state");
    let Some(results) = app.results else { return };
    let results = HWND(results as *mut _);
    let selected = unsafe {
        SendMessageW(
            results,
            LVM_GETNEXTITEM,
            WPARAM(usize::MAX),
            LPARAM(LVNI_SELECTED as isize),
        )
        .0 as i32
    };
    if selected < 0 {
        return;
    }
    let Some(entry) = app.result_rows.get(selected as usize) else {
        return;
    };
    let path = wide(&entry.path);
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(path.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

fn wide(value: &str) -> Vec<u16> {
    OsStr::new(value).encode_wide().chain(Some(0)).collect()
}

fn localized(key: &str) -> String {
    APP.get()
        .and_then(|state| state.lock().ok())
        .and_then(|state| {
            state
                .locale
                .as_ref()
                .map(|locale| locale.text(key).to_owned())
        })
        .unwrap_or_else(|| key.to_owned())
}

fn center_window(hwnd: HWND) {
    unsafe {
        let width = GetSystemMetrics(SM_CXSCREEN);
        let height = GetSystemMetrics(SM_CYSCREEN);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            (width - 800).max(0) / 2,
            (height - 500).max(0) / 2,
            800,
            500,
            SWP_SHOWWINDOW,
        );
    }
}

fn show_window_creation_error(hwnd: HWND, error: windows::core::Error) {
    let message = wide(&error.to_string());
    let app_name = wide(&localized("app_name"));
    unsafe {
        let _ = MessageBoxW(
            hwnd,
            PCWSTR(message.as_ptr()),
            PCWSTR(app_name.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}
