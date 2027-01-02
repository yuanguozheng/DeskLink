// SPDX-License-Identifier: GPL-3.0-or-later
use super::platform;
use crate::wire::be32;
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::HWND,
    System::DataExchange::{
        AddClipboardFormatListener, GetClipboardSequenceNumber, RemoveClipboardFormatListener,
    },
    UI::WindowsAndMessaging::*,
};

// 仅在开启同步时监听剪贴板。通知注册失败或剪贴板被占用时，
// 复用界面定时器检查序号，避免反复读取文本。
pub(super) struct Watch {
    sequence: u32,
    enabled: bool,
    last: Option<String>,
    hwnd: HWND,
    listening: bool,
    revision: u32,
    checked: Instant,
    pending: Option<(Instant, String)>,
}
impl Watch {
    pub fn new(hwnd: HWND, enabled: bool) -> Self {
        let mut watch = Self {
            hwnd,
            listening: false,
            revision: 0,
            checked: Instant::now(),
            enabled: false,
            sequence: 0,
            last: None,
            pending: None,
        };
        watch.reset(enabled);
        watch
    }
    pub fn reset(&mut self, enabled: bool) {
        self.pending = None;
        self.sequence = 0;
        self.enabled = enabled;
        unsafe {
            if enabled && !self.listening {
                self.listening = AddClipboardFormatListener(self.hwnd) != 0;
            } else if !enabled && self.listening {
                RemoveClipboardFormatListener(self.hwnd);
                self.listening = false;
            }
            self.revision = if enabled {
                GetClipboardSequenceNumber()
            } else {
                0
            };
        }
        self.checked = Instant::now();
        self.last = enabled.then(platform::clipboard).flatten();
    }
    pub fn receive(&mut self, auto: bool, packet: &[u8]) {
        let data = if auto {
            // 本机内容已更新时，丢弃延迟到达的远端写入。
            if !self.enabled || packet.len() < 5 || be32(packet) != self.sequence {
                return;
            }
            &packet[4..]
        } else {
            packet
        };
        let Some(bytes) = data.strip_prefix(b"T") else {
            return;
        };
        if let Ok(t) = std::str::from_utf8(bytes) {
            self.pending = None;
            self.apply(auto, Instant::now(), t.to_owned());
        }
    }

    fn apply(&mut self, auto: bool, since: Instant, text: String) {
        let guard = auto.then_some((self.revision, &self.last));
        match platform::write_clipboard(self.hwnd, &text, guard) {
            platform::ClipWrite::Written(revision) if self.enabled => {
                self.revision = revision;
                self.last = Some(text);
                self.checked = Instant::now();
            }
            // Mac 对同一次变化只发送一次。只保留最新的待写内容，
            // 在定时器或按键到来时重试，以免阻塞界面。
            platform::ClipWrite::Busy if auto => self.pending = Some((since, text)),
            _ => (),
        }
    }

    pub fn outgoing(&mut self, msg: u32) -> Option<Vec<u8>> {
        if !self.enabled {
            return None;
        }
        if !matches!(
            msg,
            WM_CLIPBOARDUPDATE | WM_TIMER | WM_SETFOCUS | WM_KEYDOWN | WM_SYSKEYDOWN
        ) {
            return None;
        }
        if let Some((since, text)) = self.pending.take() {
            if since.elapsed() < Duration::from_millis(300) {
                self.apply(true, since, text);
            }
        }
        let revision = unsafe { GetClipboardSequenceNumber() };
        if self.revision == revision
            && (revision != 0 || self.checked.elapsed() < Duration::from_millis(180))
        {
            return None;
        }
        let text = platform::try_clipboard().ok()?;
        // 读写之间，其他应用可能刚好释放剪贴板。
        // 本机序号一旦变化就撤销待写内容，避免覆盖用户刚复制的数据。
        if self.revision != revision || self.last != text {
            self.pending = None;
        }
        self.revision = revision;
        self.checked = Instant::now();
        if text == self.last {
            return None;
        }
        self.last = text;
        let text = self.last.as_ref()?;
        self.sequence = self.sequence.wrapping_add(1);
        let mut data = Vec::with_capacity(5 + text.len());
        data.extend_from_slice(&self.sequence.to_be_bytes());
        data.push(b'T');
        data.extend_from_slice(text.as_bytes());
        Some(data)
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        if self.listening {
            unsafe {
                RemoveClipboardFormatListener(self.hwnd);
            }
        }
    }
}

#[test]
#[ignore = "uses the clipboard on an isolated Win32 desktop"]
fn clipboard_revision_waits_for_busy_owner() {
    use std::{
        ptr::{null, null_mut},
        thread,
    };
    use windows_sys::w;
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, OpenClipboard};
    unsafe {
        let hwnd = CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        assert!(!hwnd.is_null());
        assert!(platform::set_clip("baseline"));
        let mut watch = Watch::new(hwnd, true);
        assert_eq!(watch.last.as_deref(), Some("baseline"));
        assert!(watch.listening);
        assert_eq!(watch.outgoing(WM_TIMER), None);
        assert!(platform::set_clip("second"));
        let busy = |f: &mut dyn FnMut()| {
            let (ready, wait) = std::sync::mpsc::sync_channel(1);
            let (release, held) = std::sync::mpsc::sync_channel(1);
            let owner = thread::spawn(move || {
                let other = CreateWindowExW(
                    0,
                    w!("STATIC"),
                    null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    null_mut(),
                    null_mut(),
                    null(),
                );
                assert!(!other.is_null());
                assert_ne!(OpenClipboard(other), 0);
                ready.send(()).unwrap();
                let _ = held.recv_timeout(Duration::from_secs(2));
                CloseClipboard();
                DestroyWindow(other);
            });
            wait.recv_timeout(Duration::from_secs(2)).unwrap();
            f();
            release.send(()).unwrap();
            owner.join().unwrap();
        };
        let old = watch.revision;
        busy(&mut || {
            assert!(platform::try_clipboard().is_err());
            assert_eq!(watch.outgoing(WM_CLIPBOARDUPDATE), None);
            assert_eq!(watch.revision, old);
        });
        assert_eq!(
            watch.outgoing(WM_KEYDOWN),
            Some(b"\0\0\0\x01Tsecond".to_vec())
        );
        assert_eq!(watch.outgoing(WM_CLIPBOARDUPDATE), None);
        watch.receive(true, b"\0\0\0\0Tstale");
        assert_eq!(platform::clipboard().as_deref(), Some("second"));
        watch.receive(true, b"\0\0\0\x01Tfresh");
        assert_eq!(platform::clipboard().as_deref(), Some("fresh"));
        assert_eq!(watch.outgoing(WM_CLIPBOARDUPDATE), None);
        busy(&mut || {
            watch.receive(true, b"\0\0\0\x01Tdelayed");
            watch.receive(true, b"\0\0\0\x01Tlatest");
            assert!(watch.pending.is_some());
            assert_eq!(watch.outgoing(WM_TIMER), None);
        });
        assert_eq!(watch.outgoing(WM_TIMER), None);
        assert_eq!(platform::clipboard().as_deref(), Some("latest"));
        assert_eq!(watch.outgoing(WM_CLIPBOARDUPDATE), None);
        watch.receive(true, b"\0\0\0\x01Trapid");
        watch.receive(true, b"\0\0\0\x01Trapid second");
        assert_eq!(platform::clipboard().as_deref(), Some("rapid second"));
        assert_eq!(watch.outgoing(WM_CLIPBOARDUPDATE), None);
        busy(&mut || watch.receive(true, b"\0\0\0\x01Ttoo late"));
        assert!(platform::set_clip("new local"));
        assert_eq!(
            watch.outgoing(WM_KEYDOWN),
            Some(b"\0\0\0\x02Tnew local".to_vec())
        );
        assert_eq!(platform::clipboard().as_deref(), Some("new local"));
        busy(&mut || watch.receive(true, b"\0\0\0\x02Texpired"));
        watch.pending.as_mut().unwrap().0 -= Duration::from_millis(310);
        assert_eq!(watch.outgoing(WM_TIMER), None);
        assert!(watch.pending.is_none());
        assert_eq!(platform::clipboard().as_deref(), Some("new local"));
        busy(&mut || watch.receive(true, b"\0\0\0\x02Tcancelled"));
        watch.reset(false);
        assert!(watch.pending.is_none());
        watch.receive(true, b"\0\0\0\0Tdisabled");
        assert_eq!(platform::clipboard().as_deref(), Some("new local"));
        assert!(platform::set_clip("private"));
        assert_eq!(watch.outgoing(WM_KEYDOWN), None);
        watch.reset(true);
        assert_eq!(watch.outgoing(WM_KEYDOWN), None);
        watch.reset(false);
        assert!(!watch.listening);
        DestroyWindow(hwnd);
    }
}
