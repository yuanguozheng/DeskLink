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
pub fn valid(n: &str) -> bool {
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
        "请选择 1 到 256 个文件或文件夹"
    );
    w.write_all(&(paths.len() as u16).to_be_bytes())?;
    let mut remaining = MAX_ENTRIES;
    for (i, p) in paths.iter().enumerate() {
        send_entry(w, p, rate, notify, (i, paths.len()), 0, &mut remaining)?;
    }
    w.flush()?;
    Ok(())
}
// A folder uses the high name-length bit (legacy readers reject it) and
// the size field counts immediate children. Never accept a relative path.
const DIRECTORY: u16 = 0x8000;
const MAX_ENTRIES: usize = 100_000;
fn check_entry(depth: usize, left: &mut usize) -> Result<()> {
    ensure!(depth <= 64 && *left > 0, "文件夹层级或条目过多");
    *left -= 1;
    Ok(())
}
pub fn transferable(p: &Path) -> Result<bool> {
    let meta = p.symlink_metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "不支持 Windows 重解析点"
        );
    }
    ensure!(meta.is_file() || meta.is_dir(), "不支持符号链接或特殊文件");
    Ok(meta.is_dir())
}
fn send_entry(
    w: &mut impl Write,
    p: &Path,
    rate: u32,
    notify: &mut Progress,
    pos: (usize, usize),
    depth: usize,
    left: &mut usize,
) -> Result<()> {
    check_entry(depth, left)?;
    notify(pos.0 + 1, pos.1, 0, 0)?;
    let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
    ensure!(valid(name), "无效的文件名");
    if transferable(p)? {
        let children = p
            .read_dir()?
            .take(*left + 1)
            .collect::<std::io::Result<Vec<_>>>()?;
        ensure!(children.len() <= *left, "文件夹条目过多");
        w.write_all(&(DIRECTORY | name.len() as u16).to_be_bytes())?;
        w.write_all(&(children.len() as u64).to_be_bytes())?;
        w.write_all(name.as_bytes())?;
        for child in children {
            send_entry(w, &child.path(), rate, notify, pos, depth + 1, left)?;
        }
        return Ok(());
    }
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
    let digest = transfer(&mut src, w, m.len(), pos.0, pos.1, rate, notify)?;
    let end = src.metadata()?;
    ensure!(
        m.len() == end.len() && m.modified()? == end.modified()?,
        "传输过程中源文件变化"
    );
    w.write_all(&digest)?;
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
    receive_into(r, dir, None, notify)
}
// Finder 提供最终目标。只接收本次承诺的一个文件，禁止远端改名或指定目录。
pub fn receive_promise(
    r: &mut impl Read,
    destination: &Path,
    expected: &str,
    notify: &mut Progress,
) -> Result<()> {
    let dir = destination
        .parent()
        .ok_or_else(|| anyhow::anyhow!("缺少接收目录"))?;
    ensure!(
        dir.is_dir() && destination.file_name().is_some(),
        "无效的接收目录"
    );
    receive_into(r, dir, Some((Some(destination), expected)), notify)?;
    Ok(())
}
// Explorer supplies the destination folder. Keep the promised name and
// allocate a non-overwriting suffix atomically if it already exists.
pub fn receive_drop(
    r: &mut impl Read,
    dir: &Path,
    expected: &str,
    notify: &mut Progress,
) -> Result<()> {
    ensure!(dir.is_dir(), "接收目录已关闭或移除");
    receive_into(r, dir, Some((None, expected)), notify)?;
    Ok(())
}
fn receive_into(
    r: &mut impl Read,
    dir: &Path,
    promise: Option<(Option<&Path>, &str)>,
    notify: &mut Progress,
) -> Result<Vec<PathBuf>> {
    let mut two = [0; 2];
    r.read_exact(&mut two)?;
    let count = be16(&two) as usize;
    ensure!(promise.is_none() || count == 1, "拖拽文件数量不匹配");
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
    let mut left = MAX_ENTRIES;
    for i in 0..count {
        names.push(receive_entry(
            r,
            dir,
            promise,
            notify,
            (i, count),
            0,
            &mut left,
        )?);
    }
    Ok(names)
}
struct Tree(PathBuf);
impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn publish_new(src: &Path, dst: &Path) -> std::io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "android"))]
    {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let a = CString::new(src.as_os_str().as_bytes())?;
        let b = CString::new(dst.as_os_str().as_bytes())?;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let rc = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                a.as_ptr(),
                libc::AT_FDCWD,
                b.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        #[cfg(target_os = "macos")]
        let rc = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) };
        if rc == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        if unsafe {
            windows_sys::Win32::Storage::FileSystem::MoveFileW(
                wide(src).as_ptr(),
                wide(dst).as_ptr(),
            )
        } != 0
        {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
}
fn receive_entry(
    r: &mut impl Read,
    dir: &Path,
    promise: Option<(Option<&Path>, &str)>,
    notify: &mut Progress,
    pos: (usize, usize),
    depth: usize,
    left: &mut usize,
) -> Result<PathBuf> {
    check_entry(depth, left)?;
    notify(pos.0 + 1, pos.1, 0, 0)?;
    let mut two = [0; 2];
    r.read_exact(&mut two)?;
    let folder = be16(&two) & DIRECTORY != 0;
    let len = (be16(&two) & !DIRECTORY) as usize;
    ensure!((1..=255).contains(&len), "invalid name length");
    let mut sz = [0; 8];
    r.read_exact(&mut sz)?;
    let mut b = vec![0; len];
    r.read_exact(&mut b)?;
    let name = std::str::from_utf8(&b)?;
    ensure!(valid(name), "非法文件名");
    if let Some((_, expected)) = promise {
        ensure!(
            folder == expected.ends_with('/')
                && name == expected.strip_suffix('/').unwrap_or(expected),
            "拖拽条目类型或名称不匹配"
        );
    }
    // The private top-level directory already hides its entire subtree.
    // Avoid temporary names at every level (especially for deep Windows paths).
    let nested = depth != 0;
    let p = if nested {
        dir.join(name)
    } else {
        dir.join(format!(
            ".desklink-{:032x}.part",
            u128::from_be_bytes(random()?)
        ))
    };
    let _tmp_file;
    let _tmp_tree;
    if folder {
        let children = u64::from_be_bytes(sz);
        ensure!(children <= *left as u64, "无效的文件夹大小");
        #[allow(unused_mut)]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&p)?;
        _tmp_tree = (!nested).then(|| Tree(p.clone()));
        for _ in 0..children {
            receive_entry(r, &p, None, notify, pos, depth + 1, left)?;
        }
    } else {
        let mut opts = File::options();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let dst = opts.open(&p)?;
        _tmp_file = (!nested).then(|| Partial(p.clone()));
        let mut dst = dst;
        let digest = transfer(r, &mut dst, u64::from_be_bytes(sz), pos.0, pos.1, 0, notify)?;
        let mut sum = [0; 32];
        r.read_exact(&mut sum)?;
        ensure!(sum == digest, "SHA-256 校验失败");
        dst.flush()?;
        drop(dst);
    }
    if nested {
        return Ok(p);
    }
    notify(pos.0 + 1, pos.1, 0, 0)?;
    let publish = |dest: &Path| publish_new(&p, dest);
    if let Some((Some(destination), _)) = promise {
        publish(destination)?;
        return Ok(destination.to_owned());
    }
    let n = Path::new(name);
    let (stem, ext) = if folder {
        (name, String::new())
    } else {
        (
            n.file_stem().unwrap().to_str().unwrap(),
            n.extension()
                .map(|s| format!(".{}", s.to_string_lossy()))
                .unwrap_or_default(),
        )
    };
    for k in 0..10000 {
        let dest = if k == 0 {
            dir.join(n)
        } else {
            dir.join(format!("{stem} ({k}){ext}"))
        };
        match publish(&dest) {
            Ok(()) => return Ok(dest),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
    }
    bail!("重名文件过多")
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

#[test]
fn promise_destination_and_integrity() {
    let dir = std::env::temp_dir().join(format!("desklink-promise-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("测试.txt");
    let out = dir.join("测试 2.txt");
    fs::write(&src, b"hello").unwrap();
    let mut data = vec![];
    let mut cb = |_, _, _, _| Ok(());
    send_files(&mut data, &[src], 0, &mut cb).unwrap();
    let recv = |data: &[u8], name: &str| {
        receive_promise(&mut &data[..], &out, name, &mut |_, _, _, _| Ok(()))
    };
    assert!(recv(&data, "wrong").is_err());
    assert!(recv(&data[..data.len() - 1], "测试.txt").is_err());
    assert!(!out.exists());
    recv(&data, "测试.txt").unwrap();
    assert!(recv(&data, "测试.txt").is_err());
    assert_eq!(fs::read(&out).unwrap(), b"hello");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn folder_roundtrip() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("dl-tree-{:032x}", u128::from_be_bytes(random()?)));
    fs::create_dir(&dir)?;
    let _guard = Tree(dir.clone());
    let src = dir.join("项目.v1");
    fs::create_dir_all(src.join("子目录/空目录"))?;
    fs::write(src.join("子目录/文件 #1"), vec![7; 132000])?;
    fs::write(src.join(".hidden"), [])?;
    let mut data = vec![];
    let mut cb = |_, _, _, _| Ok(());
    send_files(&mut data, &[src.clone()], 0, &mut cb)?;
    let promised = dir.join("Finder");
    receive_promise(&mut &data[..], &promised, "项目.v1/", &mut cb)?;
    receive_drop(&mut &data[..], &dir, "项目.v1/", &mut cb)?;
    for p in [&promised, &dir.join("项目.v1 (1)")] {
        assert!(p.join("子目录/空目录").is_dir());
        assert_eq!(fs::read(p.join("子目录/文件 #1"))?, vec![7; 132000]);
        assert_eq!(p.join(".hidden").metadata()?.len(), 0);
    }
    assert!(receive_drop(&mut &data[..], &dir, "项目.v1", &mut cb).is_err());
    assert!(receive_files(&mut &data[..data.len() - 1], &dir, &mut cb).is_err());
    let mut corrupt = data.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    // Trailing bytes may be an empty folder name. Corrupt the file payload instead.
    let off = data.windows(32).position(|v| v == [7; 32]).unwrap();
    corrupt[off] ^= 1;
    assert!(receive_files(&mut &corrupt[..], &dir, &mut cb).is_err());
    let mut escape = data.clone();
    let off = data.windows(7).position(|v| v == b".hidden").unwrap();
    escape[off..off + 7].copy_from_slice(b"../evil");
    assert!(receive_files(&mut &escape[..], &dir, &mut cb).is_err());
    assert!(!dir.join("evil").exists());
    let mut calls = 0;
    assert!(receive_files(&mut &data[..], &dir, &mut |_, _, _, _| {
        calls += 1;
        ensure!(calls < 4, "cancel");
        Ok(())
    })
    .is_err());
    assert_eq!(dir.read_dir()?.count(), 3);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&src, src.join("loop"))?;
        assert!(send_files(&mut vec![], &[src], 0, &mut cb).is_err());
    }
    Ok(())
}
