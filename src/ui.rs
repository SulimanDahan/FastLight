//! Native Win32 application shell and message-loop implementation.
//!
//! Window lifecycle and shared state live here; focused child modules implement
//! settings, results, theme, tray, and Windows Shell integration.

use crate::{
    background::{BackgroundEvent, BackgroundService},
    config::Config,
    hotkey::{modifier_from_virtual_key, DoubleModifier, DoubleTapState},
    i18n::Locale,
    indexer::{format_file_size, FileEntry},
};
use std::{
    cell::RefCell,
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    sync::{
        atomic::{AtomicIsize, Ordering},
        Mutex, OnceLock,
    },
};
use windows::{
    core::{w, Interface, PCSTR, PCWSTR, PWSTR},
    Win32::{
        Foundation::{
            COLORREF, ERROR_FILE_NOT_FOUND, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT,
            WIN32_ERROR, WPARAM,
        },
        Graphics::{
            Dwm::{
                DwmSetWindowAttribute, DWMSBT_AUTO, DWMWA_BORDER_COLOR, DWMWA_SYSTEMBACKDROP_TYPE,
                DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT,
                DWM_SYSTEMBACKDROP_TYPE, DWM_WINDOW_CORNER_PREFERENCE,
            },
            Gdi::{
                BeginPaint, CreatePen, CreateSolidBrush, DeleteObject, Ellipse, EndPaint, FillRect,
                GetStockObject, GetSysColor, InvalidateRect, LineTo, MoveToEx, RoundRect,
                SelectObject, SetBkColor, SetBkMode, SetTextColor, TextOutW, BACKGROUND_MODE,
                COLOR_HIGHLIGHT, DEFAULT_GUI_FONT, HBRUSH, HDC, HGDIOBJ, NULL_BRUSH, PAINTSTRUCT,
                PS_SOLID, TRANSPARENT,
            },
        },
        System::LibraryLoader::GetModuleHandleW,
        System::{
            Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED},
            Registry::{
                RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW,
                RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE,
                REG_SZ, RRF_RT_REG_DWORD,
            },
            SystemServices::{SS_CENTER, SS_CENTERIMAGE},
        },
        UI::{
            Controls::{
                InitCommonControlsEx, SetWindowTheme, EM_SETCUEBANNER, EM_SETSEL,
                ICC_LISTVIEW_CLASSES, INITCOMMONCONTROLSEX, LVCF_TEXT, LVCOLUMNW, LVM_SETCOLUMNW,
            },
            Input::KeyboardAndMouse::{
                GetFocus, RegisterHotKey, SetFocus, UnregisterHotKey, MOD_ALT, MOD_NOREPEAT,
                VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SPACE, VK_UP,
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

mod results;
mod settings;
mod shell;
mod theme;
mod tray;

use results::{
    create_results_view, move_selection, poll_background, resize_results, schedule_search,
    start_search,
};
use settings::{register_hotkeys, show_user_error, sync_startup_entry};
use shell::{forward_shell_menu_message, open_selected};
use theme::{
    apply_system_theme, search_brush, system_backdrop_enabled, theme_colors, window_brush,
};
use tray::{attempt_tray_icon, remove_tray_icon, restore_window, show_tray_menu, toggle_window};

const ID_SEARCH: usize = 100;
const ID_RESULTS: usize = 101;
const WINDOW_WIDTH: i32 = 820;
const WINDOW_HEIGHT: i32 = 540;
const CONTENT_MARGIN: i32 = 28;
const SEARCH_TOP: i32 = 58;
const SEARCH_HEIGHT: i32 = 56;
const SEARCH_INPUT_LEFT: i32 = 76;
const SEARCH_INPUT_TOP: i32 = SEARCH_TOP + 6;
const SEARCH_INPUT_HEIGHT: i32 = SEARCH_HEIGHT - 12;
const RESULTS_TOP: i32 = SEARCH_TOP + SEARCH_HEIGHT + 16;
const BOTTOM_MARGIN: i32 = 24;
const TIMER_INDEX: usize = 1;
const TIMER_SEARCH: usize = 2;
const SEARCH_DEBOUNCE_MS: u32 = 200;
const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
const WM_DOUBLE_MODIFIER_TAP: u32 = WM_APP + 2;
const TRAY_ICON_ID: u32 = 1;
const TIMER_TRAY_RETRY: usize = 3;
const TRAY_RETRY_INTERVAL_MS: u32 = 1_000;
const TRAY_RETRY_NOTICE_AFTER: usize = 10;
const TRAY_MENU_SHOW: usize = 3001;
const TRAY_MENU_EXIT: usize = 3002;
const MENU_FOLLOW_SYSTEM: usize = 2000;
const MENU_LANGUAGE_FIRST: usize = 2100;
const MENU_START_WITH_WINDOWS: usize = 2200;
const MENU_START_MINIMIZED: usize = 2201;
const MENU_CLOSE_TO_TRAY: usize = 2202;
const MENU_SHOW_PATH: usize = 2203;
const MENU_SHOW_SIZE: usize = 2204;
const MENU_SHOW_MODIFIED: usize = 2205;
const MENU_HOTKEY_FIRST: usize = 2300;
const MENU_THEME_FIRST: usize = 2400;
const THEME_MODES: [(&str, &str); 3] = [
    ("system", "theme_system"),
    ("light", "theme_light"),
    ("dark", "theme_dark"),
];
const HOTKEY_PRIMARY: i32 = 1;
const HOTKEY_PRESETS: [(&str, &str); 4] = [
    ("Alt+Space", "hotkey_alt_space"),
    ("DoubleCtrl", "hotkey_double_ctrl"),
    ("DoubleShift", "hotkey_double_shift"),
    ("DoubleAlt", "hotkey_double_alt"),
];
thread_local! {
    static ACTIVE_SHELL_MENU: RefCell<Option<(Option<IContextMenu2>, Option<IContextMenu3>)>> =
        RefCell::new(None);
}
#[derive(Default)]
struct AppState {
    search: Option<isize>,
    results: Option<isize>,
    status: Option<isize>,
    background: Option<BackgroundService>,
    index_ready: bool,
    search_revision: u64,
    result_rows: Vec<FileEntry>,
    selected_result: Option<usize>,
    result_scroll: i32,
    config: Option<Config>,
    locale: Option<Locale>,
    tray_icon_failures: usize,
    tray_error_shown: bool,
}

static APP: OnceLock<Mutex<AppState>> = OnceLock::new();
static TASKBAR_CREATED_MESSAGE: OnceLock<u32> = OnceLock::new();
static DOUBLE_TAP_STATE: OnceLock<Mutex<DoubleTapState>> = OnceLock::new();
static KEYBOARD_HOOK: AtomicIsize = AtomicIsize::new(0);
static FLOATING_WINDOW: AtomicIsize = AtomicIsize::new(0);
static ACTIVE_DOUBLE_HOTKEY: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn low_level_keyboard_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        let message = wparam.0 as u32;
        let key_down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
        let key_up = matches!(message, WM_KEYUP | WM_SYSKEYUP);
        if key_down || key_up {
            let event = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            if event.flags.0 & LLKHF_INJECTED.0 == 0 {
                let triggered = DOUBLE_TAP_STATE
                    .get_or_init(|| Mutex::new(DoubleTapState::default()))
                    .lock()
                    .expect("double-tap state")
                    .process(
                        modifier_from_virtual_key(event.vkCode),
                        key_down,
                        std::time::Instant::now(),
                    );
                if triggered.is_some_and(|modifier| {
                    modifier.mode() == ACTIVE_DOUBLE_HOTKEY.load(Ordering::Relaxed)
                }) {
                    let hwnd = FLOATING_WINDOW.load(Ordering::Relaxed);
                    if hwnd != 0 {
                        let _ = PostMessageW(
                            HWND(hwnd as *mut _),
                            WM_DOUBLE_MODIFIER_TAP,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

fn install_keyboard_hook(hwnd: HWND, instance: HINSTANCE) -> windows::core::Result<()> {
    FLOATING_WINDOW.store(hwnd.0 as isize, Ordering::Relaxed);
    match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), instance, 0) } {
        Ok(hook) => {
            KEYBOARD_HOOK.store(hook.0 as isize, Ordering::Relaxed);
            Ok(())
        }
        Err(error) => {
            FLOATING_WINDOW.store(0, Ordering::Relaxed);
            Err(error)
        }
    }
}

fn uninstall_keyboard_hook() {
    FLOATING_WINDOW.store(0, Ordering::Relaxed);
    let hook = KEYBOARD_HOOK.swap(0, Ordering::Relaxed);
    if hook != 0 {
        let _ = unsafe { UnhookWindowsHookEx(HHOOK(hook as *mut _)) };
    }
}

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
    unsafe {
        if let Ok(existing) = FindWindowW(w!("FastLightWindow"), PCWSTR::null()) {
            if !existing.is_invalid() {
                let _ = PostMessageW(existing, WM_APP + 3, WPARAM(0), LPARAM(0));
                return Ok(());
            }
        }
    }

    let config = Config::load().map_err(|error| {
        windows::core::Error::new(
            windows::core::HRESULT(0x8000_4005u32 as i32),
            error.to_string(),
        )
    })?;
    // Startup registration is optional. A registry restriction must not prevent
    // the application from opening or registering its tray/hotkey.
    let _ = sync_startup_entry(&config);
    let _com_apartment = ComApartment::initialize()?;
    let start_hidden = std::env::args_os().any(|argument| argument == "--background");
    let language = if config.follow_system_language || config.language.is_empty() {
        Locale::system_code().to_owned()
    } else {
        config.language.clone()
    };
    let locale = Locale::load(&language)
        .or_else(|_| Locale::load("en"))
        .unwrap_or_else(|_| Locale::fallback(&language));
    let background = BackgroundService::start().map_err(|error| {
        windows::core::Error::new(
            windows::core::HRESULT(0x8000_4005u32 as i32),
            error.to_string(),
        )
    })?;
    *APP.get_or_init(|| Mutex::new(AppState::default()))
        .lock()
        .expect("application state") = AppState {
        background: Some(background),
        config: Some(config),
        locale: Some(locale),
        ..Default::default()
    };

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
            } else if message.wParam.0 as u32 == VK_UP.0 as u32 {
                move_selection(-1);
                continue;
            } else if message.wParam.0 as u32 == VK_DOWN.0 as u32 {
                move_selection(1);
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
    let taskbar_created_message = *TASKBAR_CREATED_MESSAGE
        .get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });
    if taskbar_created_message == 0 {
        return Err(windows::core::Error::from_win32());
    }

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
        hbrBackground: HBRUSH::default(),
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
    let mut extended_style = WS_EX_TOOLWINDOW;
    if rtl {
        extended_style |= WS_EX_LAYOUTRTL | WS_EX_RTLREADING;
    }
    let style = WS_POPUP
        | WS_CLIPCHILDREN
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
            WINDOW_WIDTH,
            WINDOW_HEIGHT,
            HWND::default(),
            HMENU::default(),
            instance,
            None,
        )
    }?;
    apply_system_theme(hwnd);
    center_window(hwnd, !start_hidden);
    let keyboard_hook_ready = if let Err(error) = install_keyboard_hook(hwnd, instance) {
        // Double-modifier hotkeys require the low-level keyboard hook. If it
        // cannot be installed, keep Alt+Space available as a reliable fallback.
        let _ = error;
        false
    } else {
        true
    };
    let tray_ready = attempt_tray_icon(hwnd);
    if start_hidden && !tray_ready {
        restore_window(hwnd);
    }
    let hotkey = APP
        .get()
        .expect("application initialized")
        .lock()
        .expect("application state")
        .config
        .as_ref()
        .expect("application config")
        .hotkey
        .clone();
    if let Err(error) = register_hotkeys(
        hwnd,
        if keyboard_hook_ready {
            hotkey.as_str()
        } else {
            "Alt+Space"
        },
    ) {
        show_user_error(hwnd, &localized("app_name"), &error.to_string());
    }
    unsafe {
        let _ = SetTimer(hwnd, TIMER_INDEX, 150, None);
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
            let child_instance: HINSTANCE =
                unsafe { GetModuleHandleW(None).unwrap_or_default().into() };
            let edit = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                w!(""),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                SEARCH_INPUT_LEFT,
                SEARCH_INPUT_TOP,
                WINDOW_WIDTH - SEARCH_INPUT_LEFT - CONTENT_MARGIN,
                SEARCH_INPUT_HEIGHT,
                hwnd,
                HMENU(ID_SEARCH as *mut _),
                child_instance,
                None,
            );
            let edit = match edit {
                Ok(edit) => edit,
                Err(error) => {
                    show_window_creation_error(hwnd, error);
                    return LRESULT(-1);
                }
            };
            if let Err(error) = SetWindowTheme(edit, w!("Explorer"), PCWSTR::null()) {
                show_window_creation_error(hwnd, error);
                return LRESULT(-1);
            }
            let results = match create_results_view(hwnd) {
                Ok(results) => results,
                Err(error) => {
                    show_window_creation_error(hwnd, error);
                    return LRESULT(-1);
                }
            };
            let status = match CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR(wide(&localized("searching")).as_ptr()),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(SS_CENTER.0 | SS_CENTERIMAGE.0),
                24,
                112,
                732,
                300,
                hwnd,
                HMENU::default(),
                child_instance,
                None,
            ) {
                Ok(status) => status,
                Err(error) => {
                    show_window_creation_error(hwnd, error);
                    return LRESULT(-1);
                }
            };
            let cue = wide(&localized("search_hint"));
            let _ = SendMessageW(
                edit,
                EM_SETCUEBANNER,
                WPARAM(1),
                LPARAM(PCWSTR(cue.as_ptr()).0 as isize),
            );
            if let Some(state) = APP.get() {
                let mut state = state.lock().expect("application state");
                state.search = Some(edit.0 as isize);
                state.results = Some(results.0 as isize);
                state.status = Some(status.0 as isize);
            }
            let _ = SetFocus(edit);
            LRESULT(0)
        }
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
            let search_focused = APP
                .get()
                .and_then(|state| state.lock().ok())
                .and_then(|state| state.search)
                .is_some_and(|search| HWND(search as *mut _) == GetFocus());
            let border_color = if search_focused {
                colors.accent
            } else {
                colors.border
            };
            let border_width = if search_focused { 2 } else { 1 };
            let border_pen = CreatePen(PS_SOLID, border_width, border_color);
            let icon_pen = CreatePen(PS_SOLID, 2, colors.accent);
            let font = GetStockObject(DEFAULT_GUI_FONT);
            let old_font = SelectObject(hdc, font);
            let old_mode = SetBkMode(hdc, TRANSPARENT);
            let _ = SetTextColor(hdc, colors.text);
            let title = wide(&localized("app_name"));
            let _ = TextOutW(
                hdc,
                CONTENT_MARGIN,
                22,
                &title[..title.len().saturating_sub(1)],
            );
            let old_brush = SelectObject(hdc, HGDIOBJ(search_brush().0));
            let old_pen = SelectObject(hdc, HGDIOBJ(border_pen.0));

            let _ = RoundRect(
                hdc,
                CONTENT_MARGIN,
                SEARCH_TOP,
                client.right - CONTENT_MARGIN,
                SEARCH_TOP + SEARCH_HEIGHT,
                16,
                16,
            );
            let _ = SelectObject(hdc, HGDIOBJ(icon_pen.0));
            let old_icon_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
            let _ = Ellipse(hdc, 44, SEARCH_TOP + 17, 60, SEARCH_TOP + 33);
            let _ = MoveToEx(hdc, 57, SEARCH_TOP + 30, None);
            let _ = LineTo(hdc, 64, SEARCH_TOP + 37);

            let _ = SelectObject(hdc, old_icon_brush);
            let _ = SelectObject(hdc, old_pen);
            let _ = SelectObject(hdc, old_brush);
            let _ = SelectObject(hdc, old_font);
            let _ = SetBkMode(hdc, BACKGROUND_MODE(old_mode as u32));
            let _ = DeleteObject(HGDIOBJ(border_pen.0));
            let _ = DeleteObject(HGDIOBJ(icon_pen.0));
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        }
        WM_SIZE => {
            if wparam.0 as u32 == SIZE_MINIMIZED {
                let _ = ShowWindow(hwnd, SW_HIDE);
                return LRESULT(0);
            }
            let width = (lparam.0 as u32 & 0xffff) as i32;
            let height = ((lparam.0 as u32 >> 16) & 0xffff) as i32;
            let list_width = (width - CONTENT_MARGIN * 2).max(100);
            let (search, results, status) = APP
                .get()
                .and_then(|state| state.lock().ok())
                .map(|state| (state.search, state.results, state.status))
                .unwrap_or_default();
            if let Some(search) = search {
                let _ = SetWindowPos(
                    HWND(search as *mut _),
                    HWND::default(),
                    SEARCH_INPUT_LEFT,
                    SEARCH_INPUT_TOP,
                    (width - SEARCH_INPUT_LEFT - CONTENT_MARGIN).max(100),
                    SEARCH_INPUT_HEIGHT,
                    SWP_NOZORDER,
                );
            }
            if let Some(results) = results {
                let results = HWND(results as *mut _);
                let _ = SetWindowPos(
                    results,
                    HWND::default(),
                    CONTENT_MARGIN,
                    RESULTS_TOP,
                    list_width,
                    (height - RESULTS_TOP - BOTTOM_MARGIN).max(100),
                    SWP_NOZORDER,
                );
                resize_results(results);
            }
            if let Some(status) = status {
                let _ = SetWindowPos(
                    HWND(status as *mut _),
                    HWND::default(),
                    CONTENT_MARGIN,
                    RESULTS_TOP,
                    list_width,
                    (height - RESULTS_TOP - BOTTOM_MARGIN).max(40),
                    SWP_NOZORDER,
                );
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_SYSCOLORCHANGE => {
            apply_system_theme(hwnd);
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            let colors = theme_colors();
            let _ = SetTextColor(hdc, colors.text);
            let _ = SetBkColor(hdc, colors.surface);
            LRESULT(search_brush().0 as isize)
        }
        WM_CTLCOLORSTATIC => {
            let hdc = HDC(wparam.0 as *mut _);
            let colors = theme_colors();
            let _ = SetTextColor(hdc, colors.text);
            if system_backdrop_enabled() {
                let _ = SetBkMode(hdc, TRANSPARENT);
                LRESULT(GetStockObject(NULL_BRUSH).0 as isize)
            } else {
                let _ = SetBkColor(hdc, colors.window);
                LRESULT(window_brush().0 as isize)
            }
        }
        WM_COMMAND => {
            let command_id = (wparam.0 & 0xffff) as usize;
            let notification = ((wparam.0 >> 16) & 0xffff) as u16;
            if command_id == ID_SEARCH && notification == EN_CHANGE as u16 {
                schedule_search(hwnd);
            } else if command_id == ID_SEARCH
                && (notification == EN_SETFOCUS as u16 || notification == EN_KILLFOCUS as u16)
            {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_HOTKEY | WM_DOUBLE_MODIFIER_TAP => {
            toggle_window(hwnd);
            LRESULT(0)
        }
        WM_TRAY_CALLBACK => {
            match lparam.0 as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK | NIN_SELECT => restore_window(hwnd),
                WM_RBUTTONUP | WM_CONTEXTMENU => show_tray_menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        message if message == WM_APP + 3 => {
            restore_window(hwnd);
            LRESULT(0)
        }
        message if TASKBAR_CREATED_MESSAGE.get() == Some(&message) => {
            if let Some(app) = APP.get() {
                let mut app = app.lock().expect("application state");
                app.tray_icon_failures = 0;
                app.tray_error_shown = false;
            }
            attempt_tray_icon(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_INDEX => {
                    poll_background(hwnd);
                }
                TIMER_SEARCH => {
                    let _ = KillTimer(hwnd, TIMER_SEARCH);
                    start_search(hwnd);
                }
                TIMER_TRAY_RETRY => {
                    let _ = attempt_tray_icon(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let close_to_tray = APP
                .get()
                .expect("application state")
                .lock()
                .expect("application state")
                .config
                .as_ref()
                .expect("application config")
                .close_to_tray;
            if close_to_tray {
                let _ = ShowWindow(hwnd, SW_HIDE);
            } else {
                let _ = DestroyWindow(hwnd);
            }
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
            uninstall_keyboard_hook();
            remove_tray_icon(hwnd);
            let _ = KillTimer(hwnd, TIMER_INDEX);
            let _ = KillTimer(hwnd, TIMER_SEARCH);
            let _ = KillTimer(hwnd, TIMER_TRAY_RETRY);
            if let Some(state) = APP.get() {
                if let Some(background) =
                    state.lock().expect("application state").background.as_ref()
                {
                    background.cancel_search();
                }
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

fn wide(value: &str) -> Vec<u16> {
    OsStr::new(value).encode_wide().chain(Some(0)).collect()
}

fn set_status_text(status: isize, text: &str, visible: bool) {
    let text = wide(text);
    unsafe {
        let hwnd = HWND(status as *mut _);
        let _ = SetWindowTextW(hwnd, PCWSTR(text.as_ptr()));
        let _ = ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
    }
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
            (width - WINDOW_WIDTH).max(0) / 2,
            (height - WINDOW_HEIGHT).max(0) / 2,
            WINDOW_WIDTH,
            WINDOW_HEIGHT,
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
