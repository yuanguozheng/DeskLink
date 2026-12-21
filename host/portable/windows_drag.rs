// Only expose OLE drag targets on the primary monitor's edges during a
// remote left-button gesture. Never accept the native drop or move a source.
use super::*;
use ::windows::{
    core::{implement, Ref},
    Win32::{
        Foundation::{HWND, POINTL},
        System::{
            Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL},
            Ole::*,
            SystemServices::MODIFIERKEYS_FLAGS,
        },
    },
};
use std::{
    ptr::null_mut,
    sync::atomic::{AtomicU64, Ordering},
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub fn destination([x, y]: [u16; 2]) -> Result<PathBuf> {
    let (w, h) = platform::size();
    let pixel = |v: u16, n: u16| ((v as u32 * n.saturating_sub(1) as u32 + 32767) / 65535) as i32;
    unsafe {
        let hit = WindowFromPoint(windows_sys::Win32::Foundation::POINT {
            x: pixel(x, w),
            y: pixel(y, h),
        });
        crate::windows::drag::destination(hit)
    }
}

#[implement(IDropTarget)]
struct Edge {
    active: Arc<AtomicU64>,
    tx: SyncSender<(u64, Vec<PathBuf>)>,
}
impl IDropTarget_Impl for Edge_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows_core::Result<()> {
        unsafe {
            *effect = DROPEFFECT_NONE;
            let id = self.active.load(Ordering::Acquire);
            if id == 0 {
                return Ok(());
            }
            let format = FORMATETC {
                cfFormat: CF_HDROP.0,
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
                ..Default::default()
            };
            if let Ok(mut medium) = data.ok()?.GetData(&format) {
                if medium.tymed == TYMED_HGLOBAL.0 as u32 {
                    if let Ok(paths) = crate::windows::drop_paths(medium.u.hGlobal.0) {
                        let _ = self.tx.try_send((id, paths));
                    }
                }
                ReleaseStgMedium(&mut medium);
            }
        }
        Ok(())
    }
    fn DragOver(
        &self,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows_core::Result<()> {
        unsafe {
            *effect = DROPEFFECT_NONE;
        }
        Ok(())
    }
    fn DragLeave(&self) -> windows_core::Result<()> {
        Ok(())
    }
    fn Drop(
        &self,
        _: Ref<IDataObject>,
        flags: MODIFIERKEYS_FLAGS,
        p: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows_core::Result<()> {
        self.DragOver(flags, p, effect)
    }
}
struct Edges(Vec<HWND>);
impl Drop for Edges {
    fn drop(&mut self) {
        unsafe {
            for h in self.0.drain(..) {
                let _ = RevokeDragDrop(h);
                DestroyWindow(h.0);
            }
            OleUninitialize();
        }
    }
}
unsafe fn monitor(
    active: Arc<AtomicU64>,
    rx: mpsc::Receiver<bool>,
    tx: SyncSender<(u64, Vec<PathBuf>)>,
) -> Result<()> {
    OleInitialize(None)?;
    let mut edges = Edges(vec![]);
    let target: IDropTarget = Edge { active, tx }.into();
    let (w, h) = platform::size();
    let (w, h) = (w as i32, h as i32);
    for (x, y, a, b) in [
        (0, 0, w, 20),
        (0, h - 20, w, 20),
        (0, 20, 20, h - 40),
        (w - 20, 20, 20, h - 40),
    ] {
        let hwnd = HWND(CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TOPMOST,
            windows_sys::w!("STATIC"),
            std::ptr::null(),
            WS_POPUP,
            x,
            y,
            a,
            b,
            null_mut(),
            null_mut(),
            null_mut(),
            std::ptr::null(),
        ));
        ensure!(!hwnd.0.is_null(), "OLE edge");
        edges.0.push(hwnd);
        ensure!(
            SetLayeredWindowAttributes(hwnd.0, 0, 1, LWA_ALPHA) != 0,
            "edge opacity"
        );
        RegisterDragDrop(hwnd, &target)?;
    }
    let mut shown = false;
    loop {
        match rx.recv_timeout(Duration::from_millis(if shown { 5 } else { 250 })) {
            Ok(v) => {
                shown = v;
                for h in &edges.0 {
                    ShowWindow(h.0, if v { SW_SHOWNOACTIVATE } else { SW_HIDE });
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            _ => (),
        }
        let mut m = MSG::default();
        while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    Ok(())
}
pub struct Source {
    id: u64,
    active: Arc<AtomicU64>,
    visible: mpsc::Sender<bool>,
    rx: mpsc::Receiver<(u64, Vec<PathBuf>)>,
    start: Option<[u16; 2]>,
}
impl Default for Source {
    fn default() -> Self {
        let active = Arc::new(AtomicU64::new(0));
        let (visible, events) = mpsc::channel();
        let (tx, rx) = mpsc::sync_channel(4);
        let shared = active.clone();
        thread::spawn(move || {
            if let Err(e) = unsafe { monitor(shared, events, tx) } {
                eprintln!("OLE drag unavailable: {e}")
            }
        });
        Self {
            id: 0,
            active,
            visible,
            rx,
            start: None,
        }
    }
}
impl Source {
    pub fn press(&mut self, down: bool) {
        self.active.store(0, Ordering::Release);
        let _ = self.visible.send(false);
        self.start = None;
        if down {
            self.id += 1;
        }
    }
    pub fn poll(&mut self, xy: [u16; 2]) -> Option<Vec<PathBuf>> {
        let start = *self.start.get_or_insert(xy);
        if self.active.load(Ordering::Relaxed) == 0
            && (start[0].abs_diff(xy[0]) > 160 || start[1].abs_diff(xy[1]) > 160)
        {
            self.active.store(self.id, Ordering::Release);
            let _ = self.visible.send(true);
        }
        self.rx.try_iter().find(|v| v.0 == self.id).map(|v| v.1)
    }
}

#[test]
#[ignore]
fn ole_drag_files() -> Result<()> {
    use ::windows::{
        core::w,
        Win32::UI::Shell::{ILCreateFromPathW, ILFree, IShellFolder, SHBindToParent},
    };
    unsafe {
        OleInitialize(None)?;
        let pidl = ILCreateFromPathW(w!("C:\\windows"));
        ensure!(!pidl.is_null());
        let mut child = null_mut();
        let parent: IShellFolder = SHBindToParent(pidl, Some(&mut child))?;
        let data: IDataObject = parent.GetUIObjectOf(HWND::default(), &[child], None)?;
        ILFree(Some(pidl));
        let (tx, rx) = mpsc::sync_channel(4);
        let active = Arc::new(AtomicU64::new(0));
        let drop: IDropTarget = Edge {
            active: active.clone(),
            tx,
        }
        .into();
        let mut effect = DROPEFFECT_MOVE;
        drop.DragEnter(&data, MODIFIERKEYS_FLAGS(1), POINTL::default(), &mut effect)?;
        assert!(rx.try_recv().is_err());
        active.store(78, Ordering::Release);
        drop.DragEnter(&data, MODIFIERKEYS_FLAGS(1), POINTL::default(), &mut effect)?;
        assert_eq!(effect, DROPEFFECT_NONE);
        let (id, paths) = rx.try_recv()?;
        assert_eq!(id, 78);
        assert!(paths.len() == 1 && paths[0].is_dir());
        std::mem::drop((drop, data));
        OleUninitialize();
    }
    Ok(())
}

// Only run in an isolated interactive session. No actual pointer movement.
#[test]
#[ignore]
fn ole_drag_edge_lifetime() {
    unsafe {
        let pt = windows_sys::Win32::Foundation::POINT { x: 3, y: 100 };
        let before = WindowFromPoint(pt);
        let mut source = Source::default();
        source.press(true);
        source.poll([32000, 32000]);
        source.poll([100, 32000]);
        let wait = |visible| {
            for _ in 0..100 {
                let hit = WindowFromPoint(pt);
                let mut pid = 0;
                GetWindowThreadProcessId(hit, &mut pid);
                if (hit != before && pid == std::process::id()) == visible {
                    return true;
                }
                thread::sleep(Duration::from_millis(20));
            }
            false
        };
        assert!(wait(true), "edge never hit");
        source.press(false);
        assert!(wait(false), "edge remained after release");
    }
}
