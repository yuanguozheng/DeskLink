// 使用系统对话框布局单位和字体，支持 DPI、Tab、回车和 Esc，无需额外资源文件。
use super::*;

const ADDRESS: i32 = 101;
const SHARE: i32 = 102;

fn template() -> Vec<u32> {
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | (DS_CENTER | DS_SETFONT) as u32;
    let mut words = vec![
        style as u16,
        (style >> 16) as u16,
        0,
        0,
        6,
        0,
        0,
        278,
        113,
        0,
        0,
    ];
    words.extend(wide("DeskLink"));
    words.push(10);
    words.extend(wide("Microsoft YaHei UI"));
    // 标准 DLGTEMPLATE 的每个控件都必须从 DWORD 边界开始。
    for (id, class, style, rect, title) in [
        (0, 0x82, 0, [14, 11, 248, 13], "连接远程桌面"),
        (
            ADDRESS,
            0x81,
            WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            [14, 27, 250, 18],
            "",
        ),
        (
            0,
            0x82,
            0,
            [14, 51, 250, 22],
            "输入 IP 或主机名，可带端口。默认 49215，自动识别系统。",
        ),
        (
            IDOK,
            0x80,
            WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            [145, 80, 56, 20],
            "连接",
        ),
        (SHARE, 0x80, WS_TABSTOP, [14, 80, 81, 20], "共享本机"),
        (IDCANCEL, 0x80, WS_TABSTOP, [208, 80, 56, 20], "取消"),
    ] {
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

unsafe extern "system" fn dialog(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if message == WM_INITDIALOG {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp);
        SetDlgItemTextW(hwnd, ADDRESS, wide(&*(lp as *const String)).as_ptr());
        return 1;
    }
    if message != WM_COMMAND {
        return 0;
    }
    let id = (wp & 0xffff) as i32;
    match id {
        IDOK => {
            let mut buf = [0u16; 2048];
            let n = GetDlgItemTextW(hwnd, ADDRESS, buf.as_mut_ptr(), buf.len() as i32) as usize;
            let input = String::from_utf16_lossy(&buf[..n]);
            if n >= buf.len() - 1 || hosts(&input).is_err() {
                MessageBoxW(
                    hwnd,
                    w!("请输入有效的主机名或 IP，端口范围 1–65535。"),
                    w!("DeskLink"),
                    MB_ICONWARNING,
                );
                return 1;
            }
            // 仅在同步 DialogBox 调用期间访问调用方的字符串。
            let addr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut String;
            if addr.is_null() {
                return 0;
            }
            *addr = input.trim().to_owned();
        }
        SHARE | IDCANCEL => (),
        _ => return 0,
    }
    EndDialog(hwnd, id as isize);
    1
}

fn share() -> Result<()> {
    let mut server = crate::session::start_sharing()?;
    unsafe {
        MessageBoxW(null_mut(), w!("正在共享本机 · TCP 49215\n前 120 秒内可配对，请核对两端配对码。\n点击确定或关闭窗口停止共享。"), w!("DeskLink · 共享本机"), MB_OK | MB_ICONINFORMATION);
    }
    let _ = server.kill();
    server.wait()?;
    Ok(())
}

pub(super) fn choose(addr: &mut String) -> Result<bool> {
    let layout = template();
    loop {
        let action = unsafe {
            DialogBoxIndirectParamW(
                GetModuleHandleW(null()),
                layout.as_ptr().cast(),
                null_mut(),
                Some(dialog),
                addr as *mut String as isize,
            )
        };
        match action as i32 {
            IDOK => return Ok(true),
            SHARE => {
                if let Err(e) = share() {
                    unsafe {
                        MessageBoxW(
                            null_mut(),
                            wide(&e.to_string()).as_ptr(),
                            w!("DeskLink"),
                            MB_ICONERROR,
                        );
                    }
                }
            }
            -1 => return Err(std::io::Error::last_os_error().into()),
            _ => return Ok(false),
        }
    }
}
