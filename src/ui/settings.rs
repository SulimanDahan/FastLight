use super::*;

pub(super) fn sync_startup_entry(config: &Config) -> windows::core::Result<()> {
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

pub(super) fn create_settings_submenu(
    locale: &Locale,
    config: &Config,
) -> windows::core::Result<HMENU> {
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
                for (index, (preset, label)) in HOTKEY_PRESETS.iter().enumerate() {
                    append_menu_text(
                        hotkeys,
                        MF_STRING
                            | if config.hotkey == *preset {
                                MF_CHECKED
                            } else {
                                MF_UNCHECKED
                            },
                        MENU_HOTKEY_FIRST + index,
                        locale.text(label),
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

pub(super) fn append_submenu(
    parent: HMENU,
    submenu: HMENU,
    label: &str,
) -> windows::core::Result<()> {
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

const LANGUAGES: [(&str, &str); 14] = [
    ("ar", "العربية"),
    ("de", "Deutsch"),
    ("en", "English"),
    ("es", "Español"),
    ("fa", "فارسی"),
    ("fr", "Français"),
    ("hi", "हिन्दी"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("ru", "Русский"),
    ("tr", "Türkçe"),
    ("ur", "اردو"),
    ("zh", "简体中文"),
    ("zh-TW", "繁體中文"),
];

pub(super) fn handle_settings_command(hwnd: HWND, command_id: usize) {
    if command_id == MENU_FOLLOW_SYSTEM {
        change_language(hwnd, None);
    } else if command_id >= MENU_LANGUAGE_FIRST
        && command_id < MENU_LANGUAGE_FIRST + LANGUAGES.len()
    {
        change_language(hwnd, Some(LANGUAGES[command_id - MENU_LANGUAGE_FIRST].0));
    } else if (MENU_THEME_FIRST..MENU_THEME_FIRST + THEME_MODES.len()).contains(&command_id) {
        set_appearance(hwnd, THEME_MODES[command_id - MENU_THEME_FIRST].0);
    } else if (MENU_HOTKEY_FIRST..MENU_HOTKEY_FIRST + HOTKEY_PRESETS.len()).contains(&command_id) {
        set_hotkey(hwnd, HOTKEY_PRESETS[command_id - MENU_HOTKEY_FIRST].0);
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

pub(super) fn register_hotkeys(hwnd: HWND, hotkey: &str) -> windows::core::Result<()> {
    unsafe {
        let _ = UnregisterHotKey(hwnd, HOTKEY_PRIMARY);
    }
    ACTIVE_DOUBLE_HOTKEY.store(0, Ordering::Relaxed);
    if let Some(state) = DOUBLE_TAP_STATE.get() {
        *state.lock().expect("double-tap state") = DoubleTapState::default();
    }

    match hotkey {
        "Alt+Space" => unsafe {
            RegisterHotKey(
                hwnd,
                HOTKEY_PRIMARY,
                MOD_ALT | MOD_NOREPEAT,
                VK_SPACE.0 as u32,
            )
        },
        "DoubleCtrl" => {
            ACTIVE_DOUBLE_HOTKEY.store(DoubleModifier::Control.mode(), Ordering::Relaxed);
            Ok(())
        }
        "DoubleShift" => {
            ACTIVE_DOUBLE_HOTKEY.store(DoubleModifier::Shift.mode(), Ordering::Relaxed);
            Ok(())
        }
        "DoubleAlt" => {
            ACTIVE_DOUBLE_HOTKEY.store(DoubleModifier::Alt.mode(), Ordering::Relaxed);
            Ok(())
        }
        _ => Err(windows::core::Error::new(
            windows::core::HRESULT(0x8000_4005u32 as i32),
            format!("Unsupported hotkey: {hotkey}"),
        )),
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

pub(super) fn show_user_error(hwnd: HWND, title: &str, message: &str) {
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
