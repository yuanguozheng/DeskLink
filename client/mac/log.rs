//! AppKit must keep polling events when a terminal or log consumer stops reading.
//! A private descriptor also avoids holding Rust's global Stderr lock in write().
use std::{
    fs::File,
    io::Write,
    os::fd::FromRawFd,
    sync::{
        mpsc::{sync_channel, SyncSender},
        OnceLock,
    },
    thread,
};
pub fn post(line: String) {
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
