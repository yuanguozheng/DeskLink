use crate::console::{self, Console};
use anyhow::{bail, ensure, Context, Result};
use std::{
    ffi::c_void,
    mem::size_of,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    ptr::{null, null_mut},
    sync::Mutex,
    time::{Duration, Instant},
};
use windows_sys::{
    w,
    Win32::{
        Foundation::*,
        Security::*,
        System::{Environment::*, JobObjects::*, RemoteDesktop::*, Threading::*},
    },
};

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
fn check(ok: i32, op: &str) -> Result<()> {
    ensure!(ok != 0, "{op}: {}", std::io::Error::last_os_error());
    Ok(())
}
fn own_token(rights: u32) -> Result<Handle> {
    let mut t = null_mut();
    unsafe {
        check(
            OpenProcessToken(GetCurrentProcess(), rights, &mut t),
            "OpenProcessToken",
        )?;
    }
    Ok(Handle(t))
}
pub(super) fn require_system() -> Result<()> {
    let t = own_token(TOKEN_QUERY)?;
    unsafe {
        let mut bytes = [0usize; 64];
        let mut n = 0;
        check(
            GetTokenInformation(
                t.0,
                TokenUser,
                bytes.as_mut_ptr().cast(),
                size_of_val(&bytes) as u32,
                &mut n,
            ),
            "TokenUser",
        )?;
        let user = &*bytes.as_ptr().cast::<TOKEN_USER>();
        ensure!(
            IsWellKnownSid(user.User.Sid, WinLocalSystemSid) != 0,
            "控制台服务必须由 LocalSystem 运行"
        );
    }
    Ok(())
}
pub(super) fn initialize() -> Result<()> {
    require_system()?;
    let t = own_token(TOKEN_QUERY | TOKEN_ADJUST_PRIVILEGES)?;
    // 只启用启动受管理会话所需的服务权限。
    for name in [
        w!("SeTcbPrivilege"),
        w!("SeAssignPrimaryTokenPrivilege"),
        w!("SeIncreaseQuotaPrivilege"),
    ] {
        unsafe {
            let mut luid = LUID::default();
            check(
                LookupPrivilegeValueW(null(), name, &mut luid),
                "LookupPrivilegeValue",
            )?;
            let p = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            SetLastError(0);
            check(
                AdjustTokenPrivileges(t.0, 0, &p, 0, null_mut(), null_mut()),
                "AdjustTokenPrivileges",
            )?;
            ensure!(GetLastError() == 0, "服务权限未分配");
        }
    }
    Ok(())
}
pub(super) fn current() -> Result<Console> {
    unsafe {
        let session = WTSGetActiveConsoleSessionId();
        ensure!(session > 0 && session != u32::MAX, "物理控制台正在切换");
        let mut p = null_mut();
        let mut len = 0;
        check(
            WTSQuerySessionInformationW(null_mut(), session, WTSSessionInfoEx, &mut p, &mut len),
            "WTSSessionInfoEx",
        )?;
        let result = if !p.is_null() && len as usize >= size_of::<WTSINFOEXW>() {
            let v = &*p.cast::<WTSINFOEXW>();
            let info = v.Data.WTSInfoExLevel1;
            ensure_info(
                v.Level,
                info.SessionId,
                session,
                info.SessionState,
                info.SessionFlags,
            )
        } else {
            None
        };
        WTSFreeMemory(p.cast());
        result.context("物理控制台尚未激活")
    }
}
fn ensure_info(
    level: u32,
    reported: u32,
    session: u32,
    state: WTS_CONNECTSTATE_CLASS,
    flags: i32,
) -> Option<Console> {
    if level != 1 || reported != session {
        return None;
    }
    console::select(session, state, flags == WTS_SESSIONSTATE_UNLOCK as i32)
}
struct Environment(*mut c_void);
impl Drop for Environment {
    fn drop(&mut self) {
        unsafe {
            DestroyEnvironmentBlock(self.0);
        }
    }
}
impl Environment {
    fn new(token: HANDLE) -> Result<Self> {
        let mut p = null_mut();
        unsafe {
            check(
                CreateEnvironmentBlock(&mut p, token, 0),
                "CreateEnvironmentBlock",
            )?;
        }
        Ok(Self(p))
    }
    fn profile(&self) -> Result<PathBuf> {
        let mut pos = 0usize;
        unsafe {
            let buf = self.0.cast::<u16>();
            // Windows 环境块以双零结尾，限制扫描长度以免损坏时越界。
            while pos < 32767 && *buf.add(pos) != 0 {
                let begin = pos;
                while pos < 32767 && *buf.add(pos) != 0 {
                    pos += 1;
                }
                ensure!(pos < 32767, "invalid environment");
                let s = std::slice::from_raw_parts(buf.add(begin), pos - begin);
                if s.len() > 12
                    && String::from_utf16_lossy(&s[..12]).eq_ignore_ascii_case("USERPROFILE=")
                {
                    return Ok(PathBuf::from(std::ffi::OsString::from_wide(&s[12..])));
                }
                pos += 1;
            }
        }
        bail!("用户配置文件尚未加载")
    }
}
struct Worker {
    process: Handle,
    // 最后关闭 Job，确保编码器及其子进程随工作进程一并回收。
    job: Handle,
    console: Console,
    endpoint: PathBuf,
    started: Instant,
}
impl Worker {
    fn start(console: Console) -> Result<Self> {
        let token = if console.locked {
            // 从已获管理员授权的本服务复制自己的 token，不访问 Winlogon 进程。
            let source = own_token(TOKEN_DUPLICATE | TOKEN_QUERY)?;
            let mut t = null_mut();
            unsafe {
                check(
                    DuplicateTokenEx(
                        source.0,
                        TOKEN_ALL_ACCESS,
                        null(),
                        SecurityImpersonation,
                        TokenPrimary,
                        &mut t,
                    ),
                    "DuplicateTokenEx",
                )?;
            }
            let token = Handle(t);
            unsafe {
                check(
                    SetTokenInformation(
                        token.0,
                        TokenSessionId,
                        (&console.session as *const u32).cast(),
                        4,
                    ),
                    "TokenSessionId",
                )?;
            }
            token
        } else {
            let mut t = null_mut();
            unsafe {
                check(
                    WTSQueryUserToken(console.session, &mut t),
                    "WTSQueryUserToken",
                )?;
            }
            Handle(t)
        };
        let env = Environment::new(token.0)?;
        let id = format!("{:032x}", u128::from_be_bytes(crate::wire::random()?));
        let endpoint = if console.locked {
            super::root()?.join("state").join(format!("console-{id}"))
        } else {
            env.profile()?
                .join(".desklink")
                .join(format!("service-{id}"))
        };
        let exe = std::env::current_exe()?;
        let app: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
        let dir: Vec<u16> = super::root()?
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        let arg = if console.locked {
            "--console-session"
        } else {
            "--desktop-session"
        };
        let mut line: Vec<u16> = format!("\"{}\" {arg} {id}", exe.display())
            .encode_utf16()
            .chain([0])
            .collect();
        let desktop = if console.locked {
            w!("winsta0\\Winlogon")
        } else {
            w!("winsta0\\Default")
        };
        unsafe {
            let job = Handle(CreateJobObjectW(null(), null()));
            ensure!(
                !job.0.is_null(),
                "CreateJobObject {}",
                std::io::Error::last_os_error()
            );
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            check(
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    size_of_val(&limits) as u32,
                ),
                "Job limits",
            )?;
            let mut startup = STARTUPINFOW {
                cb: size_of::<STARTUPINFOW>() as u32,
                lpDesktop: desktop.cast_mut(),
                ..Default::default()
            };
            let mut pi = PROCESS_INFORMATION::default();
            check(
                CreateProcessAsUserW(
                    token.0,
                    app.as_ptr(),
                    line.as_mut_ptr(),
                    null(),
                    null(),
                    0,
                    CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
                    env.0,
                    dir.as_ptr(),
                    &mut startup,
                    &mut pi,
                ),
                "CreateProcessAsUser",
            )?;
            let process = Handle(pi.hProcess);
            let thread = Handle(pi.hThread);
            if AssignProcessToJobObject(job.0, process.0) == 0 {
                let e = std::io::Error::last_os_error();
                TerminateProcess(process.0, 1);
                bail!("AssignProcessToJobObject {e}")
            }
            if ResumeThread(thread.0) == u32::MAX {
                bail!("ResumeThread {}", std::io::Error::last_os_error())
            }
            super::audit(&format!(
                "worker_start session={} locked={} pid={}",
                console.session, console.locked, pi.dwProcessId
            ));
            Ok(Self {
                process,
                job,
                console,
                endpoint,
                started: Instant::now(),
            })
        }
    }
    fn exit_code(&self) -> Option<u32> {
        if !self.exited() {
            return None;
        }
        let mut code = 0;
        (unsafe { GetExitCodeProcess(self.process.0, &mut code) } != 0).then_some(code)
    }
    fn exited(&self) -> bool {
        unsafe { WaitForSingleObject(self.process.0, 0) != WAIT_TIMEOUT }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        unsafe {
            TerminateJobObject(self.job.0, 0);
            WaitForSingleObject(self.process.0, 1500);
        }
        let _ = std::fs::remove_file(&self.endpoint);
        super::audit(&format!(
            "worker_stop session={} locked={}",
            self.console.session, self.console.locked
        ));
    }
}
// 服务只发布自己启动的工作进程，切换时先撤销路由再回收旧进程。
static RELAY: Mutex<Option<(PathBuf, Console)>> = Mutex::new(None);
pub(super) fn relay(files: bool) -> Result<PathBuf> {
    let r = RELAY.lock().unwrap();
    let (path, expected) = r.as_ref().context("控制台正在切换")?;
    let now = current()?;
    ensure!(now.session == expected.session, "控制台正在切换");
    // 桌面模式由工作进程观察实际输入桌面后发布，WTS 的锁定标记可能滞后。
    ensure!(!files || !expected.locked, "锁屏期间暂停文件传输");
    Ok(path.clone())
}
pub(super) struct Supervisor {
    worker: Option<Worker>,
    next: Instant,
    failures: u32,
    waiting: Option<String>,
    mode: console::DesktopState,
}
impl Default for Supervisor {
    fn default() -> Self {
        Self {
            worker: None,
            next: Instant::now(),
            failures: 0,
            waiting: None,
            mode: Default::default(),
        }
    }
}
impl Supervisor {
    pub fn tick(&mut self) {
        let mut console = match current() {
            Ok(c) => {
                self.waiting = None;
                Some(c)
            }
            Err(e) => {
                let reason = format!("{e:#}");
                if self.waiting.as_ref() != Some(&reason) {
                    super::audit(&format!("console_wait {reason}"));
                    self.waiting = Some(reason);
                }
                None
            }
        };
        if let (Some(c), Some(w)) = (console, self.worker.as_ref()) {
            if c.session == w.console.session {
                if let Some(code) = w.exit_code() {
                    super::audit(&format!(
                        "worker_exit session={} locked={} code={code}",
                        w.console.session, w.console.locked
                    ));
                    self.mode.feedback(c, w.console.locked, code);
                }
            }
        }
        console = console.map(|c| self.mode.select(c));
        let changed = self
            .worker
            .as_ref()
            .is_some_and(|w| Some(w.console) != console);
        let exited = self.worker.as_ref().is_some_and(Worker::exited);
        if changed || exited {
            *RELAY.lock().unwrap() = None;
            if !changed
                && self
                    .worker
                    .as_ref()
                    .is_some_and(|w| w.started.elapsed() < Duration::from_secs(5))
            {
                self.failures = (self.failures + 1).min(5);
                self.next = Instant::now() + Duration::from_millis(250 * (1 << self.failures));
            } else {
                self.failures = 0;
                self.next = Instant::now();
            }
            self.worker = None;
        }
        if self.worker.is_none() && Instant::now() >= self.next {
            let Some(c) = console else { return };
            match Worker::start(c) {
                Ok(w) => {
                    *RELAY.lock().unwrap() = Some((w.endpoint.clone(), c));
                    self.worker = Some(w);
                }
                Err(e) => {
                    super::audit(&format!(
                        "worker_failed session={} locked={} error={e:#}",
                        c.session, c.locked
                    ));
                    self.failures = (self.failures + 1).min(5);
                    self.next = Instant::now() + Duration::from_millis(250 * (1 << self.failures));
                }
            }
        }
    }
}
impl Drop for Supervisor {
    fn drop(&mut self) {
        *RELAY.lock().unwrap() = None;
        self.worker = None;
    }
}
