//! DeskLink v2. Control and reliable data are framed inside the authenticated
//! SSH channel. Datagram keys are ephemeral and never appear on a command line.
use aes_gcm::{aead::AeadInPlace, Aes256Gcm, KeyInit, Nonce};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    net::{SocketAddr, UdpSocket},
    sync::{Arc, Mutex},
};

#[cfg(target_os = "macos")]
#[path = "batch.rs"]
mod batch;

pub const CHUNK: usize = 1180;
pub const DATAGRAM_OVERHEAD: usize = 8 + 4 + 2 + 16;
pub const MAX_FRAME: usize = 16 << 20;
pub const MAX_CLIP: usize = 24 << 20;
pub const CONTROL: u8 = 1;
pub const VIDEO: u8 = 2;
pub const ANNOUNCE: u8 = 3;
pub const REPAIR: u8 = 4;
pub const AUDIO: u8 = 5;
pub const CLIP: u8 = 6;
pub const MANUAL: u8 = 7;
pub const PASTE: u8 = 8;
pub const WRITE: u8 = 9;
pub const CURSOR_SHAPE: u8 = 10;
pub const MAX_CURSOR: usize = 4 + 128 * 128 * 4;
pub const MAGIC: &[u8] = b"DeskLink/2\n";
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Cmd {
    Busy(String, String),
    Hello {
        port: u16,
        key: [u8; 32],
        file_key: [u8; 32],
        #[serde(default)]
        pixel_scroll: bool,
        #[serde(default)]
        drop_target: bool,
        #[serde(default)]
        refresh_switch: bool,
    },
    Start {
        mode: String,
        codec: String,
        limit: u8,
        #[serde(default)]
        dynamic: bool,
        scroll: bool,
        #[serde(default)]
        bands: bool,
        #[serde(default)]
        trace: bool,
        #[serde(default)]
        burst: bool,
        #[serde(default)]
        drag: bool,
        #[serde(default)]
        local_cursor: bool,
        #[serde(default)]
        upload_drop: bool,
        #[serde(default)]
        high_refresh: bool,
    },
    Key(u8, bool),
    Mouse(u16, u16, u8, bool),
    // 先传归一化指针位置，再传水平和垂直像素增量。
    Scroll(u16, u16, i16, i16),
    Release,
    Rotate(String),
    Codec(String),
    Rate(u8),
    HighRefresh(bool),
    Refresh,
    NoScroll,
    Audio(bool),
    Sync(bool),
    Copy(bool),
    Auto(bool),
    Probe,
    Loss,
    Missing(u32, Vec<u16>),
    Ack(u32),
    Status(String),
    Drag(u64, Vec<String>),
    Error(String),
    Mode(String, u8, bool),
    Ping,
    Pong,
    Quit,
}
pub type Output = Arc<Mutex<Box<dyn Write + Send>>>;
pub fn output(w: impl Write + Send + 'static) -> Output {
    Arc::new(Mutex::new(Box::new(w)))
}
// Keep the frame in its encoder buffer. On Windows, pass the length, metadata
// and payload to the loopback socket together, including after a partial send.
#[cfg(any(windows, test))]
fn write_video(w: &mut dyn Write, size: u32, meta: &[u8], frame: &[u8]) -> std::io::Result<()> {
    use std::io::{ErrorKind, IoSlice};
    let mut header = [0u8; 5];
    header[..4].copy_from_slice(&size.to_be_bytes());
    header[4] = VIDEO;
    let mut parts = [
        IoSlice::new(&header),
        IoSlice::new(meta),
        IoSlice::new(frame),
    ];
    let mut rest = &mut parts[..];
    while !rest.is_empty() {
        match w.write_vectored(rest) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) => IoSlice::advance_slices(&mut rest, n),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
pub fn send(out: &Output, k: u8, h: &[u8], data: &[u8]) -> Result<()> {
    let n = h.len() + data.len() + 1;
    ensure!(n <= MAX_CLIP + 8, "oversized message");
    let mut w = out.lock().unwrap();
    // 直连时每次写入都会单独封装一条记录。将单个指针事件、
    // 回执或帧通知合并为一次写入，无需等待下一事件，
    // 也无需为大视频帧分配第二份内存。
    if n <= 124 {
        let mut msg = [0u8; 128];
        msg[..4].copy_from_slice(&(n as u32).to_be_bytes());
        msg[4] = k;
        msg[5..5 + h.len()].copy_from_slice(h);
        msg[5 + h.len()..4 + n].copy_from_slice(data);
        w.write_all(&msg[..4 + n])?;
        w.flush()?;
        return Ok(());
    }
    #[cfg(windows)]
    if k == VIDEO {
        write_video(&mut **w, n as u32, h, data)?;
        w.flush()?;
        return Ok(());
    }
    w.write_all(&(n as u32).to_be_bytes())?;
    w.write_all(&[k])?;
    w.write_all(h)?;
    w.write_all(data)?;
    w.flush()?;
    Ok(())
}
pub fn control(out: &Output, c: &Cmd) -> Result<()> {
    send(out, CONTROL, &[], &serde_json::to_vec(c)?)
}
// 单个 4K 画面可能缺失数百分片。保留原有 REPAIR 记录和
// 单次请求上限，但每批只写一次回环套接字，
// 方便转发端合并封装多条记录。
pub(crate) fn repair_batch(out: &Output, id: u32, frame: &[u8], indices: &[u16]) -> Result<usize> {
    ensure!(indices.len() <= 256, "repair batch too large");
    let mut bytes = Vec::with_capacity(indices.len() * (CHUNK + 11));
    for &i in indices {
        let start = usize::from(i) * CHUNK;
        if start >= frame.len() {
            continue;
        }
        let chunk = &frame[start..(start + CHUNK).min(frame.len())];
        bytes.extend_from_slice(&((chunk.len() + 7) as u32).to_be_bytes());
        bytes.push(REPAIR);
        bytes.extend_from_slice(&id.to_be_bytes());
        bytes.extend_from_slice(&i.to_be_bytes());
        bytes.extend_from_slice(chunk);
    }
    if !bytes.is_empty() {
        let mut writer = out.lock().unwrap();
        writer.write_all(&bytes)?;
        writer.flush()?;
    }
    Ok(bytes.len())
}
pub fn read(r: &mut impl Read) -> Result<(u8, Vec<u8>)> {
    let mut h = [0; 5];
    r.read_exact(&mut h)?;
    let n = be32(&h) as usize;
    let max = match h[4] {
        CONTROL => 65536,
        AUDIO => 3840,
        ANNOUNCE => 16,
        VIDEO => MAX_FRAME + 16,
        REPAIR => CHUNK + 6,
        CURSOR_SHAPE => MAX_CURSOR,
        CLIP | MANUAL | PASTE | WRITE => MAX_CLIP + 5,
        _ => anyhow::bail!("unknown channel"),
    };
    ensure!(n > 1 && n <= max + 1, "invalid message size");
    let mut data = vec![0; n - 1];
    r.read_exact(&mut data)?;
    Ok((h[4], data))
}
pub fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes(b[..4].try_into().unwrap())
}
pub fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes(b[..2].try_into().unwrap())
}
// 使用 2 倍预乘 BGRA，宽高和热点以位图像素计。
// 发送端可显式请求恢复 Windows 默认箭头。
pub fn valid_cursor(b: &[u8]) -> bool {
    if b == [0] {
        return true;
    }
    let [w, h, x, y, pixels @ ..] = b else {
        return false;
    };
    (1..=128).contains(w)
        && (1..=128).contains(h)
        && x < w
        && y < h
        && pixels.len() == 4 * usize::from(*w) * usize::from(*h)
}
pub fn valid_clip(b: &[u8]) -> bool {
    if b.len() < 2 {
        return false;
    }
    match b[0] {
        b'T' => b.len() <= 1 + (4 << 20) && !b.contains(&0) && std::str::from_utf8(&b[1..]).is_ok(),
        b'P' => {
            b.len() >= 34
                && b.len() <= MAX_CLIP + 1
                && b[1..9] == *b"\x89PNG\r\n\x1a\n"
                && b[13..17] == *b"IHDR"
                && (1..=32000000).contains(&(be32(&b[17..]) as u64 * be32(&b[21..]) as u64))
        }
        _ => false,
    }
}
pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0; N];
    getrandom::getrandom(&mut b).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(b)
}
// Each direction owns a separate nonce space. One sender per direction.
// Encrypted frame number 0 denotes an authenticated reachability test.
pub struct Datagram {
    cipher: Aes256Gcm,
    dir: u8,
    next: u64,
    high: u64,
    seen: [u64; 512],
}
impl Datagram {
    pub fn new(key: &[u8; 32], dir: u8) -> Self {
        Self {
            cipher: Aes256Gcm::new(key.into()),
            dir,
            next: 0,
            high: 0,
            seen: [0; 512],
        }
    }
    fn nonce(&self, num: u64) -> [u8; 12] {
        let mut n = [0; 12];
        n[0] = self.dir;
        n[4..].copy_from_slice(&num.to_be_bytes());
        n
    }
    fn seal(&mut self, id: u32, index: u16, data: &[u8], b: &mut [u8; 1280]) -> usize {
        self.next = self.next.checked_add(1).expect("UDP nonce exhausted");
        let n = self.nonce(self.next);
        b[..8].copy_from_slice(&n[4..]);
        b[8..12].copy_from_slice(&id.to_be_bytes());
        b[12..14].copy_from_slice(&index.to_be_bytes());
        let len = data.len() + 14;
        b[14..len].copy_from_slice(data);
        let tag = self
            .cipher
            .encrypt_in_place_detached(Nonce::from_slice(&n), MAGIC, &mut b[8..len])
            .unwrap();
        b[len..len + 16].copy_from_slice(&tag);
        len + 16
    }
    pub fn transmit(
        &mut self,
        s: &UdpSocket,
        a: SocketAddr,
        id: u32,
        index: u16,
        data: &[u8],
    ) -> std::io::Result<usize> {
        let mut b = [0; 1280];
        let n = self.seal(id, index, data, &mut b);
        s.send_to(&b[..n], a)
    }
    // 两个接口传输相同的密文。接收端沿用原有序号检查，
    // 只接收先到的一份，忽略随后到达的重复包。
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn mirrored(
        &mut self,
        primary: (&UdpSocket, SocketAddr),
        recovered: (&UdpSocket, SocketAddr),
        id: u32,
        index: u16,
        data: &[u8],
    ) -> Copies {
        let mut b = [0; 1280];
        let n = self.seal(id, index, data, &mut b);
        // 即使主接口的发送队列已满，仍然尝试经过验证的另一个接口。
        Copies {
            primary: primary.0.send_to(&b[..n], primary.1),
            backup: recovered.0.send_to(&b[..n], recovered.1),
            partial: 0,
        }
    }
    pub fn open<'a>(&mut self, b: &'a mut [u8]) -> Option<(u32, u16, &'a [u8])> {
        if !(DATAGRAM_OVERHEAD..=CHUNK + DATAGRAM_OVERHEAD).contains(&b.len()) {
            return None;
        }
        let seq = u64::from_be_bytes(b[..8].try_into().ok()?);
        let pos = seq as usize % 512;
        if seq == 0 || seq <= self.high.saturating_sub(512) || self.seen[pos] == seq {
            return None;
        }
        let (blob, tag) = b.split_at_mut(b.len() - 16);
        let n = self.nonce(seq);
        self.cipher
            .decrypt_in_place_detached(
                Nonce::from_slice(&n),
                MAGIC,
                &mut blob[8..],
                aes_gcm::Tag::from_slice(tag),
            )
            .ok()?;
        self.high = self.high.max(seq);
        self.seen[pos] = seq;
        Some((be32(&blob[8..]), be16(&blob[12..]), &blob[14..]))
    }
    pub fn highest(&self) -> u64 {
        self.high
    }
}

// 两路发送相同的一包或一批。批量发送只可能缺少尾部，
// 因而只要一路发完就覆盖了全部数据。失败路径已发的前缀也计入流量。
#[cfg(any(target_os = "macos", test))]
pub(crate) struct Copies {
    pub primary: std::io::Result<usize>,
    pub backup: std::io::Result<usize>,
    partial: usize,
}

#[cfg(any(target_os = "macos", test))]
impl Copies {
    pub fn covered(&self) -> bool {
        self.primary.is_ok() || self.backup.is_ok()
    }
    pub fn bytes(&self) -> usize {
        self.partial
            + self.primary.as_ref().copied().unwrap_or(0)
            + self.backup.as_ref().copied().unwrap_or(0)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mirrored_video_is_counted_only_once_even_if_the_backup_arrives_first() {
        use std::time::Duration;
        let addr = "127.0.0.1:0";
        let tx = UdpSocket::bind(addr).unwrap();
        let a = UdpSocket::bind(addr).unwrap();
        let b = UdpSocket::bind(addr).unwrap();
        let mut sender = Datagram::new(&[2; 32], 1);
        let mut receiver = Datagram::new(&[2; 32], 1);
        let sent = sender.mirrored(
            (&tx, a.local_addr().unwrap()),
            (&tx, b.local_addr().unwrap()),
            5,
            6,
            b"fixture",
        );
        assert!(sent.covered());
        assert_eq!(sent.bytes(), 2 * (DATAGRAM_OVERHEAD + 7));
        for (i, socket) in [b, a].iter().enumerate() {
            socket
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            let mut bytes = [0u8; 1280];
            let (n, _) = socket.recv_from(&mut bytes).unwrap();
            assert_eq!(
                receiver.open(&mut bytes[..n]),
                (i == 0).then_some((5, 6, b"fixture".as_slice()))
            );
        }
    }
    #[test]
    fn a_single_send_error_does_not_cancel_the_other_copy() {
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        rx.set_read_timeout(Some(std::time::Duration::from_secs(1)))
            .unwrap();
        let bad = (&tx, "[::1]:9".parse().unwrap());
        let good = (&tx, rx.local_addr().unwrap());
        let mut sender = Datagram::new(&[1; 32], 1);
        let mut receiver = Datagram::new(&[1; 32], 1);
        for (index, (a, b)) in [(bad, good), (good, bad), (bad, bad)]
            .into_iter()
            .enumerate()
        {
            let sent = sender.mirrored(a, b, 6, index as u16, b"data");
            assert_eq!(sent.primary.is_ok(), index == 1);
            assert_eq!(sent.backup.is_ok(), index == 0);
            assert_eq!(sent.covered(), index != 2);
            if sent.covered() {
                assert_eq!(sent.bytes(), DATAGRAM_OVERHEAD + 4);
                let mut buf = [0; 1280];
                let n = rx.recv(&mut buf).unwrap();
                assert_eq!(
                    receiver.open(&mut buf[..n]),
                    Some((6, index as u16, b"data".as_slice()))
                );
            } else {
                assert_eq!(sent.bytes(), 0);
            }
        }
    }
    #[test]
    fn cursor_bitmap_has_a_bounded_exact_size_and_hotspot() {
        assert!(valid_cursor(&[0]));
        assert!(valid_cursor(&[1, 1, 0, 0, 5, 1, 2, 255]));
        assert!(!valid_cursor(&[]));
        assert!(!valid_cursor(&[1, 1, 1, 0, 5, 1, 2, 255]));
        assert!(!valid_cursor(&[1, 1, 0, 0, 5, 1, 2]));
        let mut full = vec![0; MAX_CURSOR];
        full[..4].copy_from_slice(&[128, 128, 127, 127]);
        assert!(valid_cursor(&full));
        full[0] = 129;
        assert!(!valid_cursor(&full));
    }
    #[test]
    fn grouped_repairs_and_short_messages_survive_partial_writes() {
        #[derive(Clone, Default)]
        struct Short(Arc<Mutex<Vec<u8>>>);
        impl Write for Short {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                let n = b.len().min(41);
                self.0.lock().unwrap().extend_from_slice(&b[..n]);
                Ok(n)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let sink = Short::default();
        let out = output(sink.clone());
        send(&out, VIDEO, &[2; 14], &[5; 109]).unwrap();
        let frame = vec![7; CHUNK * 2 + 10];
        assert_eq!(
            repair_batch(&out, 77, &frame, &[0, 2, 9]).unwrap(),
            CHUNK + 32
        );
        assert!(repair_batch(&out, 77, &frame, &[0; 257]).is_err());
        let bytes = sink.0.lock().unwrap();
        let mut stream = bytes.as_slice();
        assert_eq!(
            read(&mut stream).unwrap(),
            (VIDEO, [&[2; 14][..], &[5; 109]].concat())
        );
        for (index, size) in [(0, CHUNK), (2, 10)] {
            let (kind, b) = read(&mut stream).unwrap();
            assert_eq!((kind, be32(&b), be16(&b[4..])), (REPAIR, 77, index));
            assert_eq!(b[6..], vec![7; size]);
        }
        assert!(stream.is_empty());
    }
    #[test]
    #[ignore = "benchmarks the installed RustCrypto backend on generated video packets"]
    fn video_packet_throughput() {
        let key = random().unwrap();
        let mut from = Datagram::new(&key, 1);
        let mut to = Datagram::new(&key, 1);
        let mut packet = [0; 1280];
        let chunk = [0x47; CHUNK];
        for _ in 0..3 {
            let begin = std::time::Instant::now();
            let mut received = 0;
            for i in 1..=32768 {
                let n = from.seal(i, 1, &chunk, &mut packet);
                let (id, index, data) = to.open(&mut packet[..n]).unwrap();
                assert_eq!((id, index), (i, 1));
                assert_eq!(data, chunk);
                received += data.len();
            }
            eprintln!(
                "video packet round trip {:.1} MB/s",
                received as f64 / begin.elapsed().as_secs_f64() / 1e6
            );
        }
    }
    #[test]
    fn video_writes_survive_partial_vectors() {
        use std::io::{self, ErrorKind, IoSlice};
        struct Writer {
            max: usize,
            interrupted: bool,
            bytes: Vec<u8>,
        }
        impl Write for Writer {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                panic!("expected vectored send")
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn write_vectored(&mut self, parts: &[IoSlice<'_>]) -> io::Result<usize> {
                if !self.interrupted {
                    self.interrupted = true;
                    return Err(ErrorKind::Interrupted.into());
                }
                let mut sent = 0;
                for part in parts {
                    let n = (self.max - sent).min(part.len());
                    self.bytes.extend_from_slice(&part[..n]);
                    sent += n;
                }
                Ok(sent)
            }
        }
        let payload: Vec<u8> = (0..524_289).map(|x| x as u8).collect();
        for (cap, len) in [
            (0, 1),
            (1, 0),
            (4, 7),
            (5, 7),
            (6, 7),
            (19, 3),
            (20, 54),
            (65536, payload.len()),
        ] {
            let mut w = Writer {
                max: cap,
                interrupted: false,
                bytes: vec![],
            };
            let data = &payload[..len];
            let meta = [9; 14];
            let result = write_video(&mut w, (1 + meta.len() + len) as u32, &meta, data);
            if cap == 0 {
                assert_eq!(result.unwrap_err().kind(), ErrorKind::WriteZero);
                continue;
            }
            result.unwrap();
            let mut b = w.bytes.as_slice();
            assert_eq!(read(&mut b).unwrap(), (VIDEO, [&meta[..], data].concat()));
            assert!(b.is_empty());
        }
    }
    #[test]
    fn secured() {
        let k = [3; 32];
        let mut tx = Datagram::new(&k, 1);
        let mut rx = Datagram::new(&k, 1);
        let mut b = [0; 1280];
        let n = tx.seal(7, 2, b"abc", &mut b);
        let mut c = b;
        assert!(Datagram::new(&k, 0).open(&mut b[..n]).is_none());
        b = c;
        b[15] ^= 1;
        assert!(rx.open(&mut b[..n]).is_none());
        b = c;
        assert_eq!(rx.open(&mut b[..n]), Some((7, 2, &b"abc"[..])));
        assert!(rx.open(&mut c[..n]).is_none());
    }
    #[test]
    fn invalid() {
        assert!(read(&mut &[255, 255, 255, 255, 1][..]).is_err());
        assert!(!valid_clip(b"Ta\0b"));
        assert!(valid_clip("T你好".as_bytes()));
    }
}

#[test]
fn legacy_start_defaults_to_conservative_transport() {
    let start: Cmd = serde_json::from_str(
        r#"{"Start":{"mode":"keep","codec":"hevc","limit":75,"scroll":true}}"#,
    )
    .unwrap();
    assert!(matches!(
        start,
        Cmd::Start {
            local_cursor: false,
            high_refresh: false,
            bands: false,
            dynamic: false,
            trace: false,
            burst: false,
            ..
        }
    ));
}
