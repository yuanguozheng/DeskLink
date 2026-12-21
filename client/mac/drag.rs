use super::*;
use crate::session::Promise;
use std::{ffi::c_char, os::unix::ffi::OsStrExt, path::PathBuf};

extern "C" {
    pub fn dl_read_text(view: Id, image: Id);
    pub fn dl_clear_text(view: Id);
    pub fn dl_accessible(view: Id, host: Id, w: f64, h: f64, ready: bool);
    pub fn dl_register_drop(view: Id);
    pub fn dl_enable_drop(view: Id);
    pub fn dl_file_notice(view: Id, message: Id);
    fn dl_start_drag(view: Id, event: Id, sender: *mut std::ffi::c_void, token: u64, names: Id);
}

#[derive(Default)]
pub struct Drag {
    pub down: bool,
    pub outside: Owned,
    pub offer: Option<(u64, Vec<String>)>,
}
pub fn begin(view: Id, event: Id, tx: Sender<Action>, token: u64, names: Vec<String>) {
    let array = get!(class("NSMutableArray"), "array");
    for name in names {
        say!(array, "addObject:", ns(&name));
    }
    unsafe {
        dl_start_drag(
            view,
            event,
            Box::into_raw(Box::new(tx)).cast(),
            token,
            array,
        )
    }
}
#[no_mangle]
extern "C" fn dl_receive_drop(view: Id, urls: Id, x: f64, y: f64) -> bool {
    let Some(owner) = windows::lookup(view) else {
        return false;
    };
    let Ok(mut slot) = owner.view.try_borrow_mut() else {
        return false;
    };
    let Some(app) = slot.as_mut() else {
        return false;
    };
    if app.closing || app.recovering || app.probe > 0 {
        return false;
    }
    let count = get!(urls, "count");
    let mut paths = Vec::with_capacity(count);
    for i in 0..count {
        let url = get!(urls, "objectAtIndex:", i);
        let path = PathBuf::from(text(get!(url, "path")));
        if !yes!(url, "isFileURL")
            || !path.is_absolute()
            || crate::files::transferable(&path).is_err()
        {
            app.file_notice("请选择普通文件或文件夹，不支持链接");
            return false;
        }
        paths.push(path);
    }
    let point = app.video_rect().and_then(|[left, bottom, w, h]| {
        let x = (x - left) / w;
        let y = 1. - (y - bottom) / h;
        ((0.0..=1.).contains(&x) && (0.0..=1.).contains(&y))
            .then_some([(x * 65535.).round() as u16, (y * 65535.).round() as u16])
    });
    ui_log!(
        "mac_ui phase=drop window={} count={count} in_video={}",
        get!(app.win, "windowNumber"),
        point.is_some()
    );
    app.file_notice(&format!("正在发送 {count} 项到远端"));
    let action = match point {
        Some(xy) => Action::DropFiles(paths, xy),
        None => Action::Files(Some(paths)),
    };
    app.tx.send(action).is_ok()
}
#[no_mangle]
unsafe extern "C" fn dl_release_sender(sender: *mut Sender<Action>) {
    drop(Box::from_raw(sender));
}
// AppKit 在专用队列上请求单个文件，连接断开或取消时通知 Finder 失败。
#[no_mangle]
unsafe extern "C" fn dl_fetch_promise(
    sender: *const Sender<Action>,
    token: u64,
    index: u16,
    name: *const c_char,
    path: *const c_char,
) -> bool {
    if name.is_null() || path.is_null() {
        return false;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let file = Promise {
        token,
        index,
        name: CStr::from_ptr(name).to_string_lossy().into_owned(),
        destination: PathBuf::from(std::ffi::OsStr::from_bytes(CStr::from_ptr(path).to_bytes())),
    };
    (*sender).send(Action::Fetch(file, tx)).is_ok() && rx.recv().unwrap_or(false)
}
