use super::*;

pub(super) fn open_selected() {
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

pub(super) fn show_file_context_menu(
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

pub(super) fn forward_shell_menu_message(
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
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
