//! 标题栏按钮使用普通按钮面板，不经过系统菜单栏的跟踪循环。
use super::objc::*;

pub struct Controls {
    button: Id,
    popover: Owned,
    group: Owned,
    buttons: Vec<(Id, Id)>,
}

fn frame(x: f64, top: f64, w: f64) -> Rect {
    Rect {
        origin: Point {
            x,
            y: 504. - top - 28.,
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
        let content = get!(alloc("NSView"), "initWithFrame:", rect(592., 504.));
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
        let group = Owned(new("NSPopover"));
        say!(group.0, "setBehavior:", 1isize);
        say!(group.0, "setAnimates:", false);
        Self {
            button,
            group,
            popover,
            buttons,
        }
    }

    pub fn close(&self) {
        for pop in [self.popover.0, self.group.0] {
            if yes!(pop, "isShown") {
                say!(pop, "close");
            }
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

    // 与标题栏控制面板共用操作。只复制对应分组的按钮，不改变原菜单或视频图层。
    fn prepare_group(&self, view: Id, menu: Id) -> usize {
        let items: Vec<_> = self
            .buttons
            .iter()
            .filter(|(item, _)| get!(*item, "menu") == menu)
            .collect();
        if items.is_empty() {
            return 0;
        }
        self.update_titles();
        let h = 40. + items.len() as f64 * 30.;
        let controller = new("NSViewController");
        let content = get!(alloc("NSView"), "initWithFrame:", rect(270., h));
        let label = get!(
            class("NSTextField"),
            "labelWithString:",
            get!(menu, "title")
        );
        say!(
            label,
            "setFrame:",
            Rect {
                origin: Point { x: 14., y: h - 28. },
                size: Size { w: 240., h: 20. }
            }
        );
        say!(content, "addSubview:", label);
        for (i, &&(_, source)) in items.iter().enumerate() {
            let b = get!(
                class("NSButton"),
                "buttonWithTitle:target:action:",
                get!(source, "title"),
                view,
                sel("deskAction:")
            );
            say!(b, "setTag:", get!(source, "tag"));
            say!(
                b,
                "setFrame:",
                Rect {
                    origin: Point {
                        x: 8.,
                        y: h - 58. - i as f64 * 30.
                    },
                    size: Size { w: 254., h: 28. }
                }
            );
            say!(content, "addSubview:", b);
        }
        say!(controller, "setView:", content);
        say!(self.group.0, "setContentViewController:", controller);
        say!(content, "release");
        say!(controller, "release");
        items.len()
    }

    pub fn show_group(&self, view: Id, menu: Id, screen: Point) {
        self.close();
        let count = self.prepare_group(view, menu);
        if count == 0 {
            return;
        }
        let window = get!(view, "window");
        let point = invoke!(Point, window, "convertPointFromScreen:", screen);
        let local = invoke!(Point, view, "convertPoint:fromView:", point, 0usize);
        let bounds = invoke!(Rect, view, "bounds");
        let x = local.x.clamp(1., (bounds.size.w - 2.).max(1.));
        let y = if yes!(view, "isFlipped") {
            1.
        } else {
            (bounds.size.h - 2.).max(1.)
        };
        let anchor = Rect {
            origin: Point { x, y },
            size: Size { w: 1., h: 1. },
        };
        say!(
            self.group.0,
            "showRelativeToRect:ofView:preferredEdge:",
            anchor,
            view,
            1usize
        );
        let shown = yes!(self.group.0, "isShown");
        ui_log!(
            "mac_menu phase=fallback group={} shown={shown} actions={count}",
            text(get!(menu, "title"))
        );
        if !shown {
            self.toggle()
        }
    }

    pub fn toggle(&self) {
        if yes!(self.popover.0, "isShown") {
            self.close();
            return;
        }
        self.close();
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
        let mut groups = Vec::new();
        for &(_, item) in items {
            let menu = get!(item, "menu");
            if !groups.contains(&menu) {
                groups.push(menu)
            }
        }
        let mut count = 0;
        let mut group_valid = true;
        for &menu in &groups {
            let n = self.prepare_group(view, menu);
            let content = get!(get!(self.group.0, "contentViewController"), "view");
            let buttons = get!(content, "subviews");
            group_valid &= get!(buttons, "count") == n + 1;
            for i in 1..get!(buttons, "count") {
                let b = get!(buttons, "objectAtIndex:", i);
                let tag = get!(b, "tag");
                group_valid &= items
                    .iter()
                    .any(|&(t, item)| t == tag && get!(item, "menu") == menu)
                    && get!(b, "target") == view
                    && get!(b, "action") == sel("deskAction:")
                    && yes!(b, "isEnabled");
                count += 1;
            }
        }
        ui_log!(
            "mac_menu phase=fallback_probe groups={} actions={count} valid={}",
            groups.len(),
            group_valid && count == items.len()
        );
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
