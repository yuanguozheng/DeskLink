//! Streaming send, verification before publication, and non-overwriting names.
use crate::wire::{be16, random};
use anyhow::{bail, ensure, Result};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
pub type Progress<'a> = dyn FnMut(usize, usize, u64, u64) -> Result<()> + 'a;
fn valid(n: &str) -> bool {
    #[cfg(windows)]
    if !windows_name(n) {
        return false;
    }
    !n.is_empty()
        && n.len() <= 255
        && n != "."
        && n != ".."
        && !n.chars().any(|c| c.is_control() || "/\\:".contains(c))
}
#[cfg(any(windows, test))]
fn windows_name(n: &str) -> bool {
    let stem = n
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    !n.ends_with([' ', '.'])
        && !n.contains(['<', '>', '"', '|', '?', '*'])
        && !matches!(
            stem.as_str(),
            "AUX" | "PRN" | "NUL" | "CON" | "CONIN$" | "CONOUT$"
        )
        && !["COM", "LPT"].iter().any(|s| {
            stem.strip_prefix(s)
                .is_some_and(|tail| tail.chars().count() == 1 && "0123456789¹²³".contains(tail))
        })
}
#[test]
fn windows_paths() {
    for n in [
        "con.txt", "AUX", "lpt2.pdf", "COM¹", "foo.", "bar ", "q?", "foo|cmd",
    ] {
        assert!(!windows_name(n));
    }
    assert!(windows_name("测试 123.zip"));
}
fn transfer(
    r: &mut impl Read,
    w: &mut impl Write,
    n: u64,
    i: usize,
    count: usize,
    mbps: u32,
    notify: &mut Progress,
) -> Result<[u8; 32]> {
    let mut hash = Sha256::new();
    let mut buf = vec![0; 65536];
    let mut done = 0;
    let begin = Instant::now();
    while done < n {
        let part = &mut buf[..(n - done).min(65536) as usize];
        r.read_exact(part)?;
        hash.update(&*part);
        w.write_all(part)?;
        done += part.len() as u64;
        if mbps > 0 {
            std::thread::sleep(
                Duration::from_secs_f64(done as f64 * 8. / (mbps as f64 * 1e6))
                    .saturating_sub(begin.elapsed()),
            )
        }
        notify(i + 1, count, done, n)?;
    }
    Ok(hash.finalize().into())
}
pub fn send_files(
    w: &mut impl Write,
    paths: &[PathBuf],
    rate: u32,
    notify: &mut Progress,
) -> Result<()> {
    ensure!(
        (1..=256).contains(&paths.len()),
        "请选择 1 到 256 个普通文件"
    );
    w.write_all(&(paths.len() as u16).to_be_bytes())?;
    for (i, p) in paths.iter().enumerate() {
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        ensure!(
            valid(name) && p.symlink_metadata()?.is_file(),
            "无效的文件名或文件类型"
        );
        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.custom_flags(0x00200000);
        }
        let mut src = opts.open(p)?;
        let m = src.metadata()?;
        let old = p.symlink_metadata()?;
        ensure!(m.is_file() && old.is_file(), "not a regular file");
        #[cfg(unix)]
        ensure!(m.ino() == old.ino() && m.dev() == old.dev(), "文件发生变化");
        w.write_all(&(name.len() as u16).to_be_bytes())?;
        w.write_all(&m.len().to_be_bytes())?;
        w.write_all(name.as_bytes())?;
        let digest = transfer(&mut src, w, m.len(), i, paths.len(), rate, notify)?;
        let end = src.metadata()?;
        ensure!(
            m.len() == end.len() && m.modified()? == end.modified()?,
            "传输过程中源文件变化"
        );
        w.write_all(&digest)?;
    }
    w.flush()?;
    Ok(())
}
struct Partial(PathBuf);
impl Drop for Partial {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
pub fn downloads() -> Result<PathBuf> {
    Ok(PathBuf::from(
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .ok_or_else(|| anyhow::anyhow!("home directory"))?,
    )
    .join("Downloads/DeskLink"))
}
pub fn receive_files(r: &mut impl Read, dir: &Path, notify: &mut Progress) -> Result<Vec<PathBuf>> {
    let mut two = [0; 2];
    r.read_exact(&mut two)?;
    let count = be16(&two) as usize;
    ensure!(count <= 256, "too many files");
    let mut names = vec![];
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        for path in dir.ancestors().take(2) {
            if let Ok(m) = path.symlink_metadata() {
                ensure!(m.file_attributes() & 0x400 == 0, "接收目录不能是重解析点");
            }
        }
    }
    fs::create_dir_all(dir)?;
    ensure!(dir.symlink_metadata()?.is_dir(), "无效的接收目录");
    for i in 0..count {
        r.read_exact(&mut two)?;
        let len = be16(&two) as usize;
        ensure!((1..=255).contains(&len), "invalid name length");
        let mut sz = [0; 8];
        r.read_exact(&mut sz)?;
        let mut b = vec![0; len];
        r.read_exact(&mut b)?;
        let name = std::str::from_utf8(&b)?;
        ensure!(valid(name), "非法文件名");
        let p = dir.join(format!(
            ".desklink-{:032x}.part",
            u128::from_be_bytes(random()?)
        ));
        let mut opts = File::options();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let mut dst = opts.open(&p)?;
        let tmp = Partial(p);
        let digest = transfer(r, &mut dst, u64::from_be_bytes(sz), i, count, 0, notify)?;
        let mut sum = [0; 32];
        r.read_exact(&mut sum)?;
        ensure!(sum == digest, "SHA-256 校验失败");
        dst.flush()?;
        drop(dst);
        let n = Path::new(name);
        let stem = n.file_stem().unwrap().to_string_lossy();
        let ext = n
            .extension()
            .map(|s| format!(".{}", s.to_string_lossy()))
            .unwrap_or_default();
        for k in 0..=10000 {
            if k == 10000 {
                bail!("重名文件过多")
            }
            let dest = if k == 0 {
                dir.join(n)
            } else {
                dir.join(format!("{stem} ({k}){ext}"))
            };
            match fs::hard_link(&tmp.0, &dest) {
                Ok(()) => {
                    names.push(dest);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(names)
}
#[test]
fn verified() {
    let d = std::env::temp_dir().join(format!("dltest-{}", std::process::id()));
    fs::create_dir(&d).unwrap();
    let p = d.join("桌面.txt");
    fs::write(&p, b"abc").unwrap();
    let mut b = vec![];
    let mut cb = |_, _, _, _| Ok(());
    send_files(&mut b, &[p], 0, &mut cb).unwrap();
    let x = receive_files(&mut &b[..], &d, &mut cb).unwrap();
    assert_eq!(fs::read(&x[0]).unwrap(), b"abc");
    assert!(x[0].ends_with("桌面 (1).txt"));
    *b.last_mut().unwrap() ^= 1;
    assert!(receive_files(&mut &b[..], &d, &mut cb).is_err());
    assert_eq!(d.read_dir().unwrap().count(), 2);
    assert!(!valid("../escape"));
    fs::remove_dir_all(d).unwrap()
}
