//! Win32 keeps capture while the pointer crosses the client edge. Resolve the
//! actual Explorer view under the release point, never its localized caption.
use super::*;
use crate::session::fetch;
use ::windows::{
    core::Interface,
    Win32::{
        System::{Com::*, Variant::VARIANT},
        UI::Shell::*,
    },
};
use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
unsafe fn class(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = GetClassNameW(hwnd, buf.as_mut_ptr(), 128);
    String::from_utf16_lossy(&buf[..n as usize])
}
unsafe fn view_directory(windows: &IShellWindows, index: i32, hit: HWND) -> Result<PathBuf> {
    let service: IServiceProvider = windows.Item(&VARIANT::from(index))?.cast()?;
    let browser: IShellBrowser = service.QueryService(&SID_STopLevelBrowser)?;
    let view = browser.QueryActiveShellView()?;
    let hwnd = view.GetWindow()?.0;
    ensure!(
        IsWindowVisible(hwnd) != 0 && (hit == hwnd || IsChild(hwnd, hit) != 0),
        "未命中当前标签页"
    );
    let folder: IPersistFolder2 = view.cast::<IFolderView>()?.GetFolder()?;
    let pidl = folder.GetCurFolder()?;
    ensure!(!pidl.is_null(), "未找到目录");
    let mut buf = vec![0u16; 32768];
    let ok = SHGetPathFromIDListEx(pidl, &mut buf, GPFIDL_DEFAULT);
    CoTaskMemFree(Some(pidl.cast()));
    ok.ok()?;
    let n = buf.iter().position(|v| *v == 0).context("目录路径过长")?;
    Ok(PathBuf::from(OsString::from_wide(&buf[..n])))
}
pub(crate) unsafe fn destination(hit: HWND) -> Result<PathBuf> {
    ensure!(
        !hit.is_null() && IsWindowVisible(hit) != 0,
        "目标窗口已关闭"
    );
    CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    let _com = Apartment;
    let root = GetAncestor(hit, GA_ROOT);
    let path = match class(root).as_str() {
        "WorkerW" | "Progman" => {
            let p = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None)?;
            let dir = PathBuf::from(OsString::from_wide(p.as_wide()));
            CoTaskMemFree(Some(p.0.cast()));
            dir
        }
        "CabinetWClass" | "ExploreWClass" => {
            let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
            (0..windows.Count()?)
                .find_map(|i| view_directory(&windows, i, hit).ok())
                .context("请拖到资源管理器本地文件夹的空白处")?
        }
        _ => bail!("请拖到资源管理器或 Windows 桌面"),
    };
    ensure!(path.is_absolute() && path.is_dir(), "请选择有效的本地目录");
    Ok(path)
}

#[derive(Default)]
pub(super) struct Drag {
    down: bool,
    offer: Option<(u64, Vec<String>)>,
    exporting: bool,
}
impl Drag {
    pub fn offer(&mut self, id: u64, names: Vec<String>) {
        if self.down && !self.exporting {
            self.offer = Some((id, names));
        }
    }
    pub unsafe fn handle(
        &mut self,
        h: HWND,
        m: &MSG,
        tx: &Sender<Action>,
        status: &Sender<String>,
    ) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetCapture;
        if m.message == WM_LBUTTONDOWN {
            *self = Self {
                down: true,
                ..Default::default()
            };
            return false;
        }
        if !self.down {
            return false;
        }
        if GetCapture() != h || (m.message == WM_KEYDOWN && m.wParam == 27 && self.exporting) {
            let consume = self.exporting;
            *self = Self::default();
            if consume && GetCapture() == h {
                ReleaseCapture();
                SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
                let _ = status.send("已取消拖出".into());
            }
            return consume && m.message == WM_KEYDOWN;
        }
        if self.offer.is_some()
            && !self.exporting
            && matches!(m.message, WM_MOUSEMOVE | WM_LBUTTONUP | WM_TIMER)
        {
            let mut point = m.pt;
            let mut r = RECT::default();
            GetClientRect(h, &mut r);
            ScreenToClient(h, &mut point);
            if point.x < 0 || point.y < 0 || point.x >= r.right || point.y >= r.bottom {
                for c in [Cmd::Key(9, true), Cmd::Key(9, false), Cmd::Release] {
                    let _ = tx.send(Action::Cmd(c));
                }
                self.exporting = true;
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                let _ = status.send("松开放到资源管理器或桌面 · Esc 取消".into());
            }
        }
        if m.message == WM_LBUTTONUP {
            let old = std::mem::take(self);
            if !old.exporting {
                return false;
            }
            let hit = WindowFromPoint(m.pt) as usize;
            ReleaseCapture();
            SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
            if let Some((token, names)) = old.offer {
                let (tx, status) = (tx.clone(), status.clone());
                thread::spawn(move || {
                    match destination(hit as HWND) {
                        Ok(dir) => {
                            let _ = status.send(format!("正在接收 {} 项…", names.len()));
                            // The transfer worker reports the precise error and progress.
                            let _ = fetch(&tx, dir, token, names);
                        }
                        Err(e) => {
                            let _ = status.send(e.to_string());
                        }
                    }
                });
            }
            return true;
        }
        self.exporting && m.message == WM_MOUSEMOVE
    }
}

#[test]
fn explorer_fetch_order() {
    let (tx, rx) = std::sync::mpsc::channel();
    let dir = PathBuf::from(r"C:\DeskLink");
    let dest = dir.clone();
    let task = thread::spawn(move || {
        fetch(
            &tx,
            dir,
            52,
            vec!["目录/".into(), "b.txt".into(), "last".into()],
        )
    });
    for (index, name) in ["目录/", "b.txt"].into_iter().enumerate() {
        let Action::Fetch(file, reply) = rx.recv_timeout(Duration::from_secs(2)).unwrap() else {
            panic!()
        };
        assert_eq!(file.destination, dest);
        assert_eq!(file.index as usize, index);
        assert_eq!(file.token, 52);
        assert_eq!(file.name, name);
        reply.send(index == 0).unwrap();
    }
    assert!(task.join().unwrap().is_err());
    assert!(rx.try_recv().is_err());
}
