// SPDX-License-Identifier: GPL-3.0-or-later
//! 为支持恢复的局域网媒体预先验证第二条视频路径。
//! 不迁移控制流，两个方向各自保留原有的认证包序列。
#![cfg_attr(test, allow(dead_code))]
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

pub const OFFER: u16 = 0x4c32;
pub const CHECK: u16 = 0x4c33;
pub const REPLY: u16 = 0x4c34;
pub const ECHO: u16 = 0x4c35;
pub const RECEIVED: u16 = 0x4c36;
pub const REJOIN: u16 = 0x4c37;
pub const RESERVE: u16 = 0x4c38;

// 原 ULA 地址，或经主机访问策略及同子网检查的备用地址。
// 发送视频前，必须在限定时间内通过本次往返验证。
// 此验证独立于会话保活和正常 ACK 处理。
#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
pub struct ReturnPath {
    peer: Option<SocketAddr>,
    challenge: Option<([u8; 8], std::time::Instant)>,
    active: Option<std::time::Instant>,
    last_fast: Option<std::time::Instant>,
}

#[cfg(any(target_os = "macos", test))]
impl ReturnPath {
    // 外层必须先在已选的 ULA 会话内检查主机允许列表。
    // 不能用后续登记包覆盖另一条待验证或正在使用的路径。
    pub fn reserve(&mut self, peer: SocketAddr, primary: Option<SocketAddr>) -> bool {
        if !matches!(primary,Some(p) if matches!(p.ip(), IpAddr::V6(v) if v.is_unique_local()))
            || !matches!(peer.ip().to_canonical(), IpAddr::V4(v) if private(v))
            || self.peer.is_some_and(|existing| existing != peer)
        {
            return false;
        }
        self.peer = Some(peer);
        true
    }
    pub fn from_primary(peer: Option<SocketAddr>) -> Self {
        Self {
            peer: peer.filter(|p| matches!(p.ip(),IpAddr::V6(ip) if ip.is_unique_local())),
            ..Self::default()
        }
    }
    pub fn query(&mut self, nonce: [u8; 8], now: std::time::Instant) -> Option<SocketAddr> {
        let addr = self.peer?;
        self.challenge = Some((nonce, now));
        Some(addr)
    }
    pub fn confirm(&mut self, peer: SocketAddr, data: &[u8], now: std::time::Instant) -> bool {
        if self.peer == Some(peer)
            && self.challenge.is_some_and(|(nonce, t)| {
                data == nonce
                    && now.saturating_duration_since(t) < std::time::Duration::from_millis(100)
            })
        {
            self.challenge = None;
            self.active = Some(now);
            return true;
        }
        false
    }
    pub fn active(&self, now: std::time::Instant) -> Option<SocketAddr> {
        self.active
            .filter(|t| now.saturating_duration_since(*t) < std::time::Duration::from_millis(700))
            .and(self.peer)
    }
    // 只用于判断短时恢复。即使曾有高速记录，也不能跳过双向验证。
    pub fn recent_fast(&self, now: std::time::Instant) -> bool {
        self.active(now).is_some()
            && self.last_fast.is_some_and(|last| {
                now.saturating_duration_since(last) < std::time::Duration::from_secs(60)
            })
    }
    // 只有实际进入过高速传输的路径才继续复制画面。小画面不足以让速率
    // 重新达标，但仍可经持续双向验证的备路发送。它们不延长大帧的宽限期，
    // 也不刷新路径验证、发送额度、码率或会话超时。
    pub fn mirror(
        &mut self,
        now: std::time::Instant,
        fast: bool,
        bytes: usize,
    ) -> Option<SocketAddr> {
        let peer = self.active(now)?;
        if fast {
            self.last_fast = Some(now);
        }
        let last = self.last_fast?;
        (bytes < crate::parity::SUBSTANTIAL_BYTES
            || now.saturating_duration_since(last) < std::time::Duration::from_millis(700))
        .then_some(peer)
    }
}

// 已选视频套接字的认证进度可以帮助判断 TCP 反馈是否迟到。
// 该信息不能确认可靠流数据或延长会话有效期。
#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
pub struct Progress {
    latest: Option<(u32, std::time::Instant)>,
}

#[cfg(any(target_os = "macos", test))]
impl Progress {
    // 同一张画面即便收到第二次有效回执，也不能再次刷新路径时间。
    pub fn record(&mut self, id: u32, sent: u32, now: std::time::Instant) -> bool {
        if id != 0 && id <= sent && sent - id <= 2 && self.latest.is_none_or(|(last, _)| id > last)
        {
            self.latest = Some((id, now));
            return true;
        }
        false
    }

    pub fn covers(&self, ack: u32, sent: u32, now: std::time::Instant) -> bool {
        self.latest.is_some_and(|(id, at)| {
            ack <= id
                && id <= sent
                && sent - id <= 2
                && now.saturating_duration_since(at) <= std::time::Duration::from_millis(50)
        })
    }
}

#[test]
fn video_progress_never_covers_a_newer_receipt_or_a_stall() {
    use std::time::{Duration, Instant};
    let mut progress = Progress::default();
    let t = Instant::now();
    progress.record(11, 10, t);
    assert!(!progress.covers(1, 10, t));
    progress.record(9, 10, t);
    assert!(progress.covers(4, 11, t));
    assert!(!progress.covers(10, 10, t));
    assert!(!progress.covers(4, 12, t));
    let late = t + Duration::from_millis(55);
    progress.record(9, 11, late);
    assert!(!progress.covers(4, 11, late));
}

fn private(ip: Ipv4Addr) -> bool {
    ip.is_private() && !matches!(ip.octets()[3], 0 | 255)
}

fn adjacent(a: Ipv4Addr, b: Ipv4Addr) -> bool {
    a != b && private(a) && private(b) && a.octets()[..3] == b.octets()[..3]
}

#[cfg(any(win_d3d11, test))]
fn candidate(from: SocketAddr, peer: SocketAddr, offer: &[u8]) -> Option<Ipv4Addr> {
    let IpAddr::V6(original) = peer.ip() else {
        return None;
    };
    if from != peer
        || !original.is_unique_local()
        || offer.len() != 20
        || offer[..16] != original.octets()
    {
        return None;
    }
    let ip = Ipv4Addr::from(<[u8; 4]>::try_from(&offer[16..]).ok()?);
    private(ip).then_some(ip)
}

// 备用路径已通过双向校验，主机要到下一次发送时才会重放未完成的帧。
// 仅保护切换时已在队列中且未过期的帧，切换后最多再等两个 60 Hz 周期。
#[cfg(any(win_d3d11, test))]
pub fn awaiting_replay(
    arrived: std::time::Instant,
    switched: Option<std::time::Instant>,
    now: std::time::Instant,
) -> bool {
    use std::time::Duration;
    switched.is_some_and(|at| {
        arrived <= at
            && at.duration_since(arrived) < Duration::from_millis(35)
            && now.saturating_duration_since(at) < Duration::from_micros(33_334)
    })
}

// 备用路由的回程证明只保留 700 ms，正常探测间隔为 300 ms。
// 主接口中断半秒时，如果继续等主接口上的下一次探测才验证备路，
// 两条路径可能在切换点同时不可用。登记请求不替代挑战和整帧回执。
#[cfg(any(win_d3d11, test))]
#[derive(Default)]
struct Renewal {
    warm_until: Option<std::time::Instant>,
    proof: Option<std::time::Instant>,
    sent: Option<std::time::Instant>,
}

#[cfg(any(win_d3d11, test))]
impl Renewal {
    // 主机在备用路径过期后仍会发出新的回程挑战。停止主动登记后，
    // 必须继续读取已经验证过的套接字，否则恢复时要等主路也断开。
    // 读取挑战不延长主机端的发送许可，仍须逐次确认。
    fn listening(&self, now: std::time::Instant) -> bool {
        self.proof.is_some() || self.warm_until.is_some_and(|end| now < end)
    }

    // 两个套接字共用发送序号。仅备路在收图时，挑战应答之后紧跟的
    // 主路整帧进度可能先到，导致主机按顺序检查时忽略刚才的应答。
    // 在同一批分片里让应答先行。进度保留到下个帧头，不阻塞收包和可靠 ACK。
    fn may_report(&self, now: std::time::Instant) -> bool {
        self.proof.is_none_or(|sent| {
            now.saturating_duration_since(sent) >= std::time::Duration::from_millis(12)
        })
    }

    // 与主机的备路有效期一致。首次往返完成前、路径失效后都不复制回执。
    fn copy_progress(&self, now: std::time::Instant) -> bool {
        self.proof.is_some_and(|sent| {
            now.saturating_duration_since(sent) < std::time::Duration::from_millis(700)
        }) && self.may_report(now)
    }

    fn due(&mut self, now: std::time::Instant) -> bool {
        use std::time::Duration;
        let Some(proof) = self.proof else {
            return false;
        };
        let elapsed = now.saturating_duration_since(proof);
        if elapsed < Duration::from_millis(160)
            || elapsed >= Duration::from_millis(1250)
            || self
                .sent
                .is_some_and(|at| now.saturating_duration_since(at) < Duration::from_millis(160))
        {
            return false;
        }
        self.sent = Some(now);
        true
    }
}

#[cfg(win_d3d11)]
pub mod client {
    use super::*;
    use crate::wire::{random, Datagram};
    use std::os::windows::io::AsRawSocket;
    use std::{
        net::UdpSocket,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetBestRoute, MIB_IPFORWARDROW, MIB_IPROUTE_TYPE_DIRECT,
    };
    use windows_sys::Win32::Networking::WinSock::{WSAPoll, POLLRDNORM, WSAPOLLFD};

    // 一帧约 16.67 ms，留出少量抖动余量。定时器和静默阈值要一致，
    // 避免等两次读超时后才开始往返验证，错过接收端的 35 ms 修复期限。
    const QUIET: Duration = Duration::from_millis(20);

    // 收包、补发和路径探测共用短超时。系统默认的粗粒度等待会让 10 ms
    // 的补发窗口延后到下一次刷新。只在协商了 Mac 媒体流的会话内申请。
    pub(crate) struct Timer(bool);
    #[link(name = "winmm")]
    extern "system" {
        fn timeBeginPeriod(ms: u32) -> u32;
        fn timeEndPeriod(ms: u32) -> u32;
    }
    impl Timer {
        pub(crate) fn new() -> Self {
            Self(unsafe { timeBeginPeriod(1) == 0 })
        }
    }
    impl Drop for Timer {
        fn drop(&mut self) {
            if self.0 {
                unsafe { timeEndPeriod(1) };
            }
        }
    }

    fn on_link(ip: Ipv4Addr, port: u16) -> Option<UdpSocket> {
        let get_src = UdpSocket::bind("0.0.0.0:0").ok()?;
        get_src.connect((ip, port)).ok()?;
        let IpAddr::V4(local) = get_src.local_addr().ok()?.ip() else {
            return None;
        };
        if !adjacent(local, ip) {
            return None;
        }
        let mut best = MIB_IPFORWARDROW::default();
        let dest = u32::from_ne_bytes(ip.octets());
        let src = u32::from_ne_bytes(local.octets());
        unsafe {
            if GetBestRoute(dest, src, &mut best) != 0
                || best.Anonymous1.ForwardType != MIB_IPROUTE_TYPE_DIRECT
                || best.dwForwardMask.to_ne_bytes() != [255, 255, 255, 0]
            {
                return None;
            }
        }
        UdpSocket::bind((local, 0)).ok()
    }

    struct Standby {
        socket: UdpSocket,
        dst: SocketAddr,
        last: Option<Instant>,
        echo: [u8; 12],
        attempts: u8,
        newest: u32,
        renewal: Renewal,
    }
    // 原套接字可能在 35 ms 修复期限后仍未恢复。
    // 验证期间同时等待两条路径。若应答前原路径已恢复正常视频，
    // 则优先沿用原路径。
    fn standby_ready(current: &UdpSocket, candidate: &UdpSocket) -> bool {
        let mut poll = [current, candidate].map(|s| WSAPOLLFD {
            fd: s.as_raw_socket() as usize,
            events: POLLRDNORM,
            revents: 0,
        });
        // 主机在发送下一帧之前处理探测，同时保持当前路径可读。
        let n = unsafe { WSAPoll(poll.as_mut_ptr(), 2, 19) };
        n > 0 && poll[0].revents & POLLRDNORM == 0 && poll[1].revents & POLLRDNORM != 0
    }
    #[derive(Default)]
    pub struct Alternate {
        attempted: bool,
        standby: Option<Standby>,
        primary: Option<(UdpSocket, SocketAddr, Instant)>,
        prefer_first: bool,
    }
    impl Alternate {
        // 主路径恢复后，主备两路可能同时传输同一个加密视频包。
        // 轮流读取两个套接字，按序号去重，
        // 每个包只交给上层一次。
        pub fn recv(
            &mut self,
            current: &UdpSocket,
            buf: &mut [u8],
        ) -> std::io::Result<(usize, SocketAddr)> {
            let (first, timeout) = if let Some((first, _, _)) = self.primary.as_ref() {
                (first, 60)
            } else if let Some(check) = self
                .standby
                .as_ref()
                .filter(|check| check.renewal.listening(Instant::now()))
            {
                (&check.socket, QUIET.as_millis() as i32)
            } else {
                return current.recv_from(buf);
            };
            let mut poll = [current, first].map(|s| WSAPOLLFD {
                fd: s.as_raw_socket() as usize,
                events: POLLRDNORM,
                revents: 0,
            });
            let n = unsafe { WSAPoll(poll.as_mut_ptr(), 2, timeout) };
            if n < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let [a, b] = poll.map(|fd| fd.revents & POLLRDNORM != 0);
            if b && (!a || self.prefer_first) {
                self.prefer_first = false;
                first.recv_from(buf)
            } else if a {
                self.prefer_first = true;
                current.recv_from(buf)
            } else {
                Err(std::io::ErrorKind::WouldBlock.into())
            }
        }
        pub fn answer(&mut self, from: SocketAddr, tx: &mut Datagram, data: &[u8]) {
            if data.len() != 8 {
                return;
            }
            if let Some((s, addr, _)) = &self.primary {
                if *addr == from {
                    let _ = tx.transmit(s, from, 0, REJOIN, data);
                }
            } else if let Some(check) = &mut self.standby {
                if from == check.dst && tx.transmit(&check.socket, from, 0, REJOIN, data).is_ok() {
                    #[cfg(win_view_bench)]
                    eprintln!(
                        "rx_path reply=1 latest_main={} since_us={}",
                        check.newest,
                        check.renewal.proof.map_or(0, |t| t.elapsed().as_micros())
                    );
                    check.renewal.proof = Some(Instant::now());
                }
            }
        }
        // 主路径不变。只在主机发来认证地址提示且路由为本地直连时，
        // 向同一媒体端口登记备用地址。登记本身不授权发送画面。
        pub fn offer(
            &mut self,
            current: &UdpSocket,
            addr: SocketAddr,
            from: SocketAddr,
            hint: &[u8],
            tx: &mut Datagram,
        ) -> Option<()> {
            let ip = candidate(from, addr, hint)?;
            if !self.attempted {
                self.attempted = true;
                self.prepare(current, ip, addr.port())?;
            }
            let check = self.standby.as_mut()?;
            if check.dst == SocketAddr::new(ip.into(), addr.port()) && check.renewal.proof.is_none()
            {
                // 载荷非空，未实现该扩展的主机将其忽略，不会将它当作普通探测。
                tx.transmit(&check.socket, check.dst, 0, RESERVE, &[1])
                    .ok()?;
                check.renewal.warm_until = Some(Instant::now() + Duration::from_millis(450));
            }
            Some(())
        }
        fn prepare(&mut self, current: &UdpSocket, ip: Ipv4Addr, port: u16) -> Option<()> {
            let dst = SocketAddr::new(ip.into(), port);
            let sock = on_link(ip, port)?;
            crate::session::video_receive_buffer(&sock);
            sock.set_nonblocking(true).ok()?;
            current.set_read_timeout(Some(QUIET)).ok()?;
            self.standby = Some(Standby {
                socket: sock,
                dst,
                last: None,
                echo: [0; 12],
                attempts: 0,
                newest: 0,
                renewal: Renewal::default(),
            });
            Some(())
        }
        // 由 UDP 收包线程在视频帧首包或现有超时处调用，不单开定时线程，
        // 不在静态桌面上额外唤醒。旧服务端从未完成过验证，不会反复登记。
        pub fn renew(&mut self, tx: &mut Datagram) {
            if let Some(check) = &mut self.standby {
                if check.renewal.due(Instant::now()) {
                    let _result = tx.transmit(&check.socket, check.dst, 0, RESERVE, &[1]);
                    #[cfg(win_view_bench)]
                    eprintln!(
                        "rx_path reserve={} latest_main={} since_us={}",
                        _result.is_ok() as u8,
                        check.newest,
                        check.renewal.proof.map_or(0, |t| t.elapsed().as_micros())
                    );
                }
            }
        }
        pub fn may_report(&self) -> bool {
            self.standby
                .as_ref()
                .is_none_or(|check| check.renewal.may_report(Instant::now()))
        }
        // 视频仍能双路到达时，主路回程可能和可靠 ACK 一起停顿。
        // 先发备路副本，再分配主路序号。未支持备路回执的旧主机即使
        // 先读到副本，也不会因序号检查而忽略随后的主路回执。
        pub fn copy_progress(&self, tx: &mut Datagram, data: &[u8; 4]) {
            if let Some(check) = &self.standby {
                if check.renewal.copy_progress(Instant::now()) {
                    let _ = tx.transmit(&check.socket, check.dst, 0, RECEIVED, data);
                }
            }
        }
        pub fn quiet(
            &mut self,
            current: &mut UdpSocket,
            addr: &mut SocketAddr,
            tx: &mut Datagram,
            rx: &mut Datagram,
        ) -> Option<()> {
            let check = self.standby.as_mut()?;
            let last = check.last?;
            if check.newest == 0
                || last.elapsed() < QUIET
                || check
                    .renewal
                    .proof
                    .is_some_and(|at| at.elapsed() < Duration::from_millis(700))
            {
                return None;
            }
            let mut buf = [0; 1280];
            if check.attempts == 0 {
                #[cfg(win_view_bench)]
                eprintln!(
                    "rx_check last_id={} quiet_us={}",
                    check.newest,
                    last.elapsed().as_micros()
                );
                check.echo = random().ok()?;
                check.echo[8..].copy_from_slice(&check.newest.to_be_bytes());
            }
            if check.attempts < 3 {
                check.attempts += 1;
                let _ = tx.transmit(&check.socket, check.dst, 0, CHECK, &check.echo);
                if !standby_ready(current, &check.socket) {
                    return None;
                }
            }
            let (size, source) = check.socket.recv_from(&mut buf).ok()?;
            if source != check.dst
                || rx.open(&mut buf[..size]) != Some((0, REPLY, check.echo.as_slice()))
            {
                return None;
            }
            check.socket.set_nonblocking(false).ok()?;
            check
                .socket
                .set_read_timeout(Some(Duration::from_millis(80)))
                .ok()?;
            let backup = self.standby.take()?;
            let old = std::mem::replace(current, backup.socket);
            self.primary = Some((old, *addr, Instant::now()));
            *addr = backup.dst;
            eprintln!(
                "media_path udp=ipv4 reason=lan_recovery last_id={}",
                backup.newest
            );
            Some(())
        }
        pub fn heard(&mut self, id: u32) {
            if let Some((_, _, last)) = &mut self.primary {
                *last = Instant::now();
            }
            if id != 0 {
                if let Some(check) = &mut self.standby {
                    check.newest = check.newest.max(id);
                    check.attempts = 0;
                    check.last = Some(Instant::now());
                }
            }
        }
        pub fn expired(&mut self, current: &mut UdpSocket, addr: &mut SocketAddr) -> bool {
            if self
                .primary
                .as_ref()
                .is_none_or(|(_, _, last)| last.elapsed() < Duration::from_millis(1250))
            {
                return false;
            }
            let (original, peer, _) = self.primary.take().unwrap();
            let previous = *addr;
            *current = original;
            let _ = current.set_read_timeout(Some(Duration::from_millis(80)));
            *addr = peer;
            // 退回原接口后，Mac 不会一直重发备用地址。只重新检查刚用过的
            // 直连地址，换新套接字，并等待原路径上出现新画面后再独立验证。
            // 路由改变或验证失败时仍使用原接口。
            self.prefer_first = false;
            if let IpAddr::V4(ip) = previous.ip() {
                let _ = self.prepare(current, ip, previous.port());
            }
            eprintln!(
                "media_path udp=primary reason=lan_timeout standby={}",
                self.standby.is_some()
            );
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reserve_reply_only_defers_immediate_progress() {
        use std::time::{Duration, Instant};
        let mut r = Renewal::default();
        let now = Instant::now();
        assert!(r.may_report(now));
        r.proof = Some(now);
        assert!(!r.may_report(now));
        assert!(!r.may_report(now + Duration::from_millis(10)));
        assert!(r.may_report(now + Duration::from_millis(12)));
        assert!(r.may_report(now + Duration::from_millis(17)));
    }
    #[test]
    fn feedback_copies_only_use_recent_answered_paths() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let mut r = Renewal {
            warm_until: Some(ms(450)),
            ..Default::default()
        };
        assert!(!r.copy_progress(ms(10)));
        r.proof = Some(start);
        assert!(!r.copy_progress(ms(11)));
        assert!(r.copy_progress(ms(12)));
        assert!(r.copy_progress(ms(699)));
        assert!(!r.copy_progress(ms(700)));
        assert!(r.listening(ms(700)));
        r.proof = Some(ms(950));
        assert!(!r.copy_progress(ms(953)));
        assert!(r.copy_progress(ms(966)));
    }
    #[test]
    fn standby_reregistration_is_independent_bounded_and_expires() {
        let mut renewal = Renewal::default();
        let start = std::time::Instant::now();
        let at = |ms| start + std::time::Duration::from_millis(ms);
        assert!(!renewal.due(start));
        assert!(!renewal.listening(start));
        renewal.warm_until = Some(at(450));
        assert!(renewal.listening(at(449)));
        assert!(!renewal.listening(at(450)));
        renewal.proof = Some(start);
        assert!(!renewal.due(at(159)));
        assert!(renewal.due(at(160)));
        assert!(!renewal.due(at(161)));
        assert!(renewal.due(at(320)));
        renewal.proof = Some(at(360));
        assert!(!renewal.due(at(480)));
        assert!(renewal.due(at(520)));
        assert!(!renewal.due(at(1610)));
        assert!(renewal.listening(at(2100)));
        renewal.proof = Some(at(2100));
        assert!(renewal.due(at(2260)));
    }
    #[test]
    fn replay_grace_only_covers_pending_recent_frames_once() {
        use std::time::{Duration, Instant};
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        assert!(!awaiting_replay(t, None, ms(36)));
        assert!(awaiting_replay(t, Some(ms(34)), ms(36)));
        assert!(awaiting_replay(t, Some(ms(34)), ms(67)));
        assert!(!awaiting_replay(t, Some(ms(34)), ms(68)));
        assert!(!awaiting_replay(t, Some(ms(35)), ms(36)));
        assert!(!awaiting_replay(ms(32), Some(ms(31)), ms(36)));
    }
    #[test]
    fn old_route_must_answer_a_fresh_challenge_and_expires_separately() {
        use std::time::{Duration, Instant};
        let t = Instant::now();
        let peer: SocketAddr = "[fd00::1]:6000".parse().unwrap();
        let other: SocketAddr = "[fd00::1]:6001".parse().unwrap();
        for unfit in [
            None,
            Some("[::1]:6000".parse().unwrap()),
            Some("192.168.1.4:6000".parse().unwrap()),
        ] {
            assert_eq!(ReturnPath::from_primary(unfit).query([0; 8], t), None);
        }
        let mut path = ReturnPath::from_primary(Some(peer));
        assert!(path.active(t).is_none());
        assert_eq!(path.query([1; 8], t), Some(peer));
        assert!(!path.confirm(other, &[1; 8], t));
        assert!(!path.confirm(peer, &[2; 8], t));
        assert!(path.active(t).is_none());
        let later = t + Duration::from_millis(101);
        assert!(!path.confirm(peer, &[1; 8], later));
        path.query([3; 8], later);
        assert!(path.confirm(peer, &[3; 8], later));
        assert!(!path.confirm(peer, &[3; 8], later));
        assert_eq!(path.active(later + Duration::from_millis(699)), Some(peer));
        assert_eq!(path.active(later + Duration::from_millis(700)), None);
    }
    #[test]
    fn standby_requires_both_an_approved_peer_and_a_fresh_return_challenge() {
        let mut path = ReturnPath::default();
        let first = "[fd00::42]:5001".parse().unwrap();
        let other = "[::ffff:192.168.1.2]:6001".parse().unwrap();
        let t = std::time::Instant::now();
        assert!(!path.reserve(other, None));
        assert!(!path.reserve(other, Some("[2001:db8::42]:5001".parse().unwrap())));
        assert!(!path.reserve("127.0.0.1:5002".parse().unwrap(), Some(first)));
        assert!(path.reserve(other, Some(first)));
        assert!(!path.reserve("192.168.1.2:6002".parse().unwrap(), Some(first)));
        assert_eq!(path.active(t), None);
        assert!(!path.confirm(other, &[3; 8], t));
        assert_eq!(path.query([3; 8], t), Some(other));
        assert!(!path.confirm(first, &[3; 8], t));
        assert!(path.confirm(other, &[3; 8], t));
        assert_eq!(path.active(t), Some(other));
    }

    #[test]
    fn slower_pacing_neither_drops_a_proven_path_nor_extends_its_proof() {
        let t = std::time::Instant::now();
        let ms = |n| t + std::time::Duration::from_millis(n);
        let peer = "[fd00::a]:6000".parse().unwrap();
        let mut path = ReturnPath::from_primary(Some(peer));
        assert_eq!(path.mirror(t, true, 64 * 1024), None);
        path.query([1; 8], t);
        assert!(path.confirm(peer, &[1; 8], t));
        assert_eq!(path.mirror(t, false, 64 * 1024), None);
        assert_eq!(path.mirror(t, true, 64 * 1024), Some(peer));
        path.query([2; 8], ms(500));
        assert!(path.confirm(peer, &[2; 8], ms(500)));
        assert_eq!(path.mirror(ms(699), false, 64 * 1024), Some(peer));
        assert_eq!(path.mirror(ms(700), false, 64 * 1024), None);
        assert_eq!(path.mirror(ms(1150), true, 64 * 1024), Some(peer));
        assert_eq!(path.mirror(ms(1200), false, 64 * 1024), None);
        assert_eq!(path.mirror(ms(1200), true, 64 * 1024), None);
    }

    #[test]
    fn small_frames_cover_an_idle_desktop_without_requalifying_large_frames() {
        use crate::parity::SUBSTANTIAL_BYTES;
        let peer = "192.168.8.4:5012".parse().unwrap();
        let primary = "[fd00::a]:6000".parse().unwrap();
        let mut path = ReturnPath::default();
        assert!(path.reserve(peer, Some(primary)));
        let t = std::time::Instant::now();
        let ms = |n| t + std::time::Duration::from_millis(n);
        let small = SUBSTANTIAL_BYTES - 1;
        assert_eq!(path.mirror(t, true, small), None);
        path.query([1; 8], t);
        assert!(path.confirm(peer, &[1; 8], t));
        assert_eq!(path.mirror(t, false, small), None);
        assert_eq!(path.mirror(t, true, SUBSTANTIAL_BYTES), Some(peer));
        for i in 1..=8u8 {
            let now = ms(u64::from(i) * 500);
            path.query([i; 8], now);
            assert!(path.confirm(peer, &[i; 8], now));
            assert_eq!(path.mirror(now, false, small), Some(peer));
            if i > 1 {
                assert_eq!(path.mirror(now, false, SUBSTANTIAL_BYTES), None);
            }
        }
        assert_eq!(path.mirror(ms(4699), false, 512), Some(peer));
        assert_eq!(path.mirror(ms(4700), false, 512), None);
        assert_eq!(path.mirror(ms(4700), true, 512), None);
        assert_eq!(path.mirror(ms(4700), false, SUBSTANTIAL_BYTES), None);
    }

    #[test]
    fn route_is_bound_to_original_ip_port_and_private_subnet() {
        let peer: SocketAddr = "[fd00::a]:6000".parse().unwrap();
        let IpAddr::V6(ip) = peer.ip() else {
            unreachable!()
        };
        let mut hint = ip.octets().to_vec();
        hint.extend_from_slice(&[192, 168, 1, 2]);
        let alt = candidate(peer, peer, &hint).unwrap();
        assert!(adjacent(alt, Ipv4Addr::new(192, 168, 1, 3)));
        for local in [
            [192, 168, 1, 2],
            [192, 168, 2, 3],
            [192, 168, 1, 255],
            [192, 168, 1, 0],
        ] {
            assert!(!adjacent(alt, local.into()));
        }
        assert!(candidate("[fd00::a]:6001".parse().unwrap(), peer, &hint).is_none());
        assert!(candidate(peer, peer, &hint[..19]).is_none());
        hint[15] ^= 1;
        assert!(candidate(peer, peer, &hint).is_none());
        hint[15] ^= 1;
        for dst in [
            [127, 0, 0, 1],
            [8, 8, 8, 8],
            [169, 254, 1, 1],
            [192, 168, 1, 255],
        ] {
            hint[16..].copy_from_slice(&dst);
            assert!(candidate(peer, peer, &hint).is_none());
        }
    }
}

#[cfg(target_os = "macos")]
pub mod host {
    use super::*;
    use std::{ffi::CStr, net::UdpSocket, ptr};

    // 只公布系统为当前 ULA 对端选择的同一物理接口的一个私网地址。
    // 排除隧道和其他网卡。
    fn address(peer: SocketAddr) -> Option<[u8; 20]> {
        let IpAddr::V6(remote) = peer.ip() else {
            return None;
        };
        if !remote.is_unique_local() || !crate::direct::allows_media(peer.ip()) {
            return None;
        }
        let route = UdpSocket::bind("[::]:0").ok()?;
        route.connect(peer).ok()?;
        let IpAddr::V6(ip) = route.local_addr().ok()?.ip() else {
            return None;
        };
        if !ip.is_unique_local() {
            return None;
        }
        let mut root = ptr::null_mut();
        let mut iface = None;
        let mut v4 = Vec::new();
        // 接口列表和名称在下方调用 freeifaddrs 之前保持有效。
        unsafe {
            if libc::getifaddrs(&mut root) != 0 {
                return None;
            }
            let mut p = root;
            while let Some(row) = p.as_ref() {
                p = row.ifa_next;
                if row.ifa_name.is_null() || row.ifa_addr.is_null() {
                    continue;
                }
                let name = CStr::from_ptr(row.ifa_name).to_bytes();
                if !name.starts_with(b"en") {
                    continue;
                }
                match (*row.ifa_addr).sa_family as i32 {
                    libc::AF_INET6
                        if (*row.ifa_addr.cast::<libc::sockaddr_in6>())
                            .sin6_addr
                            .s6_addr
                            == ip.octets() =>
                    {
                        iface = Some(name.to_vec());
                    }
                    libc::AF_INET if !row.ifa_netmask.is_null() => {
                        let mask = (*row.ifa_netmask.cast::<libc::sockaddr_in>())
                            .sin_addr
                            .s_addr;
                        let addr = (*row.ifa_addr.cast::<libc::sockaddr_in>()).sin_addr.s_addr;
                        let local = Ipv4Addr::from(addr.to_ne_bytes());
                        if mask.to_ne_bytes() == [255, 255, 255, 0] && private(local) {
                            v4.push((name.to_vec(), local));
                        }
                    }
                    _ => (),
                }
            }
            libc::freeifaddrs(root);
        }
        let iface = iface?;
        let (_, ipv4) = v4.into_iter().find(|(name, _)| *name == iface)?;
        let mut hint = [0; 20];
        hint[..16].copy_from_slice(&ip.octets());
        hint[16..].copy_from_slice(&ipv4.octets());
        Some(hint)
    }

    #[derive(Default)]
    pub struct Alternate {
        hint: Option<[u8; 20]>,
        remaining: u8,
        initialized: bool,
        pub checked: Option<(SocketAddr, std::time::Instant)>,
        pub replay: bool,
        pub echo: Option<([u8; 8], std::time::Instant)>,
    }
    impl Alternate {
        pub fn offer(&mut self, peer: SocketAddr) -> Option<[u8; 20]> {
            if !self.initialized {
                self.initialized = true;
                self.hint = address(peer);
                self.remaining = 4;
            }
            if !peer.is_ipv6() || self.remaining == 0 {
                return None;
            }
            self.remaining -= 1;
            self.hint
        }
        pub fn may_reply(&self, peer: SocketAddr) -> bool {
            let Some(hint) = self.hint else { return false };
            let IpAddr::V4(ip) = peer.ip().to_canonical() else {
                return false;
            };
            let local = Ipv4Addr::new(hint[16], hint[17], hint[18], hint[19]);
            adjacent(local, ip) && crate::direct::allows_media(peer.ip())
        }
    }
}
