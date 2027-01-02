// SPDX-License-Identifier: GPL-3.0-or-later
//! macOS 上双路发送大画面时，一次提交一组已加密的数据报。
//! 与逐包发送共用原有分片、序号和节奏。两个接口各发送同一份密文。
use super::{Copies, Datagram, CHUNK};
use std::{
    io,
    mem::{self, size_of},
    net::{SocketAddr, UdpSocket},
    os::fd::AsRawFd,
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
};

const MAX: usize = 8;

// Darwin 的 msghdr_x 在 msghdr 尾部附加一个 size_t。
// 只在运行时查找可选符号。没有接口或内核不接受目的地址时逐包发送。
#[repr(C)]
struct Message {
    header: libc::msghdr,
    data_len: usize,
}
type SendMany = unsafe extern "C" fn(i32, *const Message, u32, i32) -> isize;

fn api() -> Option<SendMany> {
    static API: OnceLock<Option<SendMany>> = OnceLock::new();
    *API.get_or_init(|| unsafe {
        let p = libc::dlsym(libc::RTLD_DEFAULT, c"sendmsg_x".as_ptr());
        // 系统库在整个进程生命周期内保持加载。
        (!p.is_null()).then(|| mem::transmute::<*mut libc::c_void, SendMany>(p))
    })
}

// 目的地址都是本轮已经验证过的套接字地址。保留 IPv6 的接口编号。
fn address(peer: SocketAddr) -> (libc::sockaddr_storage, u8) {
    // 存储区的对齐和容量覆盖两种 sockaddr。先清空填充及保留字段。
    unsafe {
        let mut raw = mem::zeroed::<libc::sockaddr_storage>();
        let p = &mut raw as *mut libc::sockaddr_storage;
        let len = match peer {
            SocketAddr::V4(v4) => {
                let a = &mut *p.cast::<libc::sockaddr_in>();
                a.sin_len = size_of::<libc::sockaddr_in>() as u8;
                a.sin_family = libc::AF_INET as u8;
                a.sin_port = v4.port().to_be();
                a.sin_addr.s_addr = u32::from_ne_bytes(v4.ip().octets());
                a.sin_len
            }
            SocketAddr::V6(v6) => {
                let a = &mut *p.cast::<libc::sockaddr_in6>();
                a.sin6_len = size_of::<libc::sockaddr_in6>() as u8;
                a.sin6_family = libc::AF_INET6 as u8;
                a.sin6_port = v6.port().to_be();
                a.sin6_addr.s6_addr = v6.ip().octets();
                a.sin6_scope_id = v6.scope_id();
                a.sin6_flowinfo = v6.flowinfo().to_be();
                a.sin6_len
            }
        };
        (raw, len)
    }
}

struct Batch {
    packets: [[u8; 1280]; MAX],
    lengths: [usize; MAX],
    count: usize,
}

impl Batch {
    fn emit(
        &mut self,
        socket: &UdpSocket,
        peer: SocketAddr,
        partial: &mut usize,
    ) -> io::Result<usize> {
        static UNSUPPORTED: AtomicBool = AtomicBool::new(false);
        let mut sent = 0;
        if self.count > 1 && !UNSUPPORTED.load(Ordering::Relaxed) {
            if let Some(send) = api() {
                let (mut addr, len) = address(peer);
                // 消息、地址、iovec 和密文均由当前栈帧持有，只借给本次同步调用。
                let n = unsafe {
                    let mut iov = mem::zeroed::<[libc::iovec; MAX]>();
                    let mut msgs = mem::zeroed::<[Message; MAX]>();
                    for (i, (v, m)) in iov.iter_mut().zip(&mut msgs).take(self.count).enumerate() {
                        v.iov_base = self.packets[i].as_mut_ptr().cast();
                        v.iov_len = self.lengths[i];
                        m.header.msg_name = (&mut addr as *mut libc::sockaddr_storage).cast();
                        m.header.msg_namelen = len.into();
                        m.header.msg_iov = v;
                        m.header.msg_iovlen = 1;
                    }
                    send(
                        socket.as_raw_fd(),
                        msgs.as_ptr(),
                        self.count as u32,
                        libc::MSG_DONTWAIT,
                    )
                };
                if n < 0 {
                    // 临时缓冲区不足只影响这一批，不永久关闭加速。
                    if matches!(
                        io::Error::last_os_error().raw_os_error(),
                        Some(libc::ENOSYS | libc::ENOTSUP | libc::EINVAL | libc::EDESTADDRREQ)
                    ) {
                        UNSUPPORTED.store(true, Ordering::Relaxed);
                    }
                } else {
                    sent = (n as usize).min(self.count);
                }
            }
        }
        self.finish(socket, peer, sent, partial)
    }

    // 系统可能只接受前几个包，剩下的沿用原密文，避免重复发送已成功的前缀。
    fn finish(
        &self,
        socket: &UdpSocket,
        peer: SocketAddr,
        sent: usize,
        partial: &mut usize,
    ) -> io::Result<usize> {
        for i in sent..self.count {
            if let Err(e) = socket.send_to(&self.packets[i][..self.lengths[i]], peer) {
                *partial += self.lengths[..i].iter().sum::<usize>();
                return Err(e);
            }
        }
        Ok(self.lengths[..self.count].iter().sum())
    }
}

impl Datagram {
    pub(crate) fn mirrored_batch(
        &mut self,
        primary: (&UdpSocket, SocketAddr),
        backup: (&UdpSocket, SocketAddr),
        id: u32,
        first: u16,
        data: &[u8],
    ) -> Copies {
        let mut batch = Batch {
            packets: [[0; 1280]; MAX],
            lengths: [0; MAX],
            count: data.len().div_ceil(CHUNK),
        };
        assert!((1..=MAX).contains(&batch.count));
        for (i, chunk) in data.chunks(CHUNK).enumerate() {
            batch.lengths[i] = self.seal(id, first + i as u16, chunk, &mut batch.packets[i]);
        }
        let mut partial = 0;
        Copies {
            primary: batch.emit(primary.0, primary.1, &mut partial),
            backup: batch.emit(backup.0, backup.1, &mut partial),
            partial,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn dual_batch_preserves_datagram_order_short_tail_and_byte_count() {
        let pair = |a: &str| {
            let tx = UdpSocket::bind(a).unwrap();
            let rx = UdpSocket::bind(a).unwrap();
            rx.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            (tx, rx)
        };
        let (ta, a) = pair("127.0.0.1:0");
        let (tb, b) = pair("[::1]:0");
        let key = [8; 32];
        let mut tx = Datagram::new(&key, 1);
        let mut rx = Datagram::new(&key, 1);
        let bytes: Vec<_> = (0..(CHUNK * 7 + 37)).map(|x| x as u8).collect();
        let n = tx.mirrored_batch(
            (&ta, a.local_addr().unwrap()),
            (&tb, b.local_addr().unwrap()),
            5,
            16,
            &bytes,
        );
        assert!(n.covered());
        assert_eq!(
            n.bytes(),
            2 * (bytes.len() + 8 * super::super::DATAGRAM_OVERHEAD)
        );
        for (i, part) in bytes.chunks(CHUNK).enumerate() {
            let mut first = [0; 1280];
            let mut other = [0; 1280];
            let n = a.recv(&mut first).unwrap();
            let m = b.recv(&mut other).unwrap();
            assert_eq!(first[..n], other[..m]);
            assert_eq!(rx.open(&mut first[..n]), Some((5, 16 + i as u16, part)));
            assert!(rx.open(&mut other[..m]).is_none());
        }
    }

    #[test]
    fn failed_primary_batch_still_delivers_every_packet_on_the_backup() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        rx.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let good = (&socket, rx.local_addr().unwrap());
        let bad = (&socket, "[::1]:9".parse().unwrap());
        let mut tx = Datagram::new(&[7; 32], 1);
        let mut reader = Datagram::new(&[7; 32], 1);
        let bytes = [0x34; CHUNK * 2 + 19];
        let sent = tx.mirrored_batch(bad, good, 12, 8, &bytes);
        assert!(sent.primary.is_err() && sent.backup.is_ok() && sent.covered());
        assert_eq!(
            sent.bytes(),
            bytes.len() + 3 * super::super::DATAGRAM_OVERHEAD
        );
        for (i, part) in bytes.chunks(CHUNK).enumerate() {
            let mut b = [0; 1280];
            let n = rx.recv(&mut b).unwrap();
            assert_eq!(reader.open(&mut b[..n]), Some((12, 8 + i as u16, part)));
        }
        let neither = tx.mirrored_batch(bad, bad, 13, 8, &bytes);
        assert!(!neither.covered());
        assert_eq!(neither.bytes(), 0);
    }

    #[test]
    fn partial_send_only_retries_the_remaining_suffix() {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        receiver
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut batch = Batch {
            packets: [[0; 1280]; MAX],
            lengths: [1; MAX],
            count: 3,
        };
        batch.packets[1][0] = 1;
        batch.packets[2][0] = 2;
        let dst = receiver.local_addr().unwrap();
        let mut partial = 0;
        assert_eq!(batch.finish(&tx, dst, 1, &mut partial).unwrap(), 3);
        let mut b = [0; 1];
        for id in [1, 2] {
            assert_eq!(receiver.recv(&mut b).unwrap(), 1);
            assert_eq!(b[0], id);
        }
        assert_eq!(batch.finish(&tx, dst, 3, &mut partial).unwrap(), 3);
        assert_eq!(partial, 0);
        assert!(batch
            .finish(&tx, "[::1]:9".parse().unwrap(), 2, &mut partial)
            .is_err());
        assert_eq!(partial, 2);
        receiver.set_nonblocking(true).unwrap();
        assert_eq!(
            receiver.recv(&mut b).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }
}
