//! Rust owns transport and session state. Qt is confined to the calling thread.
//! The only exception is dl_decode, which posts a coalesced wakeup to Qt.
use crate::{
    session::{hosts, setting, Action, Client, Options, Update},
    video::{Frame, Parser, Rows},
    wire::{be32, valid_clip, Cmd, CLIP},
};
use anyhow::{bail, ensure, Result};
use std::{
    ffi::{c_char, c_void, CStr, CString, OsStr},
    io::Write,
    os::unix::ffi::OsStrExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

extern "C" {
    fn dl_choose_device(title: *const c_char, items: *const c_char) -> i32;
    fn dl_init(hosts: *const c_char, ask: bool, options: *mut i32) -> *const c_char;
    fn dl_error(msg: *const c_char);
    fn dl_open(mode: *const c_char, sync: bool);
    fn dl_close();
    fn dl_next(args: *mut i32, buf: *mut *const u8, len: *mut usize) -> *const c_char;
    fn dl_password(message: *const c_char, output: *mut u8) -> bool;
    fn dl_busy(peer: *const c_char) -> bool;
    fn dl_offer(enable: bool) -> bool;
    fn dl_label(text: *const c_char);
    fn dl_title(text: *const c_char);
    fn dl_paste(data: *const u8, len: usize);
    fn dl_decoder() -> *mut c_void;
    fn dl_free(decoder: *mut c_void);
    fn dl_decode(
        decoder: *mut c_void,
        data: *const u8,
        len: i32,
        w: i32,
        h: i32,
        hevc: bool,
        key: bool,
        reset: bool,
        rows: *const i32,
    ) -> bool;
}

struct Ui;
impl Drop for Ui {
    fn drop(&mut self) {
        unsafe { dl_close() }
    }
}
fn string(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap()
}
fn title(s: &str) {
    unsafe { dl_title(string(s).as_ptr()) }
}

fn decode(rx: Receiver<Frame>, tx: Sender<Action>, stop: &AtomicBool) {
    let d = unsafe { dl_decoder() };
    let mut prev = None;
    let mut parser = Parser::default();
    let mut requested = None;
    let mut failures = 0;
    while !stop.load(Ordering::Acquire) {
        let mut frame = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(f) => f,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        let m = frame.m;
        let spec = (m.w, m.h, m.hevc);
        let reset = prev != Some((m.id, spec));
        if reset && !m.key {
            prev = None;
            if requested.is_none_or(|t: Instant| t.elapsed() >= Duration::from_millis(750)) {
                requested = Some(Instant::now());
                let _ = tx.send(Action::Cmd(Cmd::Refresh));
            }
            continue;
        }
        if reset {
            parser = Parser::default();
        }
        let mut submit = || -> Result<()> {
            ensure!(
                m.w % 2 == 0 && m.h % 2 == 0 && u32::from(m.w) * u32::from(m.h) <= 33554432,
                "invalid dimensions"
            );
            let Rows(l, t, r, b, s, band) = parser.rows(&frame)?.unwrap_or_default();
            let rows = [
                l as i32,
                t as i32,
                r as i32,
                b as i32,
                s as i32,
                band as i32,
            ];
            let len = frame.data.len();
            frame.data.resize(len + 64, 0);
            ensure!(
                unsafe {
                    dl_decode(
                        d,
                        frame.data.as_ptr(),
                        len as i32,
                        m.w.into(),
                        m.h.into(),
                        m.hevc,
                        m.key,
                        reset,
                        rows.as_ptr(),
                    )
                },
                "decode failed"
            );
            Ok(())
        };
        if let Err(err) = submit() {
            eprintln!("linux_decode_error id={} error={err}", m.id);
            failures += 1;
            prev = None;
            requested = Some(Instant::now());
            let cmd = if m.hevc && failures >= 3 {
                Cmd::Codec("fast".into())
            } else {
                Cmd::Refresh
            };
            let _ = tx.send(Action::Cmd(cmd));
        } else {
            failures = 0;
            requested = None;
            prev = Some((m.id.wrapping_add(1), spec));
        }
    }
    unsafe { dl_free(d) }
}

// 20 ms stereo PCM packets. Never let audio back-pressure delay input or video.
fn audio() -> SyncSender<Vec<u8>> {
    let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(3);
    thread::spawn(move || {
        let Ok(mut p) = Command::new("pacat")
            .args([
                "--playback",
                "--raw",
                "--rate=48000",
                "--channels=2",
                "--format=s16le",
                "--latency-msec=40",
            ])
            .stdin(Stdio::piped())
            .spawn()
        else {
            eprintln!("linux_audio pacat unavailable");
            return;
        };
        if let Some(mut input) = p.stdin.take() {
            while let Ok(packet) = rx.recv() {
                if input.write_all(&packet).is_err() {
                    break;
                }
            }
        }
        let _ = p.wait();
    });
    tx
}
fn local_folder(x: i32, y: i32) -> Result<PathBuf> {
    use crate::drop_target::{locate, resolve_directory, Target};
    use x11rb::{connection::Connection, protocol::xproto::ConnectionExt};
    let (c, screen) = x11rb::connect(None)?;
    let g = c.get_geometry(c.setup().roots[screen].root)?.reply()?;
    let norm = |n: i32, size: u16| -> Result<u16> {
        ensure!(size > 1 && n >= 0 && n < size as i32, "无效的桌面坐标");
        Ok(((n as f64 * 65535.) / (size - 1) as f64).round() as u16)
    };
    let pt = [norm(x, g.width)?, norm(y, g.height)?];
    match locate(pt)? {
        Some(Target::Desktop(p)) => Ok(p),
        Some(t @ Target::Folder { dolphin: true, .. }) => {
            let helper = std::env::current_exe()?
                .parent()
                .unwrap()
                .join("runtime/desklink-share");
            resolve_directory(&t, pt, &helper)
        }
        _ => bail!("请拖到 Dolphin 本地文件夹空白处或 KDE 桌面"),
    }
}
fn events(tx: &Sender<Action>, updates: &Receiver<Update>, mut sync: bool) -> Result<()> {
    let cmd = |v| {
        let _ = tx.send(Action::Cmd(v));
    };
    let mut seq = 0u32;
    let mut recovering = false;
    let mut offer = None;
    let (feedback, messages) = mpsc::channel::<String>();
    let mut sound = false;
    let mut sink = None;
    let mut mode = String::new();
    let mut status = Instant::now();
    loop {
        while let Ok(text) = messages.try_recv() {
            title(&text);
            status = Instant::now() + Duration::from_secs(4);
        }
        let mut args = [0; 4];
        let mut ptr = std::ptr::null();
        let mut len = 0;
        let name = unsafe { dl_next(args.as_mut_ptr(), &mut ptr, &mut len) };
        if !name.is_null() {
            let name = unsafe { CStr::from_ptr(name) }.to_bytes();
            // Borrowed only until the next dl_next. Nothing queued borrows Qt memory.
            let data = if len == 0 {
                &[][..]
            } else {
                unsafe { std::slice::from_raw_parts(ptr, len) }
            };
            let [a, b, c, d] = args;
            let on = a != 0;
            let send = |v| {
                let _ = tx.send(v);
            };
            match name {
                b"quit" => return Ok(()),
                b"gl_error" => bail!("OpenGL 初始化或绘制失败，请检查显卡驱动"),
                b"stats" if !recovering && Instant::now() >= status => {
                    title(&format!("{mode} · {}", String::from_utf8_lossy(data)))
                }
                b"release" => cmd(Cmd::Release),
                b"sync" => {
                    sync = on;
                    seq = 0;
                    cmd(Cmd::Sync(on));
                }
                b"audio" => {
                    sound = on;
                    sink = None;
                    cmd(Cmd::Audio(on));
                }
                b"rotate" => cmd(Cmd::Rotate(String::from_utf8_lossy(data).into_owned())),
                b"codec" => cmd(Cmd::Codec(if on { "hevc" } else { "fast" }.into())),
                b"auto" => cmd(Cmd::Auto(on)),
                b"rate" => cmd(Cmd::Rate(a as u8)),
                _ if recovering => (),
                b"refresh" => cmd(Cmd::Refresh),
                b"mouse" => {
                    if c == 1 {
                        offer = None;
                    }
                    cmd(Cmd::Mouse(a as u16, b as u16, c as u8, d != 0));
                }
                b"drop" => send(Action::DropFiles(
                    data.split(|b| *b == 0)
                        .map(|s| PathBuf::from(OsStr::from_bytes(s)))
                        .collect(),
                    [a as u16, b as u16],
                )),
                b"unsupported_drop" => {
                    offer = None;
                    title("拖出需要 KDE X11 桌面");
                    status = Instant::now() + Duration::from_secs(4);
                }
                b"fetch" => {
                    if let Some((id, names)) = offer.take() {
                        let (tx, feedback) = (tx.clone(), feedback.clone());
                        thread::spawn(move || match local_folder(a, b) {
                            Ok(dir) => {
                                let _ = crate::session::fetch(&tx, dir, id, names);
                            }
                            Err(e) => {
                                let _ = feedback.send(e.to_string());
                            }
                        });
                    }
                }
                b"key" => cmd(Cmd::Key(a as u8, b != 0)),
                b"clip" if sync && valid_clip(data) => {
                    seq = seq.wrapping_add(1);
                    send(Action::Data(CLIP, [&seq.to_be_bytes()[..], data].concat()));
                }
                b"upload" => send(Action::Files(Some(
                    data.split(|b| *b == 0)
                        .map(|s| PathBuf::from(OsStr::from_bytes(s)))
                        .collect(),
                ))),
                b"download" => send(Action::Files(None)),
                b"cancel" => send(Action::Cancel),
                _ => (),
            }
        }
        while let Ok(update) = updates.try_recv() {
            match update {
                Update::Drag(id, names) => {
                    if !recovering && unsafe { dl_offer(true) } {
                        offer = Some((id, names));
                    }
                }
                Update::Password(text, reply) => {
                    let _ = reply.send(password(&text));
                }
                Update::Busy(_, peer, reply) => {
                    let _ = reply.send(unsafe { dl_busy(string(&peer).as_ptr()) });
                }
                Update::Mode(c, n, udp) => {
                    mode = format!(
                        "{} · {} · {n} Mbps",
                        if c == "hevc" { "H.265" } else { "H.264" },
                        if udp { "UDP" } else { "TCP" }
                    );
                    title(&mode);
                    eprintln!("mode {mode}");
                }
                Update::Closed(s) => {
                    ensure!(s.is_empty(), "{s}");
                    return Ok(());
                }
                Update::Info(s) | Update::FilesDone(s) => {
                    eprintln!("{s}");
                    title(&s);
                    status = Instant::now() + Duration::from_secs(3);
                }
                Update::Recovering(wait) => {
                    recovering = wait;
                    offer = None;
                    unsafe {
                        dl_offer(false);
                    }
                    seq = 0;
                    sink = None;
                    title(if wait {
                        "正在重连，输入已暂停"
                    } else {
                        &mode
                    });
                }
                Update::Sound(p) if sound && !recovering && p.len() == 3840 => {
                    let _ = sink.get_or_insert_with(audio).try_send(p);
                }
                Update::Clipboard(auto, b) if !recovering => {
                    let data = if auto {
                        if !sync || b.len() < 5 || be32(&b) != seq {
                            continue;
                        }
                        &b[4..]
                    } else {
                        &b[..]
                    };
                    if valid_clip(data) {
                        unsafe { dl_paste(data.as_ptr(), data.len()) }
                    }
                }
                _ => (),
            }
        }
    }
}

pub fn run(mut o: Options) -> Result<()> {
    ensure!(
        std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some(),
        "请在图形桌面启动 DeskLink"
    );
    let initial = if o.direct {
        o.addr.clone()
    } else {
        hosts(&o.addr).unwrap_or_default().join(",")
    };
    let modes = ["auto", "keep", "landscape", "portrait"];
    let codecs = ["hevc", "fast", "cpu", "va"];
    let mut options = [
        modes.iter().position(|v| *v == o.mode).unwrap_or(0) as i32,
        codecs.iter().position(|v| *v == o.codec).unwrap_or(0) as i32,
        o.limit.into(),
        o.sync.into(),
    ];
    let address = unsafe { dl_init(string(&initial).as_ptr(), !o.direct, options.as_mut_ptr()) };
    let _ui = Ui;
    if address.is_null() {
        return Ok(());
    }
    o.addr = unsafe { CStr::from_ptr(address) }.to_str()?.to_owned();
    o.mode = modes[options[0] as usize].into();
    o.codec = codecs[options[1] as usize].into();
    o.limit = options[2] as u8;
    o.sync = options[3] != 0;
    let interactive = !o.direct;
    if let Err(e) = hosts(&o.addr) {
        if interactive {
            unsafe { dl_error(string(&e.to_string()).as_ptr()) }
        }
        return Err(e);
    }
    let sync = o.sync && setting("UI_PROBE").is_empty();
    o.sync = sync;
    unsafe {
        dl_open(string(&o.mode).as_ptr(), sync);
        dl_label(
            string(&format!(
                "{}{}",
                crate::agent::label(),
                crate::agent::target(&o.addr)
            ))
            .as_ptr(),
        );
        dl_title(string("正在连接").as_ptr());
    }
    let Client {
        tx,
        updates,
        frames,
    } = Client::open(o);
    let stop = AtomicBool::new(false);
    let result = thread::scope(|scope| {
        let quit = &stop;
        let ctl = tx.clone();
        scope.spawn(move || decode(frames, ctl, quit));
        let result = events(&tx, &updates, sync);
        stop.store(true, Ordering::Release);
        let _ = tx.send(Action::Cmd(Cmd::Quit));
        result
    });
    if interactive {
        if let Err(e) = &result {
            unsafe { dl_error(string(&e.to_string()).as_ptr()) }
        }
    }
    result
}

#[no_mangle]
extern "C" fn dl_devices() {
    let result = crate::direct::access::manage_ui(password, |title, items| unsafe {
        dl_choose_device(string(title).as_ptr(), string(&items.join("\n")).as_ptr())
            .try_into()
            .ok()
    });
    if !result.is_empty() {
        unsafe { dl_error(string(&result).as_ptr()) }
    }
}

fn password(message: &str) -> Option<String> {
    let mut data = zeroize::Zeroizing::new([0u8; 257]);
    if !unsafe { dl_password(string(message).as_ptr(), data.as_mut_ptr()) } {
        return None;
    }
    let n = data.iter().position(|&x| x == 0)?;
    String::from_utf8(data[..n].to_vec()).ok()
}
#[no_mangle]
extern "C" fn dl_prepare_share() -> bool {
    crate::direct::password::host::prepare(password).unwrap_or_else(|e| {
        unsafe { dl_error(string(&e.to_string()).as_ptr()) };
        false
    })
}

// Called only after a successful draw. Read the exact restored GL viewport,
// not the desktop, window borders, notification or another application's UI.
#[no_mangle]
extern "C" fn dl_agent_frame(x: i32, y: i32, w: i32, h: i32, rw: i32, rh: i32) {
    extern "C" {
        fn glReadPixels(x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, dst: *mut c_void);
    }
    if w < 2 || h < 2 || w as i64 * h as i64 > 40_000_000 {
        return;
    }
    crate::agent::present(w as _, h as _, rw as _, rh as _, || {
        let stride = w as usize * 4;
        let mut bytes = vec![0u8; stride * h as usize];
        unsafe {
            glReadPixels(x, y, w, h, 0x1908, 0x1401, bytes.as_mut_ptr().cast());
        }
        Box::new(move || {
            for row in 0..h as usize / 2 {
                let (a, b) = bytes.split_at_mut((h as usize - 1 - row) * stride);
                a[row * stride..(row + 1) * stride].swap_with_slice(&mut b[..stride]);
            }
            Ok(bytes)
        })
    });
}
