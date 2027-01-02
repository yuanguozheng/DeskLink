#![allow(unused_unsafe)]
#[macro_use]
mod objc;
mod log;
macro_rules! ui_log {
    ($($arg:tt)*) => { $crate::mac::log::post(format!($($arg)*)) }
}
mod controls;
mod decode;
mod drag;
mod keys;
#[path = "../../host/portable/mac.rs"]
pub(crate) mod platform;
mod refresh;
mod render;
mod share;
mod tracking;
mod windows;
use self::{
    objc::*,
    render::Stats,
    share::{Audio, Clipboard},
};
use crate::{
    session::{hosts, setting, Action, Client, Options, Update},
    wire::Cmd,
};
use anyhow::{ensure, Result};
pub use decode::{probe_frame, Decoder};
use std::{
    ffi::CStr,
    sync::{
        mpsc::{Receiver, Sender},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
#[link(name = "AppKit", kind = "framework")]
extern "C" {
    fn dl_refresh_screen(win: Id) -> u32;
    static NSRunLoopCommonModes: Id;
    static NSModalPanelRunLoopMode: Id;
    static NSApplicationDidFinishRestoringWindowsNotification: Id;
}
#[link(name = "AVFoundation", kind = "framework")]
extern "C" {}
#[link(name = "AVFAudio", kind = "framework")]
extern "C" {}
#[link(name = "QuartzCore", kind = "framework")]
extern "C" {}
struct App {
    app: Id,
    win: Id,
    view: Id,
    layer: Id,
    timer: Id,
    host: String,
    direction: usize,
    tx: Sender<Action>,
    updates: Receiver<Update>,
    stats: Arc<Mutex<Stats>>,
    board: Clipboard,
    audio: Audio,
    recovering: bool,
    ocr: bool,
    ocr_active: bool,
    watch: crate::resume::Watch,
    frames: render::Frames,
    activity: Option<(u32, Instant)>,
    flags: usize,
    wheel: [f64; 2],
    rotation: String,
    auto: bool,
    changed: Instant,
    size: Size,
    video: Size,
    drag: drag::Drag,
    mode: String,
    report: Instant,
    total: u64,
    bytes: u64,
    until: Instant,
    probe: u64,
    started: Instant,
    menu_probe: bool,
    controls: controls::Controls,
    items: Vec<(usize, Id)>,
    closing: bool,
    tick_at: Instant,
    display_check: Instant,
    high_refresh: bool,
    refresh_check: Instant,
    refresh_changed: Instant,
}
fn group(bar: Id, title: &str) -> Id {
    let it = get!(
        alloc("NSMenuItem"),
        "initWithTitle:action:keyEquivalent:",
        ns(title),
        0usize,
        ns("")
    );
    let menu = get!(alloc("NSMenu"), "initWithTitle:", ns(title));
    say!(it, "setSubmenu:", menu);
    say!(bar, "addItem:", it);
    say!(it, "release");
    say!(menu, "release");
    menu
}
fn password(message: &str) -> Option<String> {
    let panel = Owned(new("NSAlert"));
    say!(panel.0, "setMessageText:", ns("DeskLink 共享密码"));
    say!(panel.0, "setInformativeText:", ns(message));
    let field = Owned(get!(
        alloc("NSSecureTextField"),
        "initWithFrame:",
        rect(380., 26.)
    ));
    say!(panel.0, "setAccessoryView:", field.0);
    say!(
        get!(panel.0, "window"),
        "setInitialFirstResponder:",
        field.0
    );
    get!(panel.0, "addButtonWithTitle:", ns("确定"));
    get!(panel.0, "addButtonWithTitle:", ns("取消"));
    (get!(panel.0, "runModal") == 1000).then(|| text(get!(field.0, "stringValue")))
}
// The modal AppKit timer is invalidated before runHome returns. The
// Sharing object stays on this stack and is only polled on the main thread.
#[no_mangle]
unsafe extern "C" fn dl_home_running(handle: *mut crate::session::Sharing) -> i32 {
    matches!((*handle).0.try_wait(), Ok(None)) as i32
}
fn chooser(app: Id, edit: Id, o: &mut Options) -> bool {
    for (t, a, k) in [
        ("剪切", "cut:", "x"),
        ("复制", "copy:", "c"),
        ("粘贴", "paste:", "v"),
        ("全选", "selectAll:", "a"),
    ] {
        get!(
            edit,
            "addItemWithTitle:action:keyEquivalent:",
            ns(t),
            sel(a),
            ns(k)
        );
    }
    let owner = Owned(new("DLHome"));
    let alert = owner.0;
    let field = get!(alert, "field");
    let check = get!(alert, "check");
    say!(
        field,
        "setStringValue:",
        ns(&hosts(&o.addr).unwrap_or_default().join(", "))
    );
    say!(check, "setState:", o.sync as isize);
    activate(app);
    let mut sharing: Option<crate::session::Sharing> = None;
    loop {
        let handle = sharing.as_mut().map_or(0, |s| s as *mut _ as usize);
        match get!(alert, "runHome:", handle) {
            1004 => {
                sharing = None;
                say!(alert, "setInformativeText:", ns("共享已中断"));
                continue;
            }
            1000 => (),
            1003 => {
                let result = crate::direct::access::manage_panel(password, |devices, choices| {
                    let panel = Owned(new("NSAlert"));
                    say!(panel.0, "setMessageText:", ns("管理本机共享"));
                    if devices.is_empty() {
                        say!(
                            panel.0,
                            "setInformativeText:",
                            ns("暂无设备连接过这台 Mac。连接其他电脑只需在连接窗口输入地址。")
                        );
                        get!(panel.0, "addButtonWithTitle:", ns("完成"));
                        get!(panel.0, "addButtonWithTitle:", ns("设置共享密码…"));
                        return (get!(panel.0, "runModal") == 1001).then_some((0, 0));
                    }
                    say!(
                        panel.0,
                        "setInformativeText:",
                        ns("选择访问这台 Mac 的设备和权限。更改权限将断开该设备当前的连接。")
                    );
                    let form = Owned(get!(alloc("NSView"), "initWithFrame:", rect(540., 66.)));
                    let popup = |items: &[String], y: f64| {
                        let mut frame = rect(540., 30.);
                        frame.origin.y = y;
                        let menu = Owned(get!(
                            alloc("NSPopUpButton"),
                            "initWithFrame:pullsDown:",
                            frame,
                            false
                        ));
                        for item in items {
                            say!(menu.0, "addItemWithTitle:", ns(item));
                        }
                        say!(form.0, "addSubview:", menu.0);
                        menu
                    };
                    let device = popup(devices, 34.);
                    let action = popup(choices, 0.);
                    say!(panel.0, "setAccessoryView:", form.0);
                    get!(panel.0, "addButtonWithTitle:", ns("保存"));
                    get!(panel.0, "addButtonWithTitle:", ns("取消"));
                    get!(panel.0, "addButtonWithTitle:", ns("修改共享密码…"));
                    match get!(panel.0, "runModal") {
                        1000 => Some((
                            get!(device.0, "indexOfSelectedItem"),
                            get!(action.0, "indexOfSelectedItem"),
                        )),
                        1002 => Some((devices.len(), 0)),
                        _ => None,
                    }
                });
                if !result.is_empty() {
                    say!(alert, "setInformativeText:", ns(&result));
                }
                continue;
            }
            1002 => {
                if sharing.take().is_some() {
                    continue;
                }
                let result = (|| -> Result<()> {
                    platform::init()?;
                    if crate::direct::password::host::prepare(password)? {
                        sharing = Some(crate::session::Sharing(crate::session::start_sharing()?));
                    }
                    Ok(())
                })();
                if let Err(e) = result {
                    say!(alert, "setInformativeText:", ns(&e.to_string()));
                }
                continue;
            }
            _ => return false,
        }
        o.addr = text(get!(field, "stringValue"));
        o.sync = get!(check, "state") == 1;
        if sharing.is_some() {
            let message = crate::session::open_remote(&o.addr, o.sync)
                .err()
                .map(|e| e.to_string())
                .unwrap_or_else(|| "已打开连接窗口".into());
            say!(alert, "setInformativeText:", ns(&message));
            continue;
        }
        match hosts(&o.addr) {
            Ok(_) => return true,
            Err(e) => say!(alert, "setInformativeText:", ns(&e.to_string())),
        }
    }
}
fn menu(app: Id, view: Id) -> Vec<(usize, Id)> {
    let mut items = Vec::new();
    let bar = get!(app, "mainMenu");
    let mut add = |menu: Id, title: &str, tag: usize, key: &str| {
        let it = get!(
            alloc("NSMenuItem"),
            "initWithTitle:action:keyEquivalent:",
            ns(title),
            sel("deskAction:"),
            ns(key)
        );
        say!(it, "setTag:", tag);
        say!(it, "setTarget:", view);
        say!(menu, "addItem:", it);
        items.push((tag, it));
        say!(it, "release");
    };
    add(
        get!(get!(bar, "itemAtIndex:", 0isize), "submenu"),
        "退出 DeskLink",
        1,
        "q",
    );
    let desk = group(bar, "桌面");
    for (i, t) in [
        "进入或退出全屏",
        "跟随窗口比例",
        "横屏",
        "竖屏",
        "锁定当前方向",
        "开启或关闭声音",
    ]
    .iter()
    .enumerate()
    {
        add(desk, t, 2 + i, "")
    }
    add(desk, "辅助功能 · 本机文字识别", 26, "");
    let files = group(bar, "传输");
    for (t, k, n) in [
        ("自动同步剪贴板", "", 23),
        ("复制主机选中内容到 Mac", "c", 17),
        ("粘贴 Mac 内容到主机", "v", 18),
        ("发送 Mac 文件…", "", 19),
        ("接收主机文件…", "", 20),
        ("打开 Mac 接收目录", "", 21),
        ("取消文件传输", "", 22),
    ] {
        add(files, t, n, k)
    }
    let link = group(bar, "连接");
    add(link, "新建连接…", 24, "n");
    add(link, "关闭当前连接", 25, "w");
    add(link, "刷新画面", 16, "");
    for i in 0..get!(bar, "numberOfItems") {
        let root = get!(bar, "itemAtIndex:", i);
        say!(get!(root, "submenu"), "setDelegate:", view);
    }
    say!(bar, "update");
    ui_log!(
        "mac_menu phase=installed groups={} active={} version={env_version}",
        get!(bar, "numberOfItems"),
        yes!(app, "isActive"),
        env_version = env!("CARGO_PKG_VERSION")
    );
    items
}
fn direction(s: Size, prev: &str) -> String {
    if s.w > 1.12 * s.h {
        "landscape"
    } else if s.h > 1.12 * s.w {
        "portrait"
    } else {
        prev
    }
    .into()
}
fn direction_tag(mode: &str) -> usize {
    match mode {
        "auto" => 3,
        "landscape" => 4,
        "portrait" => 5,
        _ => 6,
    }
}

impl App {
    fn refresh_menu(&self) {
        for &(tag, item) in &self.items {
            let checked = self.direction == tag
                || (tag == 23 && self.board.enabled)
                || (tag == 26 && self.ocr);
            say!(item, "setState:", checked as isize);
        }
    }
    fn cmd(&self, c: Cmd) {
        let _ = self.tx.send(Action::Cmd(c));
    }
    fn title(&self, t: &str) {
        say!(
            self.win,
            "setTitle:",
            ns(&format!(
                "DeskLink  ·  {}{}  ·  {t}",
                crate::agent::label(),
                self.host
            ))
        )
    }
    fn file_notice(&mut self, t: &str) {
        self.notice(t);
        unsafe { drag::dl_file_notice(self.view, ns(t)) }
    }
    fn notice(&mut self, t: &str) {
        self.until = Instant::now() + Duration::from_millis(1500);
        self.title(t)
    }
    fn release(&mut self) {
        self.drag = Default::default();
        self.flags = 0;
        self.cmd(Cmd::Release)
    }
    fn action(&mut self, tag: usize) {
        if self.closing {
            return;
        }
        let start = Instant::now();
        self.controls.close();
        self.perform(tag);
        ui_log!(
            "mac_menu phase=handled tag={tag} elapsed_ms={}",
            start.elapsed().as_millis()
        );
    }
    fn perform(&mut self, tag: usize) {
        self.release();
        if (3..=6).contains(&tag) {
            self.direction = tag;
            if self.view == windows::current() {
                self.refresh_menu()
            }
        }
        if self.recovering && matches!(tag, 17..=20) {
            self.notice("正在重连，恢复后请重新操作");
            return;
        }
        match tag {
            1 => stop(self.app),
            24 => say!(
                get!(self.app, "delegate"),
                "performSelector:withObject:afterDelay:",
                sel("newDesktop:"),
                0usize,
                0.0f64
            ),
            25 => self.quit(),
            26 => {
                self.ocr = !self.ocr;
                self.refresh_menu();
                if !self.ocr {
                    self.clear_ocr();
                }
                self.notice(if self.ocr {
                    "本机识别已开启，画面文字将提供给辅助功能"
                } else {
                    "本机文字识别已关闭"
                });
            }
            2 => say!(self.win, "toggleFullScreen:", 0usize),
            3..=6 => {
                self.auto = tag == 3;
                let d = match tag {
                    3 => direction(self.size, &self.rotation),
                    4 => "landscape".into(),
                    5 => "portrait".into(),
                    _ => {
                        self.notice("已锁定当前方向");
                        return;
                    }
                };
                self.rotation = d.clone();
                self.cmd(Cmd::Rotate(d))
            }
            7 => {
                let v = self.audio.toggle();
                self.cmd(Cmd::Audio(v));
                self.notice(if v { "声音已开" } else { "声音已关" })
            }
            17 => self.cmd(Cmd::Copy(true)),
            18 => {
                if !self.board.send(&self.tx, true) {
                    self.notice("请先复制文本或图片")
                }
            }
            16 => {
                self.reset_video("manual");
                self.notice("已请求刷新关键帧");
            }
            19 => {
                if let Some(paths) = share::choose() {
                    let _ = self.tx.send(Action::Files(Some(paths)));
                }
            }
            20 => {
                self.notice("请在主机选择文件");
                let _ = self.tx.send(Action::Files(None));
            }
            21 => {
                if let Ok(dir) = crate::files::downloads() {
                    let _ = std::fs::create_dir_all(&dir);
                    yes!(
                        get!(class("NSWorkspace"), "sharedWorkspace"),
                        "openURL:",
                        get!(
                            class("NSURL"),
                            "fileURLWithPath:",
                            ns(&dir.to_string_lossy())
                        )
                    );
                }
            }
            22 => {
                let _ = self.tx.send(Action::Cancel);
            }
            23 => {
                self.board.toggle();
                if let Some(&(_, item)) = self.items.iter().find(|(n, _)| *n == tag) {
                    say!(item, "setState:", self.board.enabled as isize);
                }
                self.cmd(Cmd::Sync(self.board.enabled))
            }
            _ => (),
        }
    }
    fn clear_ocr(&mut self) {
        self.ocr_active = false;
        let mut s = self.stats.lock().unwrap();
        s.sample_text = false;
        s.text_frame = None;
        drop(s);
        unsafe {
            drag::dl_clear_text(self.view);
        }
    }
    fn quit(&mut self) {
        if self.closing {
            return;
        }
        self.closing = true;
        if self.ocr_active {
            self.clear_ocr();
        }
        self.release();
        self.cmd(Cmd::Quit);
        self.stats.lock().unwrap().pipeline += 1;
    }
    fn reset_video(&self, reason: &str) {
        let mut stats = self.stats.lock().unwrap();
        stats.generation += 1;
        ui_log!("video_resume reason={reason} generation={} received={} decoded={} submitted={} skips={} errors={}",stats.generation,stats.received,stats.decoded,stats.count,stats.skips,stats.failures);
        drop(stats);
        self.cmd(Cmd::Refresh);
    }
    fn check_video(&mut self, now: Instant) {
        if self.probe > 0 {
            return;
        }
        let active = yes!(self.win, "isKeyWindow")
            && !yes!(self.win, "isMiniaturized")
            && !yes!(self.app, "isHidden")
            && get!(self.win, "occlusionState") & 2 != 0;
        let count = self.stats.lock().unwrap().count;
        if let Some(reason) = self.watch.tick(now, active, self.recovering, count) {
            let recent = self.activity.is_some_and(|(_, at)| {
                now.saturating_duration_since(at) < Duration::from_millis(1250)
            });
            if self.watch.rebuild(recent) {
                let replacement = new("AVSampleBufferDisplayLayer");
                if replacement != 0 {
                    self.stats.lock().unwrap().pipeline += 1;
                    let tx = class("CATransaction");
                    say!(tx, "begin");
                    say!(tx, "setDisableActions:", true);
                    say!(replacement, "setFrame:", invoke!(Rect, self.view, "bounds"));
                    say!(get!(self.view, "layer"), "addSublayer:", replacement);
                    say!(self.layer, "removeFromSuperlayer");
                    self.layer = replacement;
                    say!(tx, "commit");
                    ui_log!("video_rebuild last_rx={}", self.activity.unwrap().0);
                    render::render(
                        self.frames.clone(),
                        self.tx.clone(),
                        self.stats.clone(),
                        replacement,
                    );
                }
            }
            self.reset_video(reason);
        }
    }
    fn probe_menu(&self) {
        // Exercise a real target/action from a nested AppKit callback in
        // the hidden viewer only. Do not synthesize mouse or keyboard input.
        self.controls.probe(&self.items, self.view);
        let bar = get!(self.app, "mainMenu");
        for i in 0..get!(bar, "numberOfItems") {
            let item = get!(bar, "itemAtIndex:", i);
            let menu = get!(item, "submenu");
            say!(menu, "update");
            let idx = invoke!(isize, menu, "indexOfItemWithTag:", 16isize);
            ui_log!(
                "mac_menu phase=probe group={} count={} enabled={} refresh={idx}",
                text(get!(menu, "title")),
                get!(menu, "numberOfItems"),
                yes!(item, "isEnabled")
            );
            if idx >= 0 {
                if setting("MENU_POPUP_PROBE") == "1" {
                    let timer = get!(
                        class("NSTimer"),
                        "timerWithTimeInterval:target:selector:userInfo:repeats:",
                        0.180f64,
                        self.view,
                        sel("closeProbeMenu:"),
                        menu,
                        false
                    );
                    say!(
                        get!(class("NSRunLoop"), "currentRunLoop"),
                        "addTimer:forMode:",
                        timer,
                        NSRunLoopCommonModes
                    );
                    yes!(
                        menu,
                        "popUpMenuPositioningItem:atLocation:inView:",
                        0usize,
                        Point { x: 1., y: 1. },
                        0usize
                    );
                    say!(timer, "invalidate");
                }
                say!(menu, "performActionForItemAtIndex:", idx);
            }
        }
    }
    fn tick(&mut self) {
        let now = Instant::now();
        let gap = now.saturating_duration_since(self.tick_at);
        self.tick_at = now;
        if now.duration_since(self.refresh_check) >= Duration::from_millis(250) {
            self.refresh_check = now;
            let screen = get!(self.win, "screen");
            let high = high_refresh_screen(screen);
            if screen == 0 || high == self.high_refresh {
                self.refresh_changed = now;
            } else if now.duration_since(self.refresh_changed) >= Duration::from_millis(900) {
                self.high_refresh = high;
                self.refresh_changed = now;
                self.cmd(Cmd::HighRefresh(high));
            }
        }
        if gap >= Duration::from_millis(500) {
            ui_log!(
                "mac_ui phase=tick_gap ms={} active={} key={} modal={}",
                gap.as_millis(),
                yes!(self.app, "isActive"),
                yes!(self.win, "isKeyWindow"),
                get!(self.app, "modalWindow") != 0
            );
        }
        if self.watch.due(now) {
            self.check_video(now);
        }
        let bounds = invoke!(Rect, self.view, "bounds");
        let resized = bounds.size.w != self.size.w || bounds.size.h != self.size.h;
        if resized {
            self.size = bounds.size;
            self.changed = now;
            let t = class("CATransaction");
            say!(t, "begin");
            say!(t, "setDisableActions:", true);
            say!(self.layer, "setFrame:", bounds);
            say!(t, "commit");
        }
        if self.auto && self.changed.elapsed() >= Duration::from_millis(350) {
            let d = direction(self.size, &self.rotation);
            if self.rotation != d {
                self.rotation = d.clone();
                self.cmd(Cmd::Rotate(d))
            }
        }
        // Only AppKit knows which display owns this window. Never call it
        // with the video mutex held, including while dragging between screens.
        let screen = if now.duration_since(self.display_check) >= Duration::from_millis(250) {
            self.display_check = now;
            Some(unsafe { dl_refresh_screen(self.win) })
        } else {
            None
        };
        let (shown, total, bytes, skips, failures) = {
            let mut s = self.stats.lock().unwrap();
            if let Some(screen) = screen {
                s.screen = screen;
            }
            (s.size, s.count, s.bytes, s.skips, s.failures)
        };
        let geometry_changed = resized || shown.w != self.video.w || shown.h != self.video.h;
        if geometry_changed {
            self.video = shown;
        }
        if self.menu_probe && total >= (self.probe / 2).max(1) {
            self.menu_probe = false;
            self.probe_menu();
        }
        if total > 0 && !self.recovering && self.view == windows::current() && !windows::choosing()
        {
            let before = Instant::now();
            self.board.poll(&self.tx);
            if before.elapsed() >= Duration::from_millis(150) {
                ui_log!("mac_ui phase=clipboard ms={}", before.elapsed().as_millis());
            }
        }
        // Always return to AppKit between batches, even under a flood of updates.
        for _ in 0..32 {
            let Ok(u) = self.updates.try_recv() else {
                break;
            };
            match u {
                Update::Target(host) => {
                    self.host = crate::mac_menu::host_label(&host);
                    self.title("正在连接");
                }
                Update::Password(message, reply) => {
                    let _ = reply.send(password(&message));
                }
                Update::Busy(host, peer, reply) => {
                    let a = new("NSAlert");
                    say!(a, "setMessageText:", ns("要断开已有连接并接管桌面吗？"));
                    say!(a, "setInformativeText:", ns(&format!(
                        "主机 {host} 已有来自 {peer} 的连接。接管会中断对方的操作和文件传输，已打开的桌面应用会保留。请在 55 秒内选择。"
                    )));
                    // Confirming the default button must never replace a session.
                    let cancel = get!(a, "addButtonWithTitle:", ns("取消"));
                    say!(cancel, "setKeyEquivalent:", ns("\r"));
                    let take = get!(a, "addButtonWithTitle:", ns("断开并接管"));
                    say!(take, "setKeyEquivalent:", ns(""));
                    if yes!(take, "respondsToSelector:", sel("setHasDestructiveAction:")) {
                        say!(take, "setHasDestructiveAction:", true);
                    }
                    let timer = get!(
                        class("NSTimer"),
                        "timerWithTimeInterval:target:selector:userInfo:repeats:",
                        55f64,
                        self.view,
                        sel("expireTakeover:"),
                        get!(a, "window"),
                        false
                    );
                    say!(
                        get!(class("NSRunLoop"), "currentRunLoop"),
                        "addTimer:forMode:",
                        timer,
                        NSModalPanelRunLoopMode
                    );
                    let yes = get!(a, "runModal") == 1001;
                    say!(timer, "invalidate");
                    say!(a, "release");
                    let _ = reply.send(yes);
                    if !yes {
                        self.quit();
                        return;
                    }
                }
                Update::VideoActivity(id, at) => self.activity = Some((id, at)),
                Update::Recovering(waiting) => {
                    self.activity = None;
                    self.recovering = waiting;
                    self.started = now;
                    self.drag = Default::default();
                    self.flags = 0;
                    self.wheel = [0.; 2];
                    self.board.reset();
                    self.notice(if waiting {
                        "连接中断，正在自动重连…"
                    } else {
                        "桌面已重新连接"
                    });
                }
                Update::Mode(c, budget, udp) => {
                    self.mode = format!(
                        "{} · {}",
                        if c == "hevc" { "H.265" } else { "H.264" },
                        if udp { "UDP" } else { "TCP" }
                    );
                    ui_log!(
                        "video_mode {} budget_mbps={budget} window={}",
                        self.mode,
                        get!(self.win, "windowNumber")
                    )
                }
                Update::Drag(token, names) => {
                    if self.drag.down && !self.recovering {
                        self.notice(&format!("拖出画面到 Finder 可复制 {} 个文件", names.len()));
                        self.drag.offer = Some((token, names));
                        self.export_drag();
                    }
                }
                Update::Info(t) => self.notice(&t),
                Update::FilesDone(t) => self.file_notice(&t),
                Update::Sound(data) => self.audio.play(&data),
                Update::Clipboard(a, b) => {
                    if self.view == windows::current() && !windows::choosing() && !self.recovering {
                        self.board.update(a, &b)
                    }
                }
                Update::Closed(reason) => {
                    if self.probe == 0 && !reason.is_empty() {
                        let a = new("NSAlert");
                        say!(a, "setMessageText:", ns("DeskLink 连接已停止"));
                        say!(a, "setInformativeText:", ns(&reason));
                        get!(a, "runModal");
                    }
                    self.quit();
                    return;
                }
            }
        }
        if self.probe > 0
            && (total >= self.probe
                || self.started.elapsed()
                    > Duration::from_secs(20 + self.probe.div_ceil(60))
                        + if self.recovering {
                            Duration::from_secs(100)
                        } else {
                            Duration::ZERO
                        })
        {
            self.quit();
            return;
        }
        let reading = self.ocr
            && !self.closing
            && !self.recovering
            && total > 0
            && yes!(self.win, "isKeyWindow");
        if self.ocr_active
            && (!reading
                || geometry_changed
                || (total == self.total && self.report.elapsed() >= Duration::from_secs(1)))
        {
            self.clear_ocr();
        }
        if reading {
            let mut s = self.stats.lock().unwrap();
            if !self.ocr_active || self.report.elapsed() >= Duration::from_secs(1) {
                s.sample_text = true;
            }
            self.ocr_active = true;
            let image = s.text_frame.take();
            drop(s);
            if let Some(image) = image {
                unsafe {
                    drag::dl_read_text(self.view, image.0);
                }
            }
        }
        if resized || self.report.elapsed() >= Duration::from_secs(1) {
            unsafe {
                drag::dl_accessible(
                    self.view,
                    ns(&self.host),
                    shown.w,
                    shown.h,
                    !self.recovering && total > 0,
                );
            }
        }
        if self.report.elapsed() >= Duration::from_secs(1) {
            let elapsed = self.report.elapsed().as_secs_f64();
            let fps = (total - self.total) as f64 / elapsed;
            let mbps = (bytes - self.bytes) as f64 * 8e-6 / elapsed;
            if self.recovering && now >= self.until {
                self.title("正在重连，输入已暂停…");
            } else if now >= self.until {
                self.title(&format!(
                    "{}×{} · {} · {:.1} fps · {:.1} Mbps",
                    shown.w, shown.h, self.mode, fps, mbps
                ))
            }
            ui_log!("render fps={fps:.2} Mbps={mbps:.2} submitted={total} skip={skips} errors={failures} window={}",get!(self.win,"windowNumber"));
            self.report = now;
            self.total = total;
            self.bytes = bytes;
        }
    }
    fn key(&mut self, what: &str, e: Id) {
        if self.recovering {
            return;
        }
        let flags = get!(e, "modifierFlags");
        for (m, k) in [(1 << 17, 50), (1 << 18 | 1 << 20, 37), (1 << 19, 64)] {
            if (self.flags & m != 0) != (flags & m != 0) {
                self.cmd(Cmd::Key(k, flags & m != 0))
            }
        }
        self.flags = flags;
        if what == "flagsChanged:" {
            return;
        }
        if let Some(&k) = keys::KEYS.get(invoke!(u16, e, "keyCode") as usize) {
            if k != 0 {
                let down = what == "keyDown:";
                self.cmd(Cmd::Key(k, down));
                if down && flags & (1 << 20) != 0 {
                    self.cmd(Cmd::Key(k, false))
                }
            }
        }
    }
    fn video_rect(&self) -> Option<[f64; 4]> {
        crate::mac_menu::video_rect(self.size.w, self.size.h, self.video.w, self.video.h)
    }
    // 网络响应可能晚于最后一次移动事件，光标停在窗口外时也能进入原生拖放。
    fn export_drag(&mut self) -> bool {
        if self.drag.outside.0 == 0
            || !self.drag.down
            || get!(class("NSEvent"), "pressedMouseButtons") & 1 == 0
        {
            return false;
        }
        let Some((token, names)) = self.drag.offer.take() else {
            return false;
        };
        let event = std::mem::take(&mut self.drag.outside);
        // 取消 Linux 的原拖拽，避免松手时在主机端移动源文件。
        self.cmd(Cmd::Key(9, true));
        self.cmd(Cmd::Key(9, false));
        self.release();
        drag::begin(self.view, event.0, self.tx.clone(), token, names);
        true
    }
    fn mouse(&mut self, what: &str, e: Id) {
        if self.recovering {
            return;
        }
        let p = invoke!(Point, e, "locationInWindow");
        let Some([left, bottom, w, h]) = self.video_rect() else {
            return;
        };
        let x = (p.x - left) / w;
        let y = 1. - (p.y - bottom) / h;
        if !what.ends_with("Up:")
            && !what.ends_with("Dragged:")
            && (!(0.0..=1.).contains(&x) || !(0.0..=1.).contains(&y))
        {
            return;
        }
        match what {
            "mouseDown:" => {
                self.drag = drag::Drag {
                    down: true,
                    ..Default::default()
                };
            }
            "mouseUp:" => self.drag = Default::default(),
            "mouseDragged:" if self.drag.down => {
                if !(0.0..=1.).contains(&x) || !(0.0..=1.).contains(&y) {
                    self.drag.outside = Owned(get!(e, "retain"));
                    if self.export_drag() {
                        return;
                    }
                } else {
                    self.drag.outside = Owned::default();
                }
            }
            _ => (),
        }
        let (x, y) = ((x * 65535.).round() as u16, (y * 65535.).round() as u16);
        if what == "scrollWheel:" {
            let factor = if yes!(e, "hasPreciseScrollingDeltas") {
                0.06
            } else {
                1.
            };
            for (i, a) in ["scrollingDeltaY", "scrollingDeltaX"]
                .into_iter()
                .enumerate()
            {
                self.wheel[i] += factor * invoke!(f64, e, a);
                let n = self.wheel[i].trunc();
                self.wheel[i] -= n;
                for _ in 0..(n.abs() as usize).min(10) {
                    self.cmd(Cmd::Mouse(x, y, 4 + i as u8 * 2 + (n < 0.) as u8, true))
                }
            }
        } else {
            let down = what.ends_with("Down:");
            let k = if !down && !what.ends_with("Up:") {
                0
            } else if what.starts_with("right") {
                3
            } else if what.starts_with("other") {
                2
            } else {
                1
            };
            self.cmd(Cmd::Mouse(x, y, k, down))
        }
    }
}
// 激活窗口会同步通知其他会话释放按键，调用 AppKit 前先结束视图借用。
fn focus_on_mouse_down(view: Id) {
    let Some(dispatcher) = windows::lookup(view) else {
        return;
    };
    let (app, win) = {
        let Ok(slot) = dispatcher.view.try_borrow() else {
            return;
        };
        let Some(a) = slot.as_ref() else { return };
        if a.closing || a.recovering || a.probe != 0 {
            return;
        }
        (a.app, a.win)
    };
    if windows::choosing() || get!(app, "modalWindow") != 0 || get!(win, "attachedSheet") != 0 {
        return;
    }
    if !yes!(app, "isActive") || !yes!(win, "isKeyWindow") {
        activate(app);
        say!(win, "makeKeyAndOrderFront:", 0usize);
        ui_log!("mac_focus source=down key={}", yes!(win, "isKeyWindow"));
    }
    if get!(win, "firstResponder") != view {
        yes!(win, "makeFirstResponder:", view);
    }
}

// 让 AppKit 直接投递首次按下，无需合成或重放鼠标事件。
extern "C" fn accepts_first_mouse(view: Id, _: Id, _: Id) -> bool {
    let win = get!(view, "window");
    win != 0
        && !windows::choosing()
        && get!(win, "attachedSheet") == 0
        && get!(
            get!(class("NSApplication"), "sharedApplication"),
            "modalWindow"
        ) == 0
}
extern "C" fn dispatch(target: Id, s: Id, e: Id) {
    let name = unsafe { CStr::from_ptr(sel_getName(s)) }
        .to_str()
        .unwrap_or("");
    match name {
        // 移过后台窗口不改变层级。首次按下由 acceptsFirstMouse: 直接投递。
        "mouseDown:" | "rightMouseDown:" | "otherMouseDown:" => focus_on_mouse_down(target),
        "deskRestored:" => {
            ui_log!("mac_menu phase=restored");
            return;
        }
        "applicationDidFinishLaunching:" => {
            ui_log!("mac_menu phase=launched");
            // 先退出启动通知栈，等默认事件循环开始后再进入连接对话框。
            say!(
                target,
                "performSelector:withObject:afterDelay:",
                sel("startDesktop:"),
                0usize,
                0.0f64
            );
            return;
        }
        "newDesktop:" => {
            if !crate::agent::label().is_empty() {
                return;
            }
            let app = get!(class("NSApplication"), "sharedApplication");
            if let Err(err) = windows::open_next(app) {
                let alert = Owned(new("NSAlert"));
                say!(alert.0, "setMessageText:", ns("无法打开新连接"));
                say!(alert.0, "setInformativeText:", ns(&err.to_string()));
                get!(alert.0, "runModal");
            }
            if windows::current() == 0 && !windows::choosing() {
                stop(app)
            }
            return;
        }
        "startDesktop:" => {
            if let Some((options, probe)) = OPTIONS.take() {
                let app = get!(class("NSApplication"), "sharedApplication");
                let result = start(app, options, probe);
                let done = !matches!(result, Ok(Some(_)));
                STARTED.set(Some(result));
                if done {
                    stop(app)
                }
            }
            return;
        }
        _ => {}
    }
    if matches!(name, "menuWillOpen:" | "menuDidClose:") {
        let view = windows::current();
        if view != 0 {
            tracking::event(view, e, name == "menuWillOpen:");
        }
        return;
    }
    let click = (name == "deskAction:").then(|| get!(e, "tag"));
    if name == "applicationWillTerminate:" {
        windows::shutdown();
        return;
    }
    if click.is_some() && windows::choosing() {
        return;
    }
    // 菜单和应用通知由同一个代理接收，其他事件永远属于发送它的视图。
    let view = if matches!(name, "applicationDidBecomeActive:")
        || (click.is_some() && yes!(e, "isKindOfClass:", class("NSMenuItem")))
    {
        windows::current()
    } else {
        target
    };
    if name == "windowDidBecomeKey:" {
        windows::focus(view);
    }
    if let Some(v) = windows::lookup(view) {
        if let Some(tag) = click {
            ui_log!(
                "mac_menu phase=click tag={tag} deferred={}",
                v.view.try_borrow().is_err()
            );
        }
        v.route(
            click,
            |a| match name {
                "deskTick:" => a.tick(),
                "showControls:" => {
                    a.release();
                    a.controls.toggle();
                }
                "windowWillClose:" => a.quit(),
                "windowDidResignKey:" => {
                    a.release();
                    a.check_video(Instant::now());
                }
                "applicationDidBecomeActive:" | "windowDidBecomeKey:" => {
                    let bar = get!(a.app, "mainMenu");
                    ui_log!(
                        "mac_menu phase=focus groups={} active={} key={} modal={} source={name} space={}",
                        get!(bar, "numberOfItems"),
                        yes!(a.app, "isActive"),
                        yes!(a.win, "isKeyWindow"),
                        get!(a.app, "modalWindow") != 0,
                        yes!(a.win, "isOnActiveSpace")
                    );
                    a.check_video(Instant::now());
                }
                "windowDidChangeOcclusionState:"
                | "windowDidDeminiaturize:"
                | "windowDidMiniaturize:" => a.check_video(Instant::now()),
                "keyUp:" | "keyDown:" | "flagsChanged:" => a.key(name, e),
                _ => a.mouse(name, e),
            },
            App::action,
        );
        windows::retire(view, &v, name == "windowWillClose:");
    }
}
// A modal alert runs a nested event loop while App is mutably borrowed.
extern "C" fn expire_takeover(_: Id, _: Id, timer: Id) {
    let app = get!(class("NSApplication"), "sharedApplication");
    if get!(app, "modalWindow") == get!(timer, "userInfo") {
        say!(app, "abortModal")
    }
}
extern "C" fn close_probe_menu(_: Id, _: Id, timer: Id) {
    say!(get!(timer, "userInfo"), "cancelTrackingWithoutAnimation");
}
extern "C" fn accepts(_: Id, _: Id) -> bool {
    true
}
fn register() -> Id {
    unsafe {
        let c = objc_allocateClassPair(class("NSView"), c"DeskLinkRustView".as_ptr(), 0);
        for name in [
            "deskRestored:",
            "applicationDidFinishLaunching:",
            "startDesktop:",
            "newDesktop:",
            "deskTick:",
            "deskAction:",
            "showControls:",
            "menuWillOpen:",
            "menuDidClose:",
            "windowWillClose:",
            "applicationWillTerminate:",
            "windowDidResignKey:",
            "windowDidBecomeKey:",
            "windowDidChangeOcclusionState:",
            "windowDidDeminiaturize:",
            "windowDidMiniaturize:",
            "applicationDidBecomeActive:",
            "keyDown:",
            "keyUp:",
            "flagsChanged:",
            "mouseDown:",
            "mouseUp:",
            "mouseDragged:",
            "mouseMoved:",
            "rightMouseDown:",
            "rightMouseUp:",
            "rightMouseDragged:",
            "otherMouseDown:",
            "otherMouseUp:",
            "otherMouseDragged:",
            "scrollWheel:",
        ] {
            class_addMethod(c, sel(name), dispatch as *const (), c"v@:@".as_ptr());
        }
        class_addMethod(
            c,
            sel("acceptsFirstMouse:"),
            accepts_first_mouse as *const (),
            c"B@:@".as_ptr(),
        );
        drag::dl_register_drop(c);
        tracking::register(c);
        class_addMethod(
            c,
            sel("closeProbeMenu:"),
            close_probe_menu as *const (),
            c"v@:@".as_ptr(),
        );
        class_addMethod(
            c,
            sel("expireTakeover:"),
            expire_takeover as *const (),
            c"v@:@".as_ptr(),
        );
        class_addMethod(
            c,
            sel("acceptsFirstResponder"),
            accepts as *const (),
            c"B@:".as_ptr(),
        );
        objc_registerClassPair(c);
        c
    }
}
thread_local! {
    // 仅在 AppKit 主线程交接一次，进入模态循环时不持有可变借用。
    static OPTIONS: std::cell::Cell<Option<(Options,u64)>> = const {std::cell::Cell::new(None)};
    static STARTED: std::cell::Cell<Option<Result<Option<SessionStats>>>> = const {std::cell::Cell::new(None)};
}

fn activate(app: Id) {
    // 从命令行直接启动时可能尚未取得前台焦点。
    if !yes!(app, "isActive") {
        say!(app, "activateIgnoringOtherApps:", true);
    }
}
fn stop(app: Id) {
    say!(app, "stop:", 0usize);
    let wake=get!(class("NSEvent"),"otherEventWithType:location:modifierFlags:timestamp:windowNumber:context:subtype:data1:data2:",15usize,Point::default(),0usize,0f64,0isize,0usize,0i16,0isize,0isize);
    if wake != 0 {
        say!(app, "postEvent:atStart:", wake, true)
    }
}
pub fn run(mut o: Options) -> Result<()> {
    let _pool = Pool::new();
    let app = get!(class("NSApplication"), "sharedApplication");
    let probe = setting("UI_PROBE").parse::<u64>().unwrap_or(0);
    yes!(
        app,
        "setActivationPolicy:",
        if probe > 0 { 1isize } else { 0isize }
    );
    if probe > 0 {
        o.sync = false;
        o.direct = true
    }
    // 连接对话框和桌面共用同一个主菜单，保留系统已注册的应用菜单。
    let bar = new("NSMenu");
    group(bar, "DeskLink");
    say!(app, "setMainMenu:", bar);
    say!(bar, "release");
    let view = Owned(get!(
        get!(register(), "alloc"),
        "initWithFrame:",
        rect(1., 1.)
    ));
    say!(app, "setDelegate:", view.0);
    let center = get!(class("NSNotificationCenter"), "defaultCenter");
    say!(
        center,
        "addObserver:selector:name:object:",
        view.0,
        sel("deskRestored:"),
        NSApplicationDidFinishRestoringWindowsNotification,
        0usize
    );
    OPTIONS.set(Some((o, probe)));
    say!(app, "run");
    say!(
        center,
        "removeObserver:name:object:",
        view.0,
        NSApplicationDidFinishRestoringWindowsNotification,
        0usize
    );
    say!(app, "setDelegate:", 0usize);
    OPTIONS.take();
    windows::shutdown();
    let Some(stats) = STARTED.take().unwrap_or(Ok(None))? else {
        return Ok(());
    };
    if probe > 0 {
        let mut s = stats.lock().unwrap();
        s.gaps.sort_unstable();
        let pct = |p: usize| s.gaps.get(s.gaps.len() * p / 100).copied().unwrap_or(0);
        println!(
            "ui submitted={} errors={} skipped={} restored={} p50_us={} p99_us={} max_us={}",
            s.count,
            s.failures,
            s.skips,
            s.shifted,
            pct(50),
            pct(99),
            s.gaps.last().unwrap_or(&0)
        );
        ensure!(
            s.count >= probe && s.failures == 0,
            "UI verification failed"
        )
    }
    Ok(())
}

type SessionStats = Arc<Mutex<Stats>>;

fn high_refresh_screen(screen: Id) -> bool {
    screen != 0
        && yes!(screen, "respondsToSelector:", sel("maximumFramesPerSecond"))
        && get!(screen, "maximumFramesPerSecond") >= 120
}

fn start(app: Id, mut o: Options, probe: u64) -> Result<Option<SessionStats>> {
    let menu_probe = probe > 0 && setting("MENU_PROBE") == "1";
    if !o.direct && !windows::choose(app, get!(app, "mainMenu"), &mut o) {
        return Ok(None);
    }
    let selected_direction = direction_tag(&o.mode);
    let host = crate::mac_menu::host_label(&hosts(&o.addr)?[0]);
    let screen = get!(class("NSScreen"), "mainScreen");
    let area = invoke!(Rect, screen, "visibleFrame").size;
    let auto = o.mode == "auto";
    if auto {
        o.mode = direction(area, "landscape")
    }
    let rotation = o.mode.clone();
    let mut dims = if rotation == "portrait" {
        rect(648., 1152.)
    } else {
        rect(1152., 648.)
    };
    if area.w > 0. && area.h > 0. {
        let f = (area.w / dims.size.w).min(area.h / dims.size.h) * 0.83;
        dims.size.w *= f;
        dims.size.h *= f
    }
    let win = get!(
        alloc("NSWindow"),
        "initWithContentRect:styleMask:backing:defer:",
        dims,
        15usize,
        2usize,
        false
    );
    // 会话窗口只由本次连接创建，不能从上次的桌面或 Space 恢复。
    say!(win, "setRestorable:", false);
    say!(win, "setReleasedWhenClosed:", false);
    say!(win, "setAcceptsMouseMovedEvents:", true);
    say!(win, "setContentMinSize:", Size { w: 320., h: 240. });
    say!(
        win,
        "setBackgroundColor:",
        get!(class("NSColor"), "blackColor")
    );
    let content = Owned(get!(alloc("DeskLinkRustView"), "initWithFrame:", dims));
    let view = content.0;
    say!(win, "setContentView:", view);
    if probe == 0 {
        unsafe { drag::dl_enable_drop(view) }
    }
    say!(win, "setDelegate:", view);
    say!(view, "setWantsLayer:", true);
    let layer = new("AVSampleBufferDisplayLayer");
    ensure!(layer != 0, "display layer unavailable");
    say!(layer, "setFrame:", dims);
    say!(get!(view, "layer"), "addSublayer:", layer);
    let items = windows::items(app);
    let controls = controls::Controls::install(win, view, &items);
    say!(win, "center");
    if let Some(previous) = windows::lookup(windows::current()) {
        if let Some(prev) = previous.view.borrow().as_ref() {
            let r = invoke!(Rect, prev.win, "frame");
            let _ = invoke!(
                Point,
                win,
                "cascadeTopLeftFromPoint:",
                Point {
                    x: r.origin.x + 24.,
                    y: r.origin.y + r.size.h - 24.
                }
            );
        }
    }
    yes!(win, "makeFirstResponder:", view);
    let high_refresh = high_refresh_screen(screen);
    o.high_refresh = high_refresh;
    let board = Clipboard::new(o.sync, probe > 0);
    let Client {
        tx,
        updates,
        frames,
    } = Client::open(o);
    let stats = Arc::new(Mutex::new(Stats {
        gap_limit: if probe > 0 {
            probe.min(216_000) as usize
        } else {
            3600
        },
        ..Stats::default()
    }));
    let frames = Arc::new(Mutex::new(frames));
    render::render(frames.clone(), tx.clone(), stats.clone(), layer);
    let now = Instant::now();
    let timer = get!(
        class("NSTimer"),
        "timerWithTimeInterval:target:selector:userInfo:repeats:",
        0.004f64,
        view,
        sel("deskTick:"),
        0usize,
        true
    );
    say!(
        get!(class("NSRunLoop"), "currentRunLoop"),
        "addTimer:forMode:",
        timer,
        NSRunLoopCommonModes
    );
    let a = App {
        timer,
        host,
        direction: selected_direction,
        app,
        win,
        view,
        layer,
        tx,
        updates,
        stats: stats.clone(),
        board,
        audio: Audio::default(),
        recovering: false,
        ocr: false,
        ocr_active: false,
        watch: crate::resume::Watch::new(now),
        frames,
        activity: None,
        flags: 0,
        wheel: [0.; 2],
        rotation,
        auto,
        changed: now,
        size: dims.size,
        video: Size::default(),
        drag: Default::default(),
        mode: "TCP".into(),
        report: now,
        total: 0,
        bytes: 0,
        until: now,
        probe,
        started: now,
        items,
        controls,
        closing: false,
        tick_at: now,
        display_check: now,
        high_refresh,
        refresh_check: now,
        refresh_changed: now,
        menu_probe,
    };
    a.title("正在连接");
    windows::register(a);
    if probe == 0 {
        say!(win, "makeKeyAndOrderFront:", 0usize);
        activate(app);
        ui_log!(
            "mac_menu phase=desktop active={} key={} space={} running={}",
            yes!(app, "isActive"),
            yes!(win, "isKeyWindow"),
            yes!(win, "isOnActiveSpace"),
            yes!(app, "isRunning")
        );
    }
    Ok(Some(stats))
}
