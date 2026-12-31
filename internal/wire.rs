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
pub const MAGIC: &[u8] = b"DeskLink/2\n";
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Cmd {
    Busy(String, String),
    Hello {
        port: u16,
        key: [u8; 32],
        file_key: [u8; 32],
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
        upload_drop: bool,
        #[serde(default)]
        high_refresh: bool,
    },
    Key(u8, bool),
    Mouse(u16, u16, u8, bool),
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
pub fn send(out: &Output, k: u8, h: &[u8], data: &[u8]) -> Result<()> {
    let n = h.len() + data.len() + 1;
    ensure!(n <= MAX_CLIP + 8, "oversized message");
    let mut w = out.lock().unwrap();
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
#[cfg(test)]
mod tests {
    use super::*;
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
            high_refresh: false,
            bands: false,
            dynamic: false,
            trace: false,
            burst: false,
            ..
        }
    ));
}
