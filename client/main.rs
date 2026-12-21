#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(all(target_os = "linux", feature = "linux-gui"))]
#[path = "../host/server/main.rs"]
mod media;
fn main() {
    // 只为命令行管理操作复用调用者已有的终端。共享握手和 SSH 中继使用原有管道。
    #[cfg(windows)]
    if matches!(
        std::env::args().nth(1).as_deref(),
        Some(
            "--devices"
                | "--allow"
                | "--revoke"
                | "--forget-devices"
                | "--set-password"
                | "--server"
                | "--probe"
        )
    ) {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        unsafe {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
    #[cfg(all(target_os = "linux", feature = "linux-gui"))]
    if std::env::args_os()
        .next()
        .is_some_and(|arg| std::path::Path::new(&arg).ends_with("desklink-media"))
    {
        if let Err(e) = media::main() {
            eprintln!("DeskLink: {e}");
            std::process::exit(1);
        }
        return;
    }
    std::process::exit(desklink::session::entry())
}
