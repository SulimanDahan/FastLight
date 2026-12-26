use super::*;

#[derive(Clone, Copy)]
pub(super) struct ThemeColors {
    pub(super) window: COLORREF,
    pub(super) surface: COLORREF,
    pub(super) text: COLORREF,
    pub(super) border: COLORREF,
    pub(super) accent: COLORREF,
    pub(super) dark: bool,
}

struct ThemeState {
    colors: ThemeColors,
    system_backdrop: bool,
    window_brush: isize,
    search_brush: isize,
}

static THEME: OnceLock<Mutex<ThemeState>> = OnceLock::new();

fn system_theme() -> &'static Mutex<ThemeState> {
    THEME.get_or_init(|| {
        let colors = current_theme_colors();
        Mutex::new(ThemeState {
            colors,
            system_backdrop: false,
            window_brush: unsafe { CreateSolidBrush(colors.window).0 as isize },
            search_brush: unsafe { CreateSolidBrush(colors.surface).0 as isize },
        })
    })
}

pub(super) fn theme_colors() -> ThemeColors {
    system_theme().lock().expect("application theme").colors
}

pub(super) fn system_backdrop_enabled() -> bool {
    system_theme()
        .lock()
        .expect("application theme")
        .system_backdrop
}

pub(super) fn window_brush() -> HBRUSH {
    let theme = system_theme().lock().expect("application theme");
    HBRUSH(theme.window_brush as *mut _)
}

pub(super) fn search_brush() -> HBRUSH {
    let theme = system_theme().lock().expect("application theme");
    HBRUSH(theme.search_brush as *mut _)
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

pub(super) fn apply_system_theme(hwnd: HWND) {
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
        let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_DEFAULT;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of_val(&corner) as u32,
        );
        let backdrop: DWM_SYSTEMBACKDROP_TYPE = DWMSBT_AUTO;
        let backdrop_result = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&backdrop as *const DWM_SYSTEMBACKDROP_TYPE).cast(),
            std::mem::size_of_val(&backdrop) as u32,
        );
        system_theme()
            .lock()
            .expect("application theme")
            .system_backdrop = backdrop_result.is_ok();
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
            let _ = InvalidateRect(results, None, true);
            let _ = InvalidateRect(hwnd, None, true);
        }
    }
}
