//! 会话线程独占解码和网络句柄，主线程仅持有独立的输入发送端。
use crate::{
    session::{Action, Client, Options, Update},
    wire::*,
};
use anyhow::Result;
use std::{
    net::Shutdown,
    os::{fd::IntoRawFd, unix::net::UnixStream},
    slice,
    sync::mpsc::Sender,
    time::Duration,
};

pub struct Guard(UnixStream);
impl Drop for Guard {
    fn drop(&mut self) {
        // 断开所有副本，唤醒阻塞中的收发线程，再允许下一轮重连。
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

pub fn channel(ui: &Sender<Update>, cmd: String) -> Result<(Guard, UnixStream, Output)> {
    let (local, java) = UnixStream::pair()?;
    ui.send(Update::Channel(cmd, java))
        .map_err(|_| anyhow::anyhow!("界面已关闭"))?;
    Ok((Guard(local.try_clone()?), local.try_clone()?, output(local)))
}

struct Session {
    client: Client,
    busy: Option<Sender<bool>>,
    password: Option<Sender<Option<String>>>,
    event: Vec<u8>,
}

#[no_mangle]
unsafe extern "C" fn dl_open(addr: *const u8, n: usize, flags: i32, rate: u8) -> *mut Session {
    let addr = String::from_utf8_lossy(slice::from_raw_parts(addr, n)).into_owned();
    let client = Client::open(Options {
        addr,
        mode: match flags & 24 {
            8 => "portrait",
            16 => "landscape",
            _ => "keep",
        }
        .into(),
        codec: if flags & 1 == 0 { "hevc" } else { "fast" }.into(),
        tcp: flags & 2 != 0,
        limit: rate,
        dynamic: true,
        sync: flags & 4 != 0,
        direct: false,
        probe: 0,
        high_refresh: false,
        scroll: false,
    });
    Box::into_raw(Box::new(Session {
        client,
        busy: None,
        password: None,
        event: Vec::new(),
    }))
}

// 单独克隆通道发送端，UI 不读取 Session，也不等待取帧、解码或网络写入。
#[no_mangle]
unsafe extern "C" fn dl_input_open(s: &Session) -> *mut Sender<Action> {
    Box::into_raw(Box::new(s.client.tx.clone()))
}

#[no_mangle]
unsafe extern "C" fn dl_input(tx: &Sender<Action>, kind: i32, x: i32, y: i32, down: i32) {
    let cmd = match kind {
        -2 => Cmd::Release,
        -1 if (9..=255).contains(&x) => Cmd::Key(x as u8, down != 0),
        0..=7 if (0..=65535).contains(&x) && (0..=65535).contains(&y) => {
            Cmd::Mouse(x as u16, y as u16, kind as u8, down != 0)
        }
        _ => return,
    };
    let _ = tx.send(Action::Cmd(cmd));
}

#[no_mangle]
unsafe extern "C" fn dl_input_close(tx: *mut Sender<Action>) {
    drop(Box::from_raw(tx));
}

#[no_mangle]
unsafe extern "C" fn dl_close(s: *mut Session) {
    let s = Box::from_raw(s);
    s.client.send(Cmd::Release);
    s.client.send(Cmd::Quit);
}

#[no_mangle]
unsafe extern "C" fn dl_send(s: &mut Session, data: *const u8, n: usize) {
    let bytes = slice::from_raw_parts(data, n);
    match bytes {
        [b'P', data @ ..] => {
            if let Some(tx) = s.password.take() {
                let _ = tx.send(
                    std::str::from_utf8(data)
                        .ok()
                        .filter(|v| !v.is_empty())
                        .map(str::to_owned),
                );
            }
        }
        b"yes" | b"no" => {
            if let Some(tx) = s.busy.take() {
                let _ = tx.send(bytes == b"yes");
            }
        }
        [b'C', data @ ..] if data.len() > 4 && valid_clip(&data[4..]) => {
            let _ = s.client.tx.send(Action::Data(CLIP, data.to_vec()));
        }
        [b'T', ..] if valid_clip(bytes) => {
            let _ = s.client.tx.send(Action::Data(PASTE, bytes.to_vec()));
        }
        _ => {
            if let Ok(cmd) = serde_json::from_slice(bytes) {
                s.client.send(cmd)
            }
        }
    }
}

// JNI 在下一次 poll 或关闭前消费当前视频帧，其他消息立即复制到 Java。
#[no_mangle]
unsafe extern "C" fn dl_poll(s: &mut Session, meta: *mut i32) -> *const u8 {
    let m = slice::from_raw_parts_mut(meta, 7);
    let kind = loop {
        if let Ok(u) = s.client.updates.try_recv() {
            let (kind, data) = match u {
                Update::Channel(cmd, stream) => {
                    m[2] = stream.into_raw_fd();
                    (1, cmd.into_bytes())
                }
                Update::FileAccess(cmd, key) => (9, [&key[..], cmd.as_bytes()].concat()),
                Update::Mode(codec, rate, udp) => (
                    2,
                    format!(
                        "{} · {} · {rate} Mbps",
                        if udp { "UDP" } else { "TCP" },
                        if codec == "hevc" { "H.265" } else { "H.264" }
                    )
                    .into_bytes(),
                ),
                Update::Info(v) | Update::FilesDone(v) => (3, v.into_bytes()),
                Update::Closed(v) => (4, v.into_bytes()),
                Update::Password(text, reply) => {
                    s.password = Some(reply);
                    (12, text.into_bytes())
                }
                Update::Platform(linux) => (13, vec![linux as u8]),
                Update::Busy(_, peer, reply) => {
                    s.busy = Some(reply);
                    (5, peer.into_bytes())
                }
                Update::Clipboard(false, data) => (6, data),
                Update::Clipboard(true, data) if data.len() > 4 => (10, data),
                Update::Clipboard(true, _) => continue,
                Update::Sound(data) => (7, data),
                Update::Recovering(true) => (11, "正在恢复连接…".as_bytes().to_vec()),
                _ => continue,
            };
            s.event = data;
            break kind;
        }
        let Ok(f) = s.client.frames.recv_timeout(Duration::from_millis(4)) else {
            return std::ptr::null();
        };
        m[2] = f.m.w.into();
        m[3] = f.m.h.into();
        m[4] = f.m.hevc as i32;
        m[5] = f.m.key as i32;
        // 仅统计完整压缩帧在客户端的等待，不能与网络、采集延迟混用。
        m[6] = f.arrived.elapsed().as_micros().min(i32::MAX as u128) as i32;
        s.event = f.data;
        break 8;
    };
    m[0] = kind;
    m[1] = s.event.len() as i32;
    s.event.as_ptr()
}

#[no_mangle]
unsafe extern "C" fn dl_key_pending(s: &Session) -> i32 {
    s.client.frames.key_pending() as i32
}

// Android 使用应用私有目录，设备身份不依赖 HOME，也不写共享存储。
#[no_mangle]
unsafe extern "C" fn dl_directory(path: *const u8, n: usize) {
    if let Ok(p) = std::str::from_utf8(slice::from_raw_parts(path, n)) {
        let _ = crate::direct::ROOT.set(p.into());
    }
}

// 将文件通道接回原有的 SAF 读写逻辑。任一端结束后唤醒另一端。
#[no_mangle]
unsafe extern "C" fn dl_files(spec: *const u8, n: usize) -> i32 {
    fn start(data: &[u8]) -> Result<i32> {
        let (host, ticket) = std::str::from_utf8(data)?
            .split_once('\n')
            .ok_or_else(|| anyhow::anyhow!("无效文件通道"))?;
        let (guard, mut r, mut w, _) = crate::direct::dial(host, ticket, true, || None)?;
        let (mut local, java) = UnixStream::pair()?;
        let mut reader = local.try_clone()?;
        let close = guard.0.try_clone()?;
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut reader, &mut w);
            let _ = close.shutdown(Shutdown::Both);
        });
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut r, &mut local);
            let _ = local.shutdown(Shutdown::Both);
            drop(guard);
        });
        Ok(java.into_raw_fd())
    }
    start(slice::from_raw_parts(spec, n)).unwrap_or(-1)
}

#[no_mangle]
unsafe extern "C" fn dl_vault(key: *const [u8; 32]) -> i32 {
    crate::direct::vault::MASTER.set(*key).is_ok() as i32
}
