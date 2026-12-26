//! Native Win32 application window and message-loop implementation.
//!
//! This module owns the search UI, result list, global hotkeys, tray lifecycle,
//! settings menu, shell integration, and communication with the index/search
//! worker threads.

use crate::{
    config::Config,
    i18n::Locale,
    indexer::{format_file_size, format_modified_time, FileEntry},
    mft,
    search::SearchIndex,
};
use crossbeam_channel::{unbounded, Receiver};
use std::{
    cell::RefCell,
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    sync::{
        atomic::{AtomicBool, AtomicIsize, Ordering},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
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
                DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
                DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWM_WINDOW_CORNER_PREFERENCE,
            },
            Gdi::{
                BeginPaint, CreatePen, CreateSolidBrush, DeleteObject, Ellipse, EndPaint, FillRect,
                GetSysColor, InvalidateRect, LineTo, MoveToEx, RoundRect, ScreenToClient,
                SelectObject, SetBkColor, SetTextColor, COLOR_HIGHLIGHT, HBRUSH, HDC, HGDIOBJ,
                PAINTSTRUCT, PS_SOLID,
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
                InitCommonControlsEx, EM_SETCUEBANNER, EM_SETSEL, ICC_LISTVIEW_CLASSES,
                INITCOMMONCONTROLSEX, LVCF_TEXT, LVCF_WIDTH, LVCOLUMNW, LVHITTESTINFO, LVIF_TEXT,
                LVIS_SELECTED, LVITEMW, LVM_DELETEALLITEMS, LVM_GETHEADER, LVM_GETNEXTITEM,
                LVM_HITTEST, LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVM_SETBKCOLOR, LVM_SETCOLUMNW,
                LVM_SETCOLUMNWIDTH, LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMSTATE,
                LVM_SETITEMTEXTW, LVM_SETTEXTBKCOLOR, LVM_SETTEXTCOLOR, LVNI_SELECTED,
                LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_REPORT, LVS_SHOWSELALWAYS,
                LVS_SINGLESEL, NMHDR, NM_DBLCLK, NM_RCLICK,
            },
            Input::KeyboardAndMouse::{
                RegisterHotKey, SetFocus, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT,
                MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, VK_ESCAPE, VK_F, VK_LCONTROL, VK_LMENU,
                VK_LSHIFT, VK_RCONTROL, VK_RETURN, VK_RMENU, VK_RSHIFT, VK_SPACE,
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
const HOTKEY_BACKUP: i32 = 2;
const HOTKEY_PRESETS: [&str; 4] = ["Alt+Space", "Ctrl+Alt+F", "Ctrl+Space", "Ctrl+Shift+Space"];
const DOUBLE_TAP_INTERVAL: Duration = Duration::from_millis(350);
const MAX_MODIFIER_TAP_DURATION: Duration = Duration::from_millis(300);
thread_local! {
    static ACTIVE_SHELL_MENU: RefCell<Option<(Option<IContextMenu2>, Option<IContextMenu3>)>> =
        RefCell::new(None);
}
#[derive(Default)]
struct AppState {
    search: Option<isize>,
    results: Option<isize>,
    status: Option<isize>,
    index: Arc<SearchIndex>,
    receiver: Option<Receiver<IndexMessage>>,
    search_sender: Option<crossbeam_channel::Sender<SearchMessage>>,
    search_receiver: Option<Receiver<SearchMessage>>,
    search_revision: u64,
    active_search: Option<Arc<AtomicBool>>,
    result_rows: Vec<FileEntry>,
    config: Option<Config>,
    locale: Option<Locale>,
    tray_icon_failures: usize,
    tray_error_shown: bool,
}

pub enum IndexMessage {
    Progress(usize),
    Building(usize),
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
static THEME: OnceLock<Mutex<ThemeState>> = OnceLock::new();
static TASKBAR_CREATED_MESSAGE: OnceLock<u32> = OnceLock::new();
static DOUBLE_TAP_STATE: OnceLock<Mutex<DoubleTapState>> = OnceLock::new();
static KEYBOARD_HOOK: AtomicIsize = AtomicIsize::new(0);
static FLOATING_WINDOW: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone, Copy)]
struct ThemeColors {
    window: COLORREF,
    surface: COLORREF,
    text: COLORREF,
    border: COLORREF,
    accent: COLORREF,
    dark: bool,
}

struct ThemeState {
    colors: ThemeColors,
    window_brush: isize,
    search_brush: isize,
}

#[derive(Default)]
struct DoubleTapState {
    down: [bool; 6],
    tap_eligible: [bool; 6],
    double_candidate: [bool; 6],
    pressed_at: [Option<Instant>; 6],
    last_tap: [Option<Instant>; 3],
}

impl DoubleTapState {
    fn process(&mut self, virtual_key: u32, key_down: bool, now: Instant) -> bool {
        let Some(key_index) = modifier_key_index(virtual_key) else {
            if key_down {
                self.last_tap.fill(None);
                for index in 0..self.down.len() {
                    if self.down[index] {
                        self.tap_eligible[index] = false;
                        self.double_candidate[index] = false;
                    }
                }
            }
            return false;
        };
        let group = key_index / 2;

        if key_down {
            if self.down[key_index] {
                return false;
            }
            let another_modifier_is_down = self
                .down
                .iter()
                .enumerate()
                .any(|(index, down)| *down && index != key_index);
            if another_modifier_is_down {
                self.last_tap.fill(None);
                for index in 0..self.down.len() {
                    if self.down[index] {
                        self.tap_eligible[index] = false;
                        self.double_candidate[index] = false;
                    }
                }
                self.tap_eligible[key_index] = false;
                self.double_candidate[key_index] = false;
            } else {
                for other_group in 0..self.last_tap.len() {
                    if other_group != group {
                        self.last_tap[other_group] = None;
                    }
                }
                self.double_candidate[key_index] = self.last_tap[group]
                    .is_some_and(|last_tap| now.duration_since(last_tap) <= DOUBLE_TAP_INTERVAL);
                self.last_tap[group] = None;
                self.tap_eligible[key_index] = true;
            }
            self.down[key_index] = true;
            self.pressed_at[key_index] = Some(now);
            return false;
        }

        if !self.down[key_index] {
            return false;
        }
        self.down[key_index] = false;
        let duration = self.pressed_at[key_index]
            .take()
            .map(|pressed| now.duration_since(pressed));
        let tapped = self.tap_eligible[key_index]
            && duration.is_some_and(|duration| duration <= MAX_MODIFIER_TAP_DURATION);
        let double_tap = tapped && self.double_candidate[key_index];
        if tapped && !double_tap {
            self.last_tap[group] = Some(now);
        } else {
            self.last_tap[group] = None;
        }
        self.tap_eligible[key_index] = false;
        self.double_candidate[key_index] = false;
        double_tap
    }
}

fn modifier_key_index(virtual_key: u32) -> Option<usize> {
    match virtual_key {
        value if value == VK_LCONTROL.0 as u32 => Some(0),
        value if value == VK_RCONTROL.0 as u32 => Some(1),
        value if value == VK_LMENU.0 as u32 => Some(2),
        value if value == VK_RMENU.0 as u32 => Some(3),
        value if value == VK_LSHIFT.0 as u32 => Some(4),
        value if value == VK_RSHIFT.0 as u32 => Some(5),
        _ => None,
    }
}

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
                    .process(event.vkCode, key_down, Instant::now());
                if triggered {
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

fn system_theme() -> &'static Mutex<ThemeState> {
    THEME.get_or_init(|| {
        let colors = current_theme_colors();
        Mutex::new(ThemeState {
            colors,
            window_brush: unsafe { CreateSolidBrush(colors.window).0 as isize },
            search_brush: unsafe { CreateSolidBrush(colors.surface).0 as isize },
        })
    })
}

fn current_theme_colors() -> ThemeColors {
    let key = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let value_name = wide("AppsUseLightTheme");
    let mut use_light_theme = 1u32;
    let mut size = std::mem::size_of_val(&use_light_theme) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut use_light_theme as *mut u32).cast()),
            Some(&mut size),
        )
    };
    let system_dark = status.0 == 0 && use_light_theme == 0;
    let appearance = APP
        .get()
        .and_then(|state| state.lock().ok())
        .and_then(|state| {
            state
                .config
                .as_ref()
                .map(|config| config.appearance.clone())
        })
        .unwrap_or_else(|| "system".to_owned());
    let dark = match appearance.as_str() {
        "light" => false,
        "dark" => true,
        _ => system_dark,
    };
    ThemeColors {
        window: if dark {
            COLORREF(0x001d_1d1d)
        } else {
            COLORREF(0x00f6_f6_f6)
        },
        surface: if dark {
            COLORREF(0x002b_2b2b)
        } else {
            COLORREF(0x00ff_ffff)
        },
        text: if dark {
            COLORREF(0x00f2_f2f2)
        } else {
            COLORREF(0x001b_1b1b)
        },
        border: if dark {
            COLORREF(0x0044_4444)
        } else {
            COLORREF(0x00d6_d6d6)
        },
        accent: COLORREF(unsafe { GetSysColor(COLOR_HIGHLIGHT) }),
        dark,
    }
}

fn apply_system_theme(hwnd: HWND) {
    let colors = current_theme_colors();
    {
        let mut theme = system_theme().lock().expect("application theme");
        unsafe {
            let _ = DeleteObject(HGDIOBJ(theme.window_brush as *mut _));
            let _ = DeleteObject(HGDIOBJ(theme.search_brush as *mut _));
            theme.window_brush = CreateSolidBrush(colors.window).0 as isize;
            theme.search_brush = CreateSolidBrush(colors.surface).0 as isize;
        }
        theme.colors = colors;
    }

    unsafe {
        let dark_mode = i32::from(colors.dark);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark_mode as *const i32).cast(),
            std::mem::size_of_val(&dark_mode) as u32,
        );
        let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of_val(&corner) as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&colors.border as *const COLORREF).cast(),
            std::mem::size_of_val(&colors.border) as u32,
        );
    }

    if let Some(results) = APP
        .get()
        .and_then(|state| state.lock().ok())
        .and_then(|state| state.results)
    {
        let results = HWND(results as *mut _);
        unsafe {
            let _ = SendMessageW(
                results,
                LVM_SETBKCOLOR,
                WPARAM(0),
                LPARAM(colors.window.0 as isize),
            );
            let _ = SendMessageW(
                results,
                LVM_SETTEXTBKCOLOR,
                WPARAM(0),
                LPARAM(colors.window.0 as isize),
            );
            let _ = SendMessageW(
                results,
                LVM_SETTEXTCOLOR,
                WPARAM(0),
                LPARAM(colors.text.0 as isize),
            );
            let _ = InvalidateRect(results, None, true);
            let _ = InvalidateRect(hwnd, None, true);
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
            780,
            460,
            HWND::default(),
            HMENU::default(),
            instance,
            None,
        )
    }?;
    apply_system_theme(hwnd);
    center_window(hwnd, !start_hidden);
    install_keyboard_hook(hwnd, instance)?;
    attempt_tray_icon(hwnd);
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
    if let Err(error) = register_hotkeys(hwnd, &hotkey) {
        show_user_error(hwnd, &localized("app_name"), &error.to_string());
    }
    unsafe {
        let _ = SetTimer(hwnd, TIMER_INDEX, 150, None);
    }
    Ok(hwnd)
}

fn window_brush() -> HBRUSH {
    let theme = system_theme().lock().expect("application theme");
    HBRUSH(theme.window_brush as *mut _)
}

fn search_brush() -> HBRUSH {
    let theme = system_theme().lock().expect("application theme");
    HBRUSH(theme.search_brush as *mut _)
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

fn create_settings_submenu(locale: &Locale, config: &Config) -> windows::core::Result<HMENU> {
    unsafe {
        let settings = CreatePopupMenu()?;
        let result = (|| -> windows::core::Result<()> {
            let languages = CreatePopupMenu()?;
            append_submenu(settings, languages, locale.text("language"))?;
            append_menu_text(
                languages,
                MF_STRING
                    | if config.follow_system_language {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    },
                MENU_FOLLOW_SYSTEM,
                locale.text("follow_system_language"),
            )?;
            AppendMenuW(languages, MF_SEPARATOR, 0, PCWSTR::null())?;
            for (index, (code, name)) in LANGUAGES.iter().enumerate() {
                let checked = !config.follow_system_language && config.language == *code;
                append_menu_text(
                    languages,
                    MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED },
                    MENU_LANGUAGE_FIRST + index,
                    name,
                )?;
            }

            AppendMenuW(settings, MF_SEPARATOR, 0, PCWSTR::null())?;
            let appearance = CreatePopupMenu()?;
            let appearance_result = (|| -> windows::core::Result<()> {
                for (index, (mode, key)) in THEME_MODES.iter().enumerate() {
                    append_menu_text(
                        appearance,
                        MF_STRING
                            | if config.appearance == *mode {
                                MF_CHECKED
                            } else {
                                MF_UNCHECKED
                            },
                        MENU_THEME_FIRST + index,
                        locale.text(key),
                    )?;
                }
                Ok(())
            })();
            if let Err(error) = appearance_result {
                let _ = DestroyMenu(appearance);
                return Err(error);
            }
            if let Err(error) = append_submenu(settings, appearance, locale.text("theme")) {
                let _ = DestroyMenu(appearance);
                return Err(error);
            }

            AppendMenuW(settings, MF_SEPARATOR, 0, PCWSTR::null())?;
            for (id, checked, key) in [
                (MENU_SHOW_PATH, config.show_path, "show_file_path"),
                (MENU_SHOW_SIZE, config.show_size, "show_file_size"),
                (
                    MENU_SHOW_MODIFIED,
                    config.show_modified,
                    "show_modified_date",
                ),
            ] {
                append_menu_text(
                    settings,
                    MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED },
                    id,
                    locale.text(key),
                )?;
            }

            AppendMenuW(settings, MF_SEPARATOR, 0, PCWSTR::null())?;
            let hotkeys = CreatePopupMenu()?;
            let hotkey_result = (|| -> windows::core::Result<()> {
                for (index, preset) in HOTKEY_PRESETS.iter().enumerate() {
                    append_menu_text(
                        hotkeys,
                        MF_STRING
                            | if config.hotkey == *preset {
                                MF_CHECKED
                            } else {
                                MF_UNCHECKED
                            },
                        MENU_HOTKEY_FIRST + index,
                        preset,
                    )?;
                }
                Ok(())
            })();
            if let Err(error) = hotkey_result {
                let _ = DestroyMenu(hotkeys);
                return Err(error);
            }
            if let Err(error) = append_submenu(settings, hotkeys, locale.text("hotkey")) {
                let _ = DestroyMenu(hotkeys);
                return Err(error);
            }

            AppendMenuW(settings, MF_SEPARATOR, 0, PCWSTR::null())?;
            for (id, checked, key) in [
                (
                    MENU_START_WITH_WINDOWS,
                    config.start_with_windows,
                    "start_with_windows",
                ),
                (
                    MENU_START_MINIMIZED,
                    config.start_minimized,
                    "start_minimized",
                ),
                (MENU_CLOSE_TO_TRAY, config.close_to_tray, "close_to_tray"),
            ] {
                append_menu_text(
                    settings,
                    MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED },
                    id,
                    locale.text(key),
                )?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            let _ = DestroyMenu(settings);
            return Err(error);
        }
        Ok(settings)
    }
}

fn append_submenu(parent: HMENU, submenu: HMENU, label: &str) -> windows::core::Result<()> {
    let label = wide(label);
    unsafe {
        AppendMenuW(
            parent,
            MF_POPUP | MF_STRING,
            submenu.0 as usize,
            PCWSTR(label.as_ptr()),
        )
    }
}

fn append_menu_text(
    menu: HMENU,
    flags: MENU_ITEM_FLAGS,
    id: usize,
    label: &str,
) -> windows::core::Result<()> {
    let label = wide(label);
    unsafe { AppendMenuW(menu, flags, id, PCWSTR(label.as_ptr())) }
}

const LANGUAGES: [(&str, &str); 11] = [
    ("ar", "العربية"),
    ("de", "Deutsch"),
    ("en", "English"),
    ("es", "Español"),
    ("fa", "فارسی"),
    ("fr", "Français"),
    ("hi", "हिन्दी"),
    ("ru", "Русский"),
    ("tr", "Türkçe"),
    ("ur", "اردو"),
    ("zh", "中文"),
];

fn handle_settings_command(hwnd: HWND, command_id: usize) {
    if command_id == MENU_FOLLOW_SYSTEM {
        change_language(hwnd, None);
    } else if command_id >= MENU_LANGUAGE_FIRST
        && command_id < MENU_LANGUAGE_FIRST + LANGUAGES.len()
    {
        change_language(hwnd, Some(LANGUAGES[command_id - MENU_LANGUAGE_FIRST].0));
    } else if (MENU_THEME_FIRST..MENU_THEME_FIRST + THEME_MODES.len()).contains(&command_id) {
        set_appearance(hwnd, THEME_MODES[command_id - MENU_THEME_FIRST].0);
    } else if (MENU_HOTKEY_FIRST..MENU_HOTKEY_FIRST + HOTKEY_PRESETS.len()).contains(&command_id) {
        set_hotkey(hwnd, HOTKEY_PRESETS[command_id - MENU_HOTKEY_FIRST]);
    } else if [
        MENU_START_WITH_WINDOWS,
        MENU_START_MINIMIZED,
        MENU_CLOSE_TO_TRAY,
        MENU_SHOW_PATH,
        MENU_SHOW_SIZE,
        MENU_SHOW_MODIFIED,
    ]
    .contains(&command_id)
    {
        toggle_config_setting(hwnd, command_id);
    }
}

fn hotkey_definition(hotkey: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    match hotkey {
        "Alt+Space" => Some((MOD_ALT | MOD_NOREPEAT, VK_SPACE.0 as u32)),
        "Ctrl+Alt+F" => Some((MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_F.0 as u32)),
        "Ctrl+Space" => Some((MOD_CONTROL | MOD_NOREPEAT, VK_SPACE.0 as u32)),
        "Ctrl+Shift+Space" => Some((MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, VK_SPACE.0 as u32)),
        _ => None,
    }
}

fn register_hotkeys(hwnd: HWND, hotkey: &str) -> windows::core::Result<()> {
    let (modifiers, key) = hotkey_definition(hotkey).ok_or_else(|| {
        windows::core::Error::new(
            windows::core::HRESULT(0x8000_4005u32 as i32),
            format!("Unsupported hotkey: {hotkey}"),
        )
    })?;
    unsafe {
        let _ = UnregisterHotKey(hwnd, HOTKEY_PRIMARY);
        let _ = UnregisterHotKey(hwnd, HOTKEY_BACKUP);
    }

    match unsafe { RegisterHotKey(hwnd, HOTKEY_PRIMARY, modifiers, key) } {
        Ok(()) => {
            if hotkey != "Ctrl+Alt+F" {
                if let Err(error) = unsafe {
                    RegisterHotKey(
                        hwnd,
                        HOTKEY_BACKUP,
                        MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                        VK_F.0 as u32,
                    )
                } {
                    show_user_error(hwnd, &localized("app_name"), &error.to_string());
                }
            }
            Ok(())
        }
        Err(error) => {
            if hotkey != "Ctrl+Alt+F" {
                let _ = unsafe {
                    RegisterHotKey(
                        hwnd,
                        HOTKEY_BACKUP,
                        MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                        VK_F.0 as u32,
                    )
                };
            }
            Err(error)
        }
    }
}

fn set_hotkey(hwnd: HWND, hotkey: &str) {
    let Some(app) = APP.get() else {
        return;
    };
    let previous = app
        .lock()
        .expect("application state")
        .config
        .clone()
        .expect("application config");
    if previous.hotkey == hotkey {
        return;
    }
    let mut updated = previous.clone();
    updated.hotkey = hotkey.to_owned();

    if let Err(error) = register_hotkeys(hwnd, &updated.hotkey) {
        let mut message = error.to_string();
        if let Err(restore_error) = register_hotkeys(hwnd, &previous.hotkey) {
            message.push_str(&format!(
                "\nCould not restore the previous hotkey: {restore_error}"
            ));
        }
        show_user_error(hwnd, &localized("app_name"), &message);
        return;
    }
    if let Err(error) = updated.save() {
        let mut message = error.to_string();
        if let Err(restore_error) = register_hotkeys(hwnd, &previous.hotkey) {
            message.push_str(&format!(
                "\nCould not restore the previous hotkey: {restore_error}"
            ));
        }
        show_user_error(hwnd, &localized("app_name"), &message);
        return;
    }
    app.lock().expect("application state").config = Some(updated);
}

fn change_language(hwnd: HWND, language: Option<&str>) {
    let Some(app) = APP.get() else {
        return;
    };
    let mut config = app
        .lock()
        .expect("application state")
        .config
        .clone()
        .expect("application config");
    let selected_language = language
        .map(str::to_owned)
        .unwrap_or_else(|| Locale::system_code().to_owned());
    let locale = match Locale::load(&selected_language).or_else(|_| Locale::load("en")) {
        Ok(locale) => locale,
        Err(error) => {
            show_user_error(hwnd, &localized("app_name"), &error.to_string());
            return;
        }
    };
    config.follow_system_language = language.is_none();
    config.language = language.unwrap_or_default().to_owned();
    if let Err(error) = config.save() {
        show_user_error(hwnd, &localized("app_name"), &error.to_string());
        return;
    }
    let mut state = app.lock().expect("application state");
    state.config = Some(config);
    state.locale = Some(locale);
    drop(state);
    refresh_localized_ui(hwnd);
}

fn toggle_config_setting(hwnd: HWND, command_id: usize) {
    let Some(app) = APP.get() else {
        return;
    };
    let previous = app
        .lock()
        .expect("application state")
        .config
        .clone()
        .expect("application config");
    let mut updated = previous.clone();
    match command_id {
        MENU_START_WITH_WINDOWS => updated.start_with_windows = !updated.start_with_windows,
        MENU_START_MINIMIZED => updated.start_minimized = !updated.start_minimized,
        MENU_CLOSE_TO_TRAY => updated.close_to_tray = !updated.close_to_tray,
        _ => return,
    }
    if let Err(error) = updated.save() {
        show_user_error(hwnd, &localized("app_name"), &error.to_string());
        return;
    }
    let startup_setting_changed = command_id != MENU_CLOSE_TO_TRAY;
    if startup_setting_changed {
        if let Err(error) = sync_startup_entry(&updated) {
            let mut message = error.to_string();
            if let Err(rollback_error) = previous.save() {
                message.push_str(&format!(
                    "\nCould not restore the previous settings: {rollback_error}"
                ));
            }
            if let Err(rollback_error) = sync_startup_entry(&previous) {
                message.push_str(&format!(
                    "\nCould not restore the previous Windows startup entry: {rollback_error}"
                ));
            }
            show_user_error(hwnd, &localized("app_name"), &message);
            return;
        }
    }
    app.lock().expect("application state").config = Some(updated);
}

fn set_appearance(hwnd: HWND, appearance: &str) {
    let Some(app) = APP.get() else {
        return;
    };
    let mut updated = app
        .lock()
        .expect("application state")
        .config
        .clone()
        .expect("application config");
    if updated.appearance == appearance {
        return;
    }
    updated.appearance = appearance.to_owned();
    if let Err(error) = updated.save() {
        show_user_error(hwnd, &localized("app_name"), &error.to_string());
        return;
    }
    app.lock().expect("application state").config = Some(updated);
    apply_system_theme(hwnd);
}

fn refresh_localized_ui(hwnd: HWND) {
    let Some(app) = APP.get() else {
        return;
    };
    let Ok(state) = app.lock() else {
        return;
    };
    let Some(locale) = state.locale.as_ref() else {
        return;
    };
    let title = wide(locale.text("window_title"));
    let hint = wide(locale.text("search_hint"));
    let columns = [
        wide(locale.text("file_name")),
        wide(locale.text("file_path")),
        wide(locale.text("file_size")),
    ];
    let search = state.search.map(|handle| HWND(handle as *mut _));
    let results = state.results.map(|handle| HWND(handle as *mut _));
    let is_rtl = locale.is_rtl();
    drop(state);

    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(title.as_ptr()));
        if let Some(search) = search {
            let _ = SendMessageW(
                search,
                EM_SETCUEBANNER,
                WPARAM(1),
                LPARAM(PCWSTR(hint.as_ptr()).0 as isize),
            );
        }
        if let Some(results) = results {
            for (index, text) in columns.iter().enumerate() {
                let column = LVCOLUMNW {
                    mask: LVCF_TEXT,
                    pszText: PWSTR(text.as_ptr() as *mut u16),
                    ..Default::default()
                };
                let _ = SendMessageW(
                    results,
                    LVM_SETCOLUMNW,
                    WPARAM(index),
                    LPARAM(&column as *const LVCOLUMNW as isize),
                );
            }
        }
        let mut style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let rtl_flags = (WS_EX_LAYOUTRTL | WS_EX_RTLREADING).0 as isize;
        if is_rtl {
            style |= rtl_flags;
        } else {
            style &= !rtl_flags;
        }
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style);
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

fn show_user_error(hwnd: HWND, title: &str, message: &str) {
    let title = wide(title);
    let message = wide(message);
    unsafe {
        let _ = MessageBoxW(
            hwnd,
            PCWSTR(message.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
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
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                68,
                22,
                688,
                44,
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
                HINSTANCE::default(),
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
            let hdc = HDC(wparam.0 as *mut _);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let _ = FillRect(hdc, &client, window_brush());
            LRESULT(1)
        }
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut paint);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let colors = system_theme().lock().expect("application theme").colors;
            let pen = CreatePen(PS_SOLID, 1, colors.accent);
            let old_brush = SelectObject(hdc, HGDIOBJ(search_brush().0));
            let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));

            let _ = RoundRect(hdc, 24, 18, client.right - 24, 70, 12, 12);
            let _ = Ellipse(hdc, 40, 31, 56, 47);
            let _ = MoveToEx(hdc, 53, 45, None);
            let _ = LineTo(hdc, 60, 52);

            let _ = SelectObject(hdc, old_pen);
            let _ = SelectObject(hdc, old_brush);
            let _ = DeleteObject(HGDIOBJ(pen.0));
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
            let list_width = (width - 32).max(100);
            if let Some(state) = APP.get() {
                let state = state.lock().expect("application state");
                if let Some(search) = state.search {
                    let _ = SetWindowPos(
                        HWND(search as *mut _),
                        HWND::default(),
                        68,
                        22,
                        (width - 92).max(100),
                        44,
                        SWP_NOZORDER,
                    );
                }
                if let Some(results) = state.results {
                    let results = HWND(results as *mut _);
                    let _ = SetWindowPos(
                        results,
                        HWND::default(),
                        24,
                        86,
                        list_width,
                        (height - 110).max(100),
                        SWP_NOZORDER,
                    );
                    let _ = SendMessageW(results, LVM_SETCOLUMNWIDTH, WPARAM(0), LPARAM(320));
                    let _ = SendMessageW(
                        results,
                        LVM_SETCOLUMNWIDTH,
                        WPARAM(1),
                        LPARAM((list_width - 420).max(160) as isize),
                    );
                    let _ = SendMessageW(results, LVM_SETCOLUMNWIDTH, WPARAM(2), LPARAM(100));
                }
                if let Some(status) = state.status {
                    let _ = SetWindowPos(
                        HWND(status as *mut _),
                        HWND::default(),
                        24,
                        112,
                        list_width,
                        (height - 134).max(40),
                        SWP_NOZORDER,
                    );
                }
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_SYSCOLORCHANGE => {
            apply_system_theme(hwnd);
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            let colors = system_theme().lock().expect("application theme").colors;
            let _ = SetTextColor(hdc, colors.text);
            let _ = SetBkColor(hdc, colors.surface);
            LRESULT(search_brush().0 as isize)
        }
        WM_CTLCOLORSTATIC => {
            let hdc = HDC(wparam.0 as *mut _);
            let colors = system_theme().lock().expect("application theme").colors;
            let _ = SetTextColor(hdc, colors.text);
            let _ = SetBkColor(hdc, colors.window);
            LRESULT(window_brush().0 as isize)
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
                    poll_index(hwnd);
                    poll_search_results();
                }
                TIMER_SEARCH => {
                    let _ = KillTimer(hwnd, TIMER_SEARCH);
                    start_search(hwnd);
                }
                TIMER_TRAY_RETRY => attempt_tray_icon(hwnd),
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
            let _ = UnregisterHotKey(hwnd, HOTKEY_BACKUP);
            remove_tray_icon(hwnd);
            let _ = KillTimer(hwnd, TIMER_INDEX);
            let _ = KillTimer(hwnd, TIMER_SEARCH);
            let _ = KillTimer(hwnd, TIMER_TRAY_RETRY);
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
                | WS_VSCROLL
                | WS_TABSTOP
                | WINDOW_STYLE(LVS_REPORT | LVS_SHOWSELALWAYS | LVS_SINGLESEL),
            24,
            86,
            732,
            342,
            parent,
            HMENU(ID_RESULTS as *mut _),
            HINSTANCE::default(),
            None,
        )
    }?;
    let extended_style = LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER;
    let _ = unsafe {
        SendMessageW(
            list,
            LVM_SETEXTENDEDLISTVIEWSTYLE,
            WPARAM(extended_style as usize),
            LPARAM(extended_style as isize),
        )
    };
    let colors = system_theme().lock().expect("application theme").colors;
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
    if let Some(status) = app.status {
        let text = app
            .locale
            .as_ref()
            .map(|locale| locale.text("search_hint"))
            .unwrap_or("search_hint");
        set_status_text(status, text, true);
    }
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
    if let Some(status) = APP
        .get()
        .and_then(|state| state.lock().ok())
        .and_then(|state| state.status)
    {
        set_status_text(status, &localized("searching_query"), true);
    }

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

fn poll_index(hwnd: HWND) {
    let Some(app) = APP.get() else { return };
    let mut app = app.lock().expect("application state");
    let Some(receiver) = app.receiver.as_ref() else {
        return;
    };
    let mut completed = None;
    loop {
        match receiver.try_recv() {
            Ok(IndexMessage::Progress(count)) => update_index_status(&app, count, false),
            Ok(IndexMessage::Building(count)) => update_index_status(&app, count, true),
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

fn attempt_tray_icon(hwnd: HWND) {
    match add_tray_icon(hwnd) {
        Ok(()) => {
            let _ = unsafe { KillTimer(hwnd, TIMER_TRAY_RETRY) };
            if let Some(app) = APP.get() {
                let mut app = app.lock().expect("application state");
                app.tray_icon_failures = 0;
                app.tray_error_shown = false;
            }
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
                return;
            }

            if should_show_error && failures >= TRAY_RETRY_NOTICE_AFTER {
                let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
                center_window(hwnd, true);
                show_window_creation_error(hwnd, error);
            }
        }
    }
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
            (width - 780).max(0) / 2,
            (height - 460).max(0) / 2,
            780,
            460,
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
