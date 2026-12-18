//! 标题栏按钮使用普通按钮面板，不经过系统菜单栏的跟踪循环。
use super::objc::*;

pub struct Controls {
    button: Id,
    popover: Owned,
    buttons: Vec<(Id, Id)>,
}

fn frame(x: f64, top: f64, w: f64) -> Rect {
    Rect {
        origin: Point {
            x,
            y: 570. - top - 28.,
        },
        size: Size { w, h: 28. },
    }
}

impl Controls {
    pub fn install(win: Id, view: Id, items: &[(usize, Id)]) -> Self {
        let button = get!(
            class("NSButton"),
            "buttonWithTitle:target:action:",
            ns("控制"),
            view,
            sel("showControls:")
        );
        say!(button, "setFrame:", rect(68., 26.));
        let accessory = new("NSTitlebarAccessoryViewController");
        say!(accessory, "setLayoutAttribute:", 2isize); // NSLayoutAttributeRight
        say!(accessory, "setView:", button);
        say!(win, "addTitlebarAccessoryViewController:", accessory);
        say!(accessory, "release");

        let popover = Owned(new("NSPopover"));
        let controller = new("NSViewController");
        let content = get!(alloc("NSView"), "initWithFrame:", rect(592., 570.));
        say!(controller, "setView:", content);
        say!(popover.0, "setContentViewController:", controller);
        say!(popover.0, "setBehavior:", 1isize); // NSPopoverBehaviorTransient
        say!(popover.0, "setAnimates:", false);
        say!(controller, "release");
        say!(content, "release");

        // 从实际菜单取标题、分组和动作，避免两套入口各自维护功能列表。
        let mut buttons = Vec::new();
        for (column, groups) in [[2, 10, 14], [23, 1012, 1]].iter().enumerate() {
            let x = 12. + column as f64 * 288.;
            let mut y = 6.;
            for first in groups {
                let Some(&(_, item)) = items.iter().find(|(tag, _)| tag == first) else {
                    continue;
                };
                let menu = get!(item, "menu");
                let label = get!(
                    class("NSTextField"),
                    "labelWithString:",
                    get!(menu, "title")
                );
                say!(label, "setFrame:", frame(x + 6., y, 268.));
                say!(content, "addSubview:", label);
                y += 26.;
                let cols = if *first == 1012 { 3 } else { 1 };
                let width = 280. / cols as f64;
                let mut count = 0usize;
                for &(tag, it) in items.iter().filter(|(_, it)| get!(*it, "menu") == menu) {
                    let b = get!(
                        class("NSButton"),
                        "buttonWithTitle:target:action:",
                        get!(it, "title"),
                        view,
                        sel("deskAction:")
                    );
                    say!(b, "setTag:", tag);
                    say!(
                        b,
                        "setFrame:",
                        frame(
                            x + (count % cols) as f64 * width,
                            y + (count / cols) as f64 * 30.,
                            width
                        )
                    );
                    say!(content, "addSubview:", b);
                    buttons.push((it, b));
                    count += 1;
                }
                y += count.div_ceil(cols) as f64 * 30. + 6.;
            }
        }
        Self {
            button,
            popover,
            buttons,
        }
    }

    pub fn close(&self) {
        if yes!(self.popover.0, "isShown") {
            say!(self.popover.0, "close");
        }
    }

    fn update_titles(&self) {
        for &(item, b) in &self.buttons {
            let title = get!(item, "title");
            let title = if get!(item, "state") == 1 {
                ns(&format!("✓ {}", text(title)))
            } else {
                title
            };
            say!(b, "setTitle:", title);
        }
    }

    pub fn toggle(&self) {
        if yes!(self.popover.0, "isShown") {
            self.close();
            return;
        }
        self.update_titles();
        say!(
            self.popover.0,
            "showRelativeToRect:ofView:preferredEdge:",
            invoke!(Rect, self.button, "bounds"),
            self.button,
            1usize
        );
        ui_log!(
            "mac_menu phase=controls shown={} actions={}",
            yes!(self.popover.0, "isShown"),
            self.buttons.len()
        );
    }

    pub fn probe(&self, items: &[(usize, Id)], view: Id) {
        let valid = self.buttons.len() == items.len()
            && items.iter().all(|&(tag, item)| {
                self.buttons.iter().any(|&(it, b)| {
                    item == it
                        && get!(b, "tag") == tag
                        && get!(b, "target") == view
                        && get!(b, "action") == sel("deskAction:")
                        && yes!(b, "isEnabled")
                })
            });
        // 隐藏测试中用“锁定当前方向”检查按钮派发，不向主机发送旋转请求。
        let sent = valid
            && self.buttons.iter().any(|&(_, b)| {
                get!(b, "tag") == 6
                    && yes!(b, "sendAction:to:", get!(b, "action"), get!(b, "target"))
            });
        ui_log!(
            "mac_menu phase=controls_probe valid={valid} actions={} attached={} sent={sent}",
            self.buttons.len(),
            get!(self.button, "window") != 0
        );
    }
}
