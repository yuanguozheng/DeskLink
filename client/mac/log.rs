//! AppKit must keep polling events when a terminal or log consumer stops reading.
//! A private descriptor also avoids holding Rust's global Stderr lock in write().
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::{fd::FromRawFd, unix::fs::OpenOptionsExt},
    sync::{
        mpsc::{sync_channel, SyncSender},
        OnceLock,
    },
    thread,
    time::{SystemTime, UNIX_EPOCH},
};
// Finder 启动时没有终端。保留菜单、主线程和视频统计，不记录主机或剪贴板内容。
fn record_ui(line: &str) {
    static DIAGNOSTICS: OnceLock<SyncSender<String>> = OnceLock::new();
    let tx = DIAGNOSTICS.get_or_init(|| {
        let (tx, rx) = sync_channel::<String>(64);
        thread::spawn(move || {
            let Some(home) = std::env::var_os("HOME") else {
                return;
            };
            let dir = std::path::PathBuf::from(home).join("Library/Logs/DeskLink");
            if fs::create_dir_all(&dir).is_err() {
                return;
            }
            let Ok(mut file) = OpenOptions::new()
                .mode(0o600)
                .create(true)
                .append(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(dir.join("menu.log"))
            else {
                return;
            };
            if !file.metadata().is_ok_and(|m| m.is_file()) {
                return;
            }
            for entry in rx {
                if file.metadata().is_ok_and(|m| m.len() >= 256 * 1024) && file.set_len(0).is_err()
                {
                    break;
                }
                if writeln!(file, "{entry}").is_err() {
                    break;
                }
            }
        });
        tx
    });
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let _ = tx.try_send(format!("{ms} pid={} {line}", std::process::id()));
}

pub fn post(line: String) {
    if [
        "mac_menu ",
        "mac_ui ",
        "video_mode ",
        "video_decode ",
        "video_resume ",
        "render ",
    ]
    .iter()
    .any(|prefix| line.starts_with(prefix))
    {
        record_ui(&line);
    }
    static LINES: OnceLock<SyncSender<String>> = OnceLock::new();
    let tx = LINES.get_or_init(|| {
        let (tx, rx) = sync_channel::<String>(128);
        let fd = unsafe { libc::fcntl(libc::STDERR_FILENO, libc::F_DUPFD_CLOEXEC, 3) };
        if fd >= 0 {
            let mut output = unsafe { File::from_raw_fd(fd) };
            thread::spawn(move || {
                for mut line in rx {
                    line.push('\n');
                    if output.write_all(line.as_bytes()).is_err() {
                        break;
                    }
                }
            });
        }
        tx
    });
    let _ = tx.try_send(line);
}
