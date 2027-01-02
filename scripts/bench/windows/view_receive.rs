// SPDX-License-Identifier: GPL-3.0-or-later
//! 只使用正常的媒体反馈通道，不发送用户命令。
use super::*;
use std::os::windows::io::AsRawSocket;
use windows_sys::Win32::Networking::WinSock::{getsockopt, SOL_SOCKET, SO_RCVBUF};

// 仅测试接收进程丢弃自己的数据报。保留 TCP 流和系统网络设置。
pub(super) struct Outage {
    start: Instant,
    windows: &'static [(u64, u64, bool)],
    hits: [u32; 5],
}

impl Outage {
    pub fn new(mode: &str) -> Self {
        // 验证主路约半秒的停顿，以及备路消失超过 1.25 秒后是否能独立恢复。
        let windows: &[_] = match mode {
            "1" => &[
                (3000, 3200, true),
                (10500, 12100, false),
                (18000, 18200, true),
            ],
            "long" => &[
                (3000, 3600, true),
                (8050, 8800, true),
                (12500, 14100, false),
                (18000, 18600, true),
                (26000, 26750, true),
            ],
            // 两路 UDP 一起停收，验证失效时确实回退且无需重连即可恢复。
            "both" => &[(5000, 5650, true), (5000, 5650, false)],
            _ => &[],
        };
        Self {
            start: Instant::now(),
            windows,
            hits: [0; 5],
        }
    }
    pub fn apply(
        &mut self,
        packet: std::io::Result<(usize, std::net::SocketAddr)>,
    ) -> std::io::Result<(usize, std::net::SocketAddr)> {
        if !self.windows.is_empty() {
            if let Ok((_, peer)) = &packet {
                let ms = self.start.elapsed().as_millis() as u64;
                for (i, &(start, end, ipv6)) in self.windows.iter().enumerate() {
                    if (start..end).contains(&ms) && peer.is_ipv6() == ipv6 {
                        if self.hits[i] == 0 {
                            eprintln!(
                                "fixture_outage start_ms={start} end_ms={end} v6={}",
                                ipv6 as u8
                            );
                        }
                        self.hits[i] += 1;
                        return Err(std::io::ErrorKind::WouldBlock.into());
                    }
                }
            }
        }
        packet
    }
}

pub(super) fn socket(s: &UdpSocket) {
    let raw = s.as_raw_socket() as usize;
    let mut n = 0i32;
    let mut len = 4;
    unsafe {
        getsockopt(
            raw,
            SOL_SOCKET,
            SO_RCVBUF,
            (&mut n as *mut i32).cast(),
            &mut len,
        );
        eprintln!("socket rcvbuf={n}");
    }
}

pub(crate) fn replay(addr: &str, frames: FrameSender, now: fn() -> i64) -> Result<()> {
    let tcp = std::net::TcpStream::connect_timeout(&addr.parse()?, Duration::from_secs(6))?;
    let host = tcp.peer_addr()?.ip().to_string();
    let (_guard, mut r, out) = direct::view_lan::pipe(tcp, true)?;
    let mode = setting("VIEW_TRANSPORT");
    let use_udp = mode != "tcp";
    out.lock()
        .unwrap()
        .write_all(&[use_udp as u8, (mode == "burst") as u8])?;
    let mut best = (i64::MAX, 0);
    for _ in 0..24 {
        let mut reply = [0u8; 8];
        let start = now();
        out.lock().unwrap().write_all(&[1])?;
        r.read_exact(&mut reply)?;
        let stop = now();
        best = best.min((stop - start, (stop + start) / 2 - i64::from_be_bytes(reply)));
    }
    let mut key = [0; 32];
    r.read_exact(&mut key)?;
    let mut intro = [0; 6];
    r.read_exact(&mut intro)?;
    let port = be16(&intro);
    eprintln!(
        "origin qpc_us={} rtt_us={} frames={} transport={mode}",
        best.1,
        best.0,
        be32(&intro[2..])
    );
    let (tx, rx) = mpsc::sync_channel(1024);
    let alive = Arc::new(AtomicBool::new(true));
    let (ui, _updates) = mpsc::channel();
    if use_udp {
        let (t, o, l) = (tx.clone(), out.clone(), alive.clone());
        thread::spawn(move || udp(host, port, key, t, o, Arc::new(AtomicBool::new(true)), l));
    }
    thread::spawn(move || {
        while let Ok((k, b)) = read(&mut r) {
            if tx.send(Incoming::Message(k, b)).is_err() {
                return;
            }
        }
        let _ = tx.send(Incoming::End);
    });
    let result = receive(rx, frames, ui, &out, &AtomicBool::new(false), false);
    alive.store(false, Ordering::Release);
    match result {
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::UnexpectedEof) =>
        {
            Ok(())
        }
        other => other,
    }
}
