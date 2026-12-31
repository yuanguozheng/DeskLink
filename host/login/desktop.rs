use anyhow::{ensure, Result};
use windows_sys::Win32::System::StationsAndDesktops::*;

// 仅绑定调用线程，Windows 自己决定当前显示哪个桌面。
pub struct Desktop(HDESK, HDESK);
impl Drop for Desktop {
    fn drop(&mut self) {
        if self.0.is_null() {
            return;
        }
        unsafe {
            SetThreadDesktop(self.1);
            CloseDesktop(self.0);
        }
    }
}
pub fn attach_input() -> Result<Desktop> {
    if crate::service::secure() {
        ensure!(is_secure()?, "安全桌面正在切换");
    }
    unsafe {
        let d = OpenInputDesktop(
            0,
            0,
            // SendInput 同样检查 JOURNALPLAYBACK。仅请求读写权限会返回访问被拒绝。
            DESKTOP_READOBJECTS
                | DESKTOP_WRITEOBJECTS
                | DESKTOP_SWITCHDESKTOP
                | DESKTOP_JOURNALPLAYBACK
                | DESKTOP_CREATEWINDOW,
        );
        ensure!(
            !d.is_null(),
            "OpenInputDesktop {}",
            std::io::Error::last_os_error()
        );
        let old = GetThreadDesktop(windows_sys::Win32::System::Threading::GetCurrentThreadId());
        // 启动时已由 Windows 绑定正确桌面，保留继承句柄的完整权限，避免破坏剪贴板和 OLE 窗口创建。
        if object_name(d).ok() == object_name(old).ok() && object_name(d).is_ok() {
            CloseDesktop(d);
            return Ok(Desktop(std::ptr::null_mut(), old));
        }
        if SetThreadDesktop(d) == 0 {
            let e = std::io::Error::last_os_error();
            CloseDesktop(d);
            anyhow::bail!("SetThreadDesktop {e}")
        }
        Ok(Desktop(d, old))
    }
}

// UAC 不改变 WTS 的登录状态，需观察实际接收输入的桌面。
pub fn is_secure() -> Result<bool> {
    unsafe {
        let d = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if d.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut b = [0u16; 128];
        let mut n = 0;
        let ok = GetUserObjectInformationW(d, UOI_NAME, b.as_mut_ptr().cast(), 256, &mut n);
        let e = std::io::Error::last_os_error();
        CloseDesktop(d);
        if ok == 0 {
            return Err(e.into());
        }
        Ok(
            !String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())])
                .eq_ignore_ascii_case("Default"),
        )
    }
}

unsafe fn object_name(d: HDESK) -> std::io::Result<String> {
    let mut b = [0u16; 128];
    let mut n = 0;
    if GetUserObjectInformationW(d, UOI_NAME, b.as_mut_ptr().cast(), 256, &mut n) == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(String::from_utf16_lossy(
        &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())],
    ))
}
