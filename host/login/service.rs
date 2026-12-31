//! Session 0 服务管理物理控制台，采集和输入运行在独立的控制台进程中。
#[path = "desktop.rs"]
mod desktop;
#[path = "runtime.rs"]
mod runtime;
use anyhow::{ensure, Result};
pub use desktop::attach_input;
use std::{
    ffi::c_void,
    path::PathBuf,
    ptr::null,
    sync::atomic::{AtomicBool, AtomicPtr, Ordering},
    time::Duration,
};
use windows_sys::{w, Win32::System::Services::*};
static HANDLE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ACTIVE: AtomicBool = AtomicBool::new(false);
pub fn active() -> bool {
    !HANDLE.load(Ordering::Acquire).is_null()
}
pub fn root() -> Result<PathBuf> {
    Ok(std::env::current_exe()?
        .parent()
        .ok_or_else(|| anyhow::anyhow!("missing installation directory"))?
        .to_owned())
}
fn status(state: u32, err: u32) {
    let mut s = SERVICE_STATUS::default();
    s.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
    s.dwCurrentState = state;
    s.dwWin32ExitCode = err;
    if state == SERVICE_RUNNING {
        s.dwControlsAccepted = SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN;
    }
    if state == SERVICE_START_PENDING {
        s.dwWaitHint = 15000;
        s.dwCheckPoint = 1;
    }
    unsafe {
        SetServiceStatus(HANDLE.load(Ordering::Acquire), &s);
    }
}
unsafe extern "system" fn control(code: u32, _: u32, _: *mut c_void, _: *mut c_void) -> u32 {
    match code {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            status(SERVICE_STOP_PENDING, 0);
            ACTIVE.store(false, Ordering::Release);
        }
        SERVICE_CONTROL_INTERROGATE => (),
        _ => return 120,
    }
    0
}
pub fn ready() {
    if active() {
        status(SERVICE_RUNNING, 0);
    }
}
unsafe extern "system" fn main(_: u32, _: *mut *mut u16) {
    let h = RegisterServiceCtrlHandlerExW(w!("DeskLink"), Some(control), null());
    if h.is_null() {
        return;
    }
    HANDLE.store(h, Ordering::Release);
    status(SERVICE_START_PENDING, 0);
    if let Err(e) = runtime::initialize() {
        audit(&format!("init_failed {e:#}"));
        status(SERVICE_STOPPED, 1067);
        return;
    }
    ACTIVE.store(true, Ordering::Release);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = crate::direct::serve(crate::direct::PORT);
        let _ = tx.send(());
    });
    let mut supervisor = runtime::Supervisor::default();
    let mut err = 0;
    while ACTIVE.load(Ordering::Acquire) {
        supervisor.tick();
        if !matches!(
            rx.recv_timeout(Duration::from_millis(200)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ) {
            err = 1067;
            break;
        }
    }
    drop(supervisor);
    ACTIVE.store(false, Ordering::Release);
    status(SERVICE_STOPPED, err);
}
pub fn run() -> Result<()> {
    let t = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: w!("DeskLink").cast_mut(),
            lpServiceProc: Some(main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    ensure!(
        unsafe { StartServiceCtrlDispatcherW(t.as_ptr()) } != 0,
        "DeskLink 服务必须通过 Windows 服务管理器启动"
    );
    Ok(())
}

pub fn relay(files: bool) -> Result<PathBuf> {
    runtime::relay(files)
}
pub fn worker_relay() -> Result<PathBuf> {
    let id = std::env::args()
        .nth(2)
        .ok_or_else(|| anyhow::anyhow!("missing relay id"))?;
    ensure!(
        id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid relay id"
    );
    if secure() {
        Ok(root()?.join("state").join(format!("console-{id}")))
    } else {
        Ok(crate::portable::user_endpoint()?.with_file_name(format!("service-{id}")))
    }
}
pub fn connect(files: bool) -> Result<std::net::TcpStream> {
    let mut error = anyhow::anyhow!("控制台正在切换");
    for _ in 0..30 {
        match relay(files).and_then(|p| crate::portable::local_stream_at(p, files)) {
            Ok(s) => return Ok(s),
            Err(e) => error = e,
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(error)
}
pub fn is_worker() -> bool {
    matches!(
        std::env::args().nth(1).as_deref(),
        Some("--desktop-session" | "--console-session")
    )
}
pub fn secure() -> bool {
    static VALUE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *VALUE.get_or_init(|| std::env::args().nth(1).as_deref() == Some("--console-session"))
}
pub fn session() -> Result<()> {
    let expected = runtime::current()?;
    let mut own_session = 0;
    ensure!(
        unsafe {
            windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId(
                std::process::id(),
                &mut own_session,
            )
        } != 0
            && own_session == expected.session,
        "工作进程不在物理控制台"
    );
    ensure!(expected.session > 0 && running(), "物理控制台尚未就绪");
    if secure() {
        runtime::require_system()?;
    }
    let check_mode = || {
        let actual = match desktop::is_secure() {
            Ok(v) => v,
            Err(e)
                if !secure()
                    && e.downcast_ref::<std::io::Error>()
                        .is_some_and(|v| v.kind() == std::io::ErrorKind::PermissionDenied) =>
            {
                true
            }
            Err(e) => {
                audit(&format!(
                    "desktop_probe_failed secure={} error={e:#}",
                    secure()
                ));
                std::process::exit(1)
            }
        };
        if actual != secure() {
            audit(&format!(
                "desktop_mode_changed secure={} input_secure={actual} wts_locked={}",
                secure(),
                runtime::current().is_ok_and(|c| c.locked)
            ));
            std::process::exit(if actual {
                crate::console::NEED_SECURE as i32
            } else {
                crate::console::NEED_NORMAL as i32
            });
        }
    };
    check_mode();
    let _desktop = attach_input().inspect_err(|e| {
        audit(&format!(
            "desktop_attach_failed secure={} error={e:#}",
            secure()
        ));
    })?;
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(200));
        if !running() || !runtime::current().is_ok_and(|c| c.session == expected.session) {
            std::process::exit(0);
        }
        check_mode();
    });
    crate::portable::serve(crate::direct::PORT)
}
pub fn audit(message: &str) {
    use std::io::Write;
    let Ok(root) = root() else { return };
    let path = root.join("state/service.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 512 * 1024) {
        let _ = std::fs::rename(&path, path.with_extension("old"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let _ = writeln!(f, "{time} {message}");
    }
}
pub fn running() -> bool {
    unsafe {
        let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return false;
        }
        let svc = OpenServiceW(scm, w!("DeskLink"), SERVICE_QUERY_STATUS);
        CloseServiceHandle(scm);
        if svc.is_null() {
            return false;
        }
        let mut s = SERVICE_STATUS::default();
        let ok = QueryServiceStatus(svc, &mut s) != 0 && s.dwCurrentState == SERVICE_RUNNING;
        CloseServiceHandle(svc);
        ok
    }
}

// 只记 API 结果及桌面归属，不记录按键、坐标或输入内容。
pub fn input_result(sent: u32, error: u32) {
    use std::sync::atomic::AtomicU32;
    use windows_sys::Win32::System::{StationsAndDesktops::*, Threading::GetCurrentThreadId};
    static LAST: AtomicU32 = AtomicU32::new(u32::MAX);
    if !secure() {
        return;
    }
    let result = if sent == 1 {
        0
    } else {
        error.saturating_add(1)
    };
    if LAST.swap(result, Ordering::AcqRel) == result {
        return;
    }
    unsafe {
        unsafe fn name(h: *mut c_void) -> String {
            let mut buf = [0u16; 128];
            let mut len = 0;
            if GetUserObjectInformationW(h, UOI_NAME, buf.as_mut_ptr().cast(), 256, &mut len) == 0 {
                return "unknown".into();
            }
            String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())])
        }
        let desktop = name(GetThreadDesktop(GetCurrentThreadId()));
        let station = name(GetProcessWindowStation());
        audit(&format!(
            "input sent={sent} error={error} desktop={desktop} station={station}"
        ));
    }
}
