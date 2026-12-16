use crate::{
    config::Config,
    i18n::Locale,
    indexer::{format_file_size, FileEntry},
    mft,
    search::SearchIndex,
};
use crossbeam_channel::{unbounded, Receiver};
use std::{
    cell::RefCell,
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    thread,
};
use windows::{
    core::{w, Interface, PCSTR, PCWSTR, PWSTR},
    Win32::{
        Foundation::{
            ERROR_FILE_NOT_FOUND, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WIN32_ERROR, WPARAM,
        },
        Graphics::Gdi::{InvalidateRect, ScreenToClient, COLOR_WINDOW, HBRUSH},
        System::LibraryLoader::GetModuleHandleW,
        System::{
            Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED},
            Registry::{
                RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
                HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
            },
        },
        UI::{
            Controls::{
                InitCommonControlsEx, EM_SETSEL, ICC_LISTVIEW_CLASSES, INITCOMMONCONTROLSEX,
                LVCF_TEXT, LVCF_WIDTH, LVCOLUMNW, LVHITTESTINFO, LVIF_TEXT, LVIS_SELECTED, LVITEMW,
                LVM_DELETEALLITEMS, LVM_GETNEXTITEM, LVM_HITTEST, LVM_INSERTCOLUMNW,
                LVM_INSERTITEMW, LVM_SETCOLUMNWIDTH, LVM_SETITEMSTATE, LVM_SETITEMTEXTW,
                LVNI_SELECTED, LVS_REPORT, LVS_SHOWSELALWAYS, LVS_SINGLESEL, NMHDR, NM_DBLCLK,
                NM_RCLICK,
            },
            Input::KeyboardAndMouse::{
                RegisterHotKey, SetFocus, UnregisterHotKey, MOD_ALT, MOD_CONTROL, VK_ESCAPE, VK_F,
                VK_RETURN, VK_SPACE,
            },
            Shell::{
                Common::ITEMIDLIST, IContextMenu, IContextMenu2, IContextMenu3, IShellFolder,
                SHBindToParent, SHParseDisplayName, ShellExecuteW, Shell_NotifyIconW, CMF_NORMAL,
                CMINVOKECOMMANDINFO, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
                NIN_SELECT, NOTIFYICONDATAW,
            },
            WindowsAndMessaging::*,
        },
    },
};

const ID_SEARCH: usize = 100;
const ID_RESULTS: usize = 101;
const TIMER_INDEX: usize = 1;
const TIMER_SEARCH: usize = 2;
const SEARCH_DEBOUNCE_MS: u32 = 200;
const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
const TRAY_ICON_ID: u32 = 1;
const TRAY_MENU_SHOW: usize = 3001;
const TRAY_MENU_EXIT: usize = 3002;
const HOTKEY_PRIMARY: i32 = 1;
const HOTKEY_BACKUP: i32 = 2;
thread_local! {
    static ACTIVE_SHELL_MENU: RefCell<Option<(Option<IContextMenu2>, Option<IContextMenu3>)>> =
        RefCell::new(None);
}
#[derive(Default)]
struct AppState {
    search: Option<isize>,
    results: Option<isize>,
    index: Arc<SearchIndex>,
    receiver: Option<Receiver<IndexMessage>>,
    search_sender: Option<crossbeam_channel::Sender<SearchMessage>>,
    search_receiver: Option<Receiver<SearchMessage>>,
    search_revision: u64,
    active_search: Option<Arc<AtomicBool>>,
    result_rows: Vec<FileEntry>,
    config: Option<Config>,
    locale: Option<Locale>,
}

pub enum IndexMessage {
    Progress(usize),
    Complete(SearchIndex),
    Error(String),
}

enum SearchMessage {
    Complete {
        revision: u64,
        entries: Vec<FileEntry>,
    },
}

static APP: OnceLock<Mutex<AppState>> = OnceLock::new();

struct ComApartment;

impl ComApartment {
    fn initialize() -> windows::core::Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        Ok(Self)
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

pub fn run() -> windows::core::Result<()> {
    let config = Config::load().map_err(|error| {
        windows::core::Error::new(
            windows::core::HRESULT(0x8000_4005u32 as i32),
            error.to_string(),
        )
    })?;
    sync_startup_entry(&config)?;
    let _com_apartment = ComApartment::initialize()?;
    let start_hidden = std::env::args_os().any(|argument| argument == "--background");
    let language = if config.follow_system_language || config.language.is_empty() {
        Locale::system_code().to_owned()
    } else {
        config.language.clone()
    };
    let locale = Locale::load(&language).or_else(|_| Locale::load("en"))?;
    let (sender, receiver) = unbounded();
    let (search_sender, search_receiver) = unbounded();
    *APP.get_or_init(|| Mutex::new(AppState::default()))
        .lock()
        .expect("application state") = AppState {
        receiver: Some(receiver),
        search_sender: Some(search_sender),
        search_receiver: Some(search_receiver),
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
    let hwnd = create_main_window(instance, start_hidden)?;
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

fn create_main_window(instance: HINSTANCE, start_hidden: bool) -> windows::core::Result<HWND> {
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
    let style = WS_OVERLAPPEDWINDOW
        | if start_hidden {
            WINDOW_STYLE(0)
        } else {
            WS_VISIBLE
        };
    let hwnd = unsafe {
        CreateWindowExW(
            extended_style,
            class_name,
            PCWSTR(title.as_ptr()),
            style,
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
    center_window(hwnd, !start_hidden);
    add_tray_icon(hwnd)?;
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
        let _ = SetTimer(hwnd, TIMER_INDEX, 150, None);
    }
    Ok(hwnd)
}

fn sync_startup_entry(config: &Config) -> windows::core::Result<()> {
    let key_path = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let value_name = wide("FastLight");
    if config.start_with_windows {
        let executable = std::env::current_exe().map_err(|error| {
            windows::core::Error::new(
                windows::core::HRESULT(0x8000_4005u32 as i32),
                error.to_string(),
            )
        })?;
        let mut command = vec![b'"' as u16];
        command.extend(executable.as_os_str().encode_wide());
        command.push(b'"' as u16);
        if config.start_minimized {
            command.extend(" --background".encode_utf16());
        }
        command.push(0);
        let command_bytes = unsafe {
            std::slice::from_raw_parts(
                command.as_ptr().cast::<u8>(),
                command.len() * std::mem::size_of::<u16>(),
            )
        };

        let mut key = HKEY::default();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key_path.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut key,
                None,
            )
        };
        registry_status(status, "Could not open the Windows startup registry key")?;
        let status = unsafe {
            RegSetValueExW(
                key,
                PCWSTR(value_name.as_ptr()),
                0,
                REG_SZ,
                Some(command_bytes),
            )
        };
        let _ = unsafe { RegCloseKey(key) };
        return registry_status(status, "Could not register Fast Light at startup");
    }

    let mut key = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_path.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut key,
        )
    };
    if status.0 == ERROR_FILE_NOT_FOUND.0 {
        return Ok(());
    }
    registry_status(status, "Could not open the Windows startup registry key")?;
    let status = unsafe { RegDeleteValueW(key, PCWSTR(value_name.as_ptr())) };
    let _ = unsafe { RegCloseKey(key) };
    if status.0 == ERROR_FILE_NOT_FOUND.0 {
        Ok(())
    } else {
        registry_status(status, "Could not remove Fast Light from Windows startup")
    }
}

fn registry_status(status: WIN32_ERROR, message: &str) -> windows::core::Result<()> {
    if status.0 == 0 {
        Ok(())
    } else {
        Err(windows::core::Error::new(
            windows::core::HRESULT((0x8007_0000u32 | status.0) as i32),
            format!("{message} (Windows error {})", status.0),
        ))
    }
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
            if wparam.0 as u32 == SIZE_MINIMIZED {
                let _ = ShowWindow(hwnd, SW_HIDE);
                return LRESULT(0);
            }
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
                    let _ = SendMessageW(results, LVM_SETCOLUMNWIDTH, WPARAM(0), LPARAM(220));
                    let _ = SendMessageW(
                        results,
                        LVM_SETCOLUMNWIDTH,
                        WPARAM(1),
                        LPARAM((list_width - 340).max(160) as isize),
                    );
                    let _ = SendMessageW(results, LVM_SETCOLUMNWIDTH, WPARAM(2), LPARAM(120));
                }
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let command_id = (wparam.0 & 0xffff) as usize;
            let notification = ((wparam.0 >> 16) & 0xffff) as u16;
            if command_id == ID_SEARCH && notification == EN_CHANGE as u16 {
                schedule_search(hwnd);
            }
            LRESULT(0)
        }
        WM_NOTIFY => {
            if lparam.0 != 0 {
                let notification = &*(lparam.0 as *const NMHDR);
                if notification.idFrom == ID_RESULTS {
                    if notification.code == NM_DBLCLK {
                        open_selected();
                    } else if notification.code == NM_RCLICK {
                        let results = notification.hwndFrom;
                        let mut point = POINT::default();
                        if let Err(error) = GetCursorPos(&mut point) {
                            show_window_creation_error(hwnd, error);
                        } else if let Err(error) = show_file_context_menu(hwnd, results, point) {
                            show_window_creation_error(hwnd, error);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            toggle_window(hwnd);
            LRESULT(0)
        }
        WM_TRAY_CALLBACK => {
            match lparam.0 as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK | NIN_SELECT => restore_window(hwnd),
                WM_RBUTTONUP => show_tray_menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_INDEX => {
                    poll_index(hwnd);
                    poll_search_results();
                }
                TIMER_SEARCH => {
                    let _ = KillTimer(hwnd, TIMER_SEARCH);
                    start_search(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR => {
            if let Some(result) = forward_shell_menu_message(message, wparam, lparam) {
                return result;
            }
            DefWindowProcW(hwnd, message, wparam, lparam)
        }
        WM_DESTROY => {
            let _ = UnregisterHotKey(hwnd, HOTKEY_PRIMARY);
            let _ = UnregisterHotKey(hwnd, HOTKEY_BACKUP);
            remove_tray_icon(hwnd);
            let _ = KillTimer(hwnd, TIMER_INDEX);
            let _ = KillTimer(hwnd, TIMER_SEARCH);
            if let Some(state) = APP.get() {
                if let Some(search) = state
                    .lock()
                    .expect("application state")
                    .active_search
                    .take()
                {
                    search.store(true, Ordering::Relaxed);
                }
            }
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

    Ok(list)
}

fn schedule_search(hwnd: HWND) {
    if let Some(app) = APP.get() {
        let mut app = app.lock().expect("application state");
        app.search_revision = app.search_revision.wrapping_add(1);
        if let Some(active_search) = app.active_search.take() {
            active_search.store(true, Ordering::Relaxed);
        }
    }

    unsafe {
        let _ = KillTimer(hwnd, TIMER_SEARCH);
        let _ = SetTimer(hwnd, TIMER_SEARCH, SEARCH_DEBOUNCE_MS, None);
    }
}

fn clear_results() {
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
}

fn start_search(hwnd: HWND) {
    let Some(app) = APP.get() else { return };
    let search = {
        let app = app.lock().expect("application state");
        if app.receiver.is_some() {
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

    let (index, revision, cancelled, sender) = {
        let mut app = app.lock().expect("application state");
        let Some(sender) = app.search_sender.clone() else {
            return;
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        app.active_search = Some(Arc::clone(&cancelled));
        (
            Arc::clone(&app.index),
            app.search_revision,
            cancelled,
            sender,
        )
    };

    let worker_cancelled = Arc::clone(&cancelled);
    let result = thread::Builder::new()
        .name("FastLight-Search".to_owned())
        .spawn(move || {
            let Some(mut entries) = index.results_cancellable(&query, 1000, &worker_cancelled)
            else {
                return;
            };
            for entry in &mut entries {
                if worker_cancelled.load(Ordering::Relaxed) {
                    return;
                }
                if !entry.is_directory {
                    entry.size = std::fs::metadata(&entry.path)
                        .ok()
                        .map(|metadata| metadata.len());
                }
            }
            if !worker_cancelled.load(Ordering::Relaxed) {
                let _ = sender.send(SearchMessage::Complete { revision, entries });
            }
        });

    if let Err(error) = result {
        cancelled.store(true, Ordering::Relaxed);
        if let Some(app) = APP.get() {
            let mut app = app.lock().expect("application state");
            if app.search_revision == revision {
                app.active_search = None;
            }
        }
        show_window_creation_error(
            hwnd,
            windows::core::Error::new(
                windows::core::HRESULT(0x8000_4005u32 as i32),
                error.to_string(),
            ),
        );
    }
}

fn poll_search_results() {
    let Some(app) = APP.get() else { return };
    let receiver = {
        let app = app.lock().expect("application state");
        let Some(receiver) = app.search_receiver.as_ref() else {
            return;
        };
        receiver.clone()
    };

    while let Ok(SearchMessage::Complete { revision, entries }) = receiver.try_recv() {
        let mut app = app.lock().expect("application state");
        if app.search_revision != revision {
            continue;
        }
        let Some(results) = app.results else {
            continue;
        };
        app.result_rows = display_results(HWND(results as *mut _), entries);
        app.active_search = None;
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
            Ok(IndexMessage::Complete(entries)) => {
                completed = Some(entries);
                break;
            }
            Err(_) => break,
        }
    }
    if let Some(index) = completed {
        app.index = Arc::new(index);
        app.receiver = None;
        drop(app);
        schedule_search(hwnd);
    }
}

fn toggle_window(hwnd: HWND) {
    unsafe {
        if IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_HIDE);
        } else {
            restore_window(hwnd);
        }
    }
}

fn restore_window(hwnd: HWND) {
    unsafe {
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

fn remove_tray_icon(hwnd: HWND) {
    let data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        ..Default::default()
    };
    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
}

fn show_tray_menu(hwnd: HWND) {
    let menu = match unsafe { CreatePopupMenu() } {
        Ok(menu) => menu,
        Err(error) => {
            show_window_creation_error(hwnd, error);
            return;
        }
    };
    let show_label = wide(&localized("show"));
    let exit_label = wide(&localized("exit"));
    let menu_result = unsafe {
        AppendMenuW(menu, MF_STRING, TRAY_MENU_SHOW, PCWSTR(show_label.as_ptr()))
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
        _ => {}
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

fn show_file_context_menu(
    hwnd: HWND,
    results: HWND,
    mut point: POINT,
) -> windows::core::Result<()> {
    if !unsafe { ScreenToClient(results, &mut point) }.as_bool() {
        return Err(windows::core::Error::from_win32());
    }
    let mut hit = LVHITTESTINFO {
        pt: point,
        ..Default::default()
    };
    let selected = unsafe {
        SendMessageW(
            results,
            LVM_HITTEST,
            WPARAM(0),
            LPARAM(&mut hit as *mut LVHITTESTINFO as isize),
        )
        .0 as i32
    };
    if selected < 0 {
        return Ok(());
    }

    let mut item = LVITEMW {
        state: LVIS_SELECTED,
        stateMask: LVIS_SELECTED,
        ..Default::default()
    };
    let _ = unsafe {
        SendMessageW(
            results,
            LVM_SETITEMSTATE,
            WPARAM(selected as usize),
            LPARAM(&mut item as *mut LVITEMW as isize),
        )
    };

    let Some(path) = APP
        .get()
        .and_then(|state| state.lock().ok())
        .and_then(|state| {
            state
                .result_rows
                .get(selected as usize)
                .map(|entry| entry.path.clone())
        })
    else {
        return Ok(());
    };
    show_shell_context_menu(hwnd, &path)
}

fn show_shell_context_menu(hwnd: HWND, path: &str) -> windows::core::Result<()> {
    unsafe {
        let path = wide(path);
        let mut pidl = std::ptr::null_mut();
        SHParseDisplayName(PCWSTR(path.as_ptr()), None, &mut pidl, 0, None)?;

        let result = (|| -> windows::core::Result<()> {
            let mut child = std::ptr::null_mut();
            let folder: IShellFolder = SHBindToParent(pidl, Some(&mut child))?;
            let context_menu: IContextMenu =
                folder.GetUIObjectOf(hwnd, &[child as *const ITEMIDLIST], None)?;
            let menu = CreatePopupMenu()?;
            let menu_result = (|| -> windows::core::Result<()> {
                context_menu.QueryContextMenu(menu, 0, 1, 0x7fff, CMF_NORMAL)?;
                let context_menu2 = context_menu.cast::<IContextMenu2>().ok();
                let context_menu3 = context_menu.cast::<IContextMenu3>().ok();
                ACTIVE_SHELL_MENU.with(|active| {
                    *active.borrow_mut() = Some((context_menu2, context_menu3));
                });
                let mut point = POINT::default();
                if let Err(error) = GetCursorPos(&mut point) {
                    ACTIVE_SHELL_MENU.with(|active| {
                        active.borrow_mut().take();
                    });
                    return Err(error);
                }
                let _ = SetForegroundWindow(hwnd);
                let command = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    point.x,
                    point.y,
                    0,
                    hwnd,
                    None,
                )
                .0 as u32;
                ACTIVE_SHELL_MENU.with(|active| {
                    active.borrow_mut().take();
                });
                let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
                if command == 0 {
                    return Ok(());
                }
                let command_info = CMINVOKECOMMANDINFO {
                    cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                    hwnd,
                    lpVerb: PCSTR((command - 1) as *const u8),
                    nShow: SW_SHOWNORMAL.0,
                    ..Default::default()
                };
                context_menu.InvokeCommand(&command_info)
            })();
            let _ = DestroyMenu(menu);
            menu_result
        })();
        CoTaskMemFree(Some(pidl.cast()));
        result
    }
}

fn forward_shell_menu_message(message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    ACTIVE_SHELL_MENU.with(|active| {
        let active = active.borrow();
        let (context_menu2, context_menu3) = active.as_ref()?;
        if let Some(context_menu3) = context_menu3 {
            let mut result = LRESULT(0);
            if unsafe { context_menu3.HandleMenuMsg2(message, wparam, lparam, Some(&mut result)) }
                .is_ok()
            {
                return Some(result);
            }
        }
        if let Some(context_menu2) = context_menu2 {
            if unsafe { context_menu2.HandleMenuMsg(message, wparam, lparam) }.is_ok() {
                return Some(LRESULT(0));
            }
        }
        None
    })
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

fn center_window(hwnd: HWND, show: bool) {
    unsafe {
        let width = GetSystemMetrics(SM_CXSCREEN);
        let height = GetSystemMetrics(SM_CYSCREEN);
        let flags = if show { SWP_SHOWWINDOW } else { SWP_NOACTIVATE };
        let _ = SetWindowPos(
            hwnd,
            HWND_TOP,
            (width - 800).max(0) / 2,
            (height - 500).max(0) / 2,
            800,
            500,
            flags,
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
