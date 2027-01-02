// 使用系统对话框布局单位和字体，支持 DPI、Tab、回车和 Esc，无需额外资源文件。
use super::*;
use std::sync::mpsc::Receiver;

const ADDRESS: i32 = 101;
const SHARE: i32 = 102;
const MANAGE: i32 = 103;

fn template(pick: bool, secret: bool) -> Vec<u32> {
    let style = if pick || secret { 0 } else { WS_MINIMIZEBOX }
        | WS_POPUP
        | WS_CAPTION
        | WS_SYSMENU
        | (DS_CENTER | DS_SETFONT) as u32;
    let mut words = vec![
        style as u16,
        (style >> 16) as u16,
        0,
        0,
        if pick || secret { 4 } else { 12 },
        0,
        0,
        if pick {
            398
        } else if secret {
            278
        } else {
            464
        },
        if pick || secret { 113 } else { 161 },
        0,
        0,
    ];
    words.extend(wide("DeskLink"));
    words.push(10);
    words.extend(wide("Microsoft YaHei UI"));
    // 标准 DLGTEMPLATE 的每个控件都必须从 DWORD 边界开始。
    let main = [
        (0, 0x80, BS_GROUPBOX as u32, [12, 10, 193, 137], "本机共享"),
        (0, 0x82, 0, [24, 30, 165, 12], "本机名称"),
        (
            104,
            0x81,
            ES_READONLY as u32 | WS_TABSTOP,
            [24, 47, 165, 16],
            "",
        ),
        (105, 0x82, 0, [24, 69, 168, 36], "未共享 · TCP 49215"),
        (SHARE, 0x80, WS_TABSTOP, [24, 112, 76, 22], "开启共享"),
        (MANAGE, 0x80, WS_TABSTOP, [106, 112, 85, 22], "管理访问"),
        (
            0,
            0x80,
            BS_GROUPBOX as u32,
            [215, 10, 237, 137],
            "连接远程桌面",
        ),
        (0, 0x82, 0, [228, 30, 210, 12], "IP 或主机名"),
        (
            ADDRESS,
            0x81,
            WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            [228, 46, 210, 19],
            "",
        ),
        (
            106,
            0x80,
            WS_TABSTOP | BS_AUTOCHECKBOX as u32,
            [228, 70, 210, 15],
            "自动同步剪贴板",
        ),
        (
            107,
            0x82,
            0,
            [228, 88, 210, 22],
            "优先使用 SSH 密钥，也可直接输入共享密码。",
        ),
        (
            IDOK,
            0x80,
            WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            [353, 112, 85, 22],
            "连接",
        ),
    ];
    let choices = [
        (104, 0x82, 0, [14, 12, 370, 16], ""),
        (
            ADDRESS,
            0x85,
            WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
            [14, 34, 370, 140],
            "",
        ),
        (
            IDOK,
            0x80,
            WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            [265, 80, 56, 20],
            "确定",
        ),
        (IDCANCEL, 0x80, WS_TABSTOP, [328, 80, 56, 20], "取消"),
    ];
    let masked = [
        (104, 0x82, 0, [14, 10, 250, 32], ""),
        (
            ADDRESS,
            0x81,
            WS_BORDER | WS_TABSTOP | ES_PASSWORD as u32 | ES_AUTOHSCROLL as u32,
            [14, 46, 250, 18],
            "",
        ),
        (
            IDOK,
            0x80,
            WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            [145, 80, 56, 20],
            "确定",
        ),
        (IDCANCEL, 0x80, WS_TABSTOP, [208, 80, 56, 20], "取消"),
    ];
    let controls = if secret {
        masked.as_slice()
    } else if pick {
        choices.as_slice()
    } else {
        main.as_slice()
    };
    for &(id, class, style, rect, title) in controls {
        if words.len() % 2 != 0 {
            words.push(0);
        }
        let style = style | WS_CHILD | WS_VISIBLE;
        words.extend([style as u16, (style >> 16) as u16, 0, 0]);
        words.extend(rect);
        words.extend([id as u16, 0xffff, class]);
        words.extend(wide(title));
        words.push(0);
    }
    words
        .chunks(2)
        .map(|w| w[0] as u32 | ((w.get(1).copied().unwrap_or(0) as u32) << 16))
        .collect()
}

use crate::session::{open_remote, start_sharing, Sharing};
struct Home {
    addr: String,
    sync: bool,
    live: Option<Sharing>,
    pending: Option<Receiver<Result<Sharing>>>,
    service: bool,
}
unsafe fn show_state(hwnd: HWND, label: &str, status: &str) {
    SetDlgItemTextW(hwnd, SHARE, wide(label).as_ptr());
    SetDlgItemTextW(hwnd, 105, wide(status).as_ptr());
}
unsafe extern "system" fn dialog(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if message == WM_INITDIALOG {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp);
        let home = &*(lp as *const Home);
        SetDlgItemTextW(
            hwnd,
            104,
            wide(&std::env::var("COMPUTERNAME").unwrap_or_default()).as_ptr(),
        );
        SetDlgItemTextW(hwnd, ADDRESS, wide(&home.addr).as_ptr());
        SendDlgItemMessageW(hwnd, 106, BM_SETCHECK, home.sync as usize, 0);
        SetTimer(hwnd, 1, 300, None);
        windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(GetDlgItem(hwnd, ADDRESS));
        return 0;
    }
    let home = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Home;
    if home.is_null() {
        return 0;
    }
    if message == WM_TIMER {
        if (*home).live.is_none() && (*home).pending.is_none() {
            let on = crate::service::running();
            if on != (*home).service {
                (*home).service = on;
                if on {
                    show_state(
                        hwnd,
                        "服务管理",
                        "系统服务已启动 · TCP 49215\n共享物理控制台和 Windows 登录界面，关闭窗口后服务继续运行。",
                    );
                    SetDlgItemTextW(hwnd, MANAGE, w!("服务授权"));
                } else {
                    show_state(hwnd, "开启共享", "未共享 · TCP 49215");
                    SetDlgItemTextW(hwnd, MANAGE, w!("管理访问"));
                }
            }
        }
        if let Some(result) = (*home).pending.as_ref().map(|r| r.try_recv()) {
            match result {
                Err(std::sync::mpsc::TryRecvError::Empty) => return 1,
                Ok(Ok(server)) => {
                    (*home).live = Some(server);
                    show_state(
                        hwnd,
                        "停止共享",
                        "正在共享 · TCP 49215\n可最小化窗口，关闭窗口将停止共享。",
                    );
                }
                Ok(Err(e)) => show_state(hwnd, "重新开启", &e.to_string()),
                _ => show_state(hwnd, "重新开启", "共享启动失败"),
            }
            (*home).pending = None;
        } else if (*home)
            .live
            .as_mut()
            .is_some_and(|s| !matches!(s.0.try_wait(), Ok(None)))
        {
            (*home).live = None;
            show_state(hwnd, "重新开启", "共享已中断");
        }
        return 1;
    }
    if message != WM_COMMAND {
        return 0;
    }
    match (wp & 0xffff) as i32 {
        IDOK => {
            let mut buf = [0u16; 2048];
            let n = GetDlgItemTextW(hwnd, ADDRESS, buf.as_mut_ptr(), 2048) as usize;
            let input = String::from_utf16_lossy(&buf[..n]);
            if n >= 2047 || hosts(&input).is_err() {
                SetDlgItemTextW(hwnd, 107, w!("请输入有效的 IP 或主机名。"));
                return 1;
            }
            let sync = SendDlgItemMessageW(hwnd, 106, BM_GETCHECK, 0, 0) == 1;
            if (*home).live.is_some() || (*home).pending.is_some() {
                let result = open_remote(input.trim(), sync)
                    .err()
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "已打开连接窗口".into());
                SetDlgItemTextW(hwnd, 107, wide(&result).as_ptr());
            } else {
                (*home).addr = input.trim().to_owned();
                (*home).sync = sync;
                EndDialog(hwnd, IDOK as isize);
            }
        }
        SHARE | MANAGE if (*home).service => {
            let system =
                std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default())
                    .join("System32");
            let result = if (wp & 0xffff) as i32 == SHARE {
                std::process::Command::new(system.join("mmc.exe"))
                    .arg(system.join("services.msc"))
                    .spawn()
            } else {
                let base = std::env::var_os("ProgramFiles")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_default();
                std::process::Command::new(system.join("WindowsPowerShell/v1.0/powershell.exe"))
                    .args(["-NoProfile", "-File"])
                    .arg(base.join("DeskLink/windows-service.ps1"))
                    .args(["-Action", "Authorize"])
                    .spawn()
            };
            if let Err(e) = result {
                SetDlgItemTextW(hwnd, 107, wide(&e.to_string()).as_ptr());
            }
        }
        SHARE if (*home).pending.is_none() => {
            if (*home).live.take().is_some() {
                show_state(hwnd, "开启共享", "未共享 · TCP 49215");
                return 1;
            }
            match crate::direct::password::host::prepare(password) {
                Ok(true) => {
                    let (tx, rx) = std::sync::mpsc::channel();
                    (*home).pending = Some(rx);
                    show_state(hwnd, "启动中…", "正在启动共享服务");
                    thread::spawn(move || {
                        let _ = tx.send(start_sharing().map(Sharing));
                    });
                }
                Err(e) => show_state(hwnd, "重新开启", &e.to_string()),
                _ => (),
            }
        }
        MANAGE => manage(),
        IDCANCEL => {
            if (*home).live.is_some()
                && windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState(27) < 0
            {
                return 1;
            }
            EndDialog(hwnd, 0);
        }
        _ => return 0,
    }
    1
}

unsafe extern "system" fn picker(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if msg == WM_INITDIALOG {
        let (title, items) = &*(lp as *const (&str, &[String]));
        SetDlgItemTextW(hwnd, 104, wide(title).as_ptr());
        for item in *items {
            if SendDlgItemMessageW(hwnd, ADDRESS, CB_ADDSTRING, 0, wide(item).as_ptr() as isize) < 0
            {
                EndDialog(hwnd, -1);
                return 1;
            }
        }
        SendDlgItemMessageW(hwnd, ADDRESS, CB_SETCURSEL, 0, 0);
        return 1;
    }
    if msg == WM_COMMAND {
        let i = match (wp & 0xffff) as i32 {
            IDOK => SendDlgItemMessageW(hwnd, ADDRESS, CB_GETCURSEL, 0, 0),
            IDCANCEL => -1,
            _ => return 0,
        };
        EndDialog(hwnd, i);
        return 1;
    }
    0
}
fn manage() {
    let layout = template(true, false);
    let result = crate::direct::access::manage_ui(password, |title, items| {
        let args = (title, items);
        unsafe {
            DialogBoxIndirectParamW(
                GetModuleHandleW(null()),
                layout.as_ptr().cast(),
                null_mut(),
                Some(picker),
                &args as *const _ as isize,
            )
        }
        .try_into()
        .ok()
    });
    if !result.is_empty() {
        unsafe {
            MessageBoxW(null_mut(), wide(&result).as_ptr(), w!("DeskLink"), MB_OK);
        }
    }
}

unsafe extern "system" fn masked_dialog(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if message == WM_INITDIALOG {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp);
        SetDlgItemTextW(hwnd, 104, wide(&*(lp as *const String)).as_ptr());
        return 1;
    }
    if message != WM_COMMAND {
        return 0;
    }
    let id = (wp & 0xffff) as i32;
    if id == IDOK {
        let mut data = zeroize::Zeroizing::new([0u16; 258]);
        let n = GetDlgItemTextW(hwnd, ADDRESS, data.as_mut_ptr(), 258) as usize;
        if n > 256 {
            MessageBoxW(hwnd, w!("密码过长"), w!("DeskLink"), MB_ICONWARNING);
            return 1;
        }
        let result = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut String;
        if result.is_null() {
            return 0;
        }
        *result = String::from_utf16_lossy(&data[..n]);
    } else if id != IDCANCEL {
        return 0;
    }
    EndDialog(hwnd, id as isize);
    1
}
pub(super) fn password(message: &str) -> Option<String> {
    let layout = template(false, true);
    let mut result = message.to_owned();
    let id = unsafe {
        DialogBoxIndirectParamW(
            GetModuleHandleW(null()),
            layout.as_ptr().cast(),
            null_mut(),
            Some(masked_dialog),
            &mut result as *mut String as isize,
        )
    };
    (id == IDOK as isize).then_some(result)
}
pub(super) fn choose(addr: &mut String, sync: &mut bool) -> Result<bool> {
    let layout = template(false, false);
    let mut home = Home {
        addr: addr.clone(),
        sync: *sync,
        live: None,
        pending: None,
        service: false,
    };
    let result = unsafe {
        DialogBoxIndirectParamW(
            GetModuleHandleW(null()),
            layout.as_ptr().cast(),
            null_mut(),
            Some(dialog),
            &mut home as *mut Home as isize,
        )
    };
    if result == -1 {
        return Err(std::io::Error::last_os_error().into());
    }
    *addr = home.addr;
    *sync = home.sync;
    Ok(result == IDOK as isize)
}
