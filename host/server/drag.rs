//! 只监听本次受控左键拖拽产生的 XdndSelection，独立连接不阻塞采集和输入。
use anyhow::Result;
use desklink::{
    files::valid,
    wire::{control, Output},
};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use x11rb::{
    connection::Connection,
    protocol::{
        xfixes::{ConnectionExt as _, SelectionEventMask},
        xproto::{ConnectionExt as _, CreateWindowAux, WindowClass},
        Event,
    },
};

pub use desklink::offers::Offers;
fn files(data: &[u8]) -> Option<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for line in std::str::from_utf8(data)
        .ok()?
        .lines()
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
    {
        let raw = line.strip_prefix("file://")?;
        if !raw.starts_with('/') || raw.contains(['?', '#']) || paths.len() >= 256 {
            return None;
        }
        let mut bytes = Vec::new();
        let mut it = raw.bytes();
        while let Some(b) = it.next() {
            bytes.push(if b == b'%' {
                let a = (it.next()? as char).to_digit(16)?;
                let b = (it.next()? as char).to_digit(16)?;
                (a * 16 + b) as u8
            } else {
                b
            });
        }
        let path = PathBuf::from(String::from_utf8(bytes).ok()?);
        if !valid(path.file_name()?.to_str()?) || desklink::files::transferable(&path).is_err() {
            return None;
        }
        paths.push(path);
    }
    (!paths.is_empty()).then_some(paths)
}
pub fn watch(out: Output, held: Arc<AtomicBool>, offers: Offers) -> Result<()> {
    let (c, screen) = x11rb::connect(None)?;
    c.xfixes_query_version(2, 0)?.reply()?;
    let root = c.setup().roots[screen].root;
    use x11rb::{
        protocol::xproto::{
            AtomEnum, ClientMessageEvent, ConfigureWindowAux, EventMask, PropMode, StackMode,
        },
        wrapper::ConnectionExt as _,
    };
    let mut edges = Vec::new();
    let atom = |name: &[u8]| -> Result<u32> { Ok(c.intern_atom(false, name)?.reply()?.atom) };
    let sel = atom(b"XdndSelection")?;
    let uri = atom(b"text/uri-list")?;
    let prop = atom(b"DESKLINK_DRAG")?;
    let aware = atom(b"XdndAware")?;
    let position = atom(b"XdndPosition")?;
    let status = atom(b"XdndStatus")?;
    for _ in 0..4 {
        let w = c.generate_id()?;
        c.create_window(
            0,
            w,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::default().override_redirect(1),
        )?
        .check()?;
        c.change_property32(PropMode::REPLACE, w, aware, AtomEnum::ATOM, &[5])?;
        edges.push(w);
    }
    c.xfixes_select_selection_input(edges[0], sel, SelectionEventMask::SET_SELECTION_OWNER)?
        .check()?;
    let mut owner = 0;
    let mut sent = false;
    let mut mapped = false;
    loop {
        // 只有窗口边缘用于跨桌面拖放。拖动结束即撤掉接收区，不影响普通键鼠输入。
        if mapped && (owner == 0 || !held.load(Ordering::Acquire)) {
            for &edge in &edges {
                c.unmap_window(edge)?;
            }
            c.flush()?;
            mapped = false;
            owner = 0;
        }
        let event = if mapped {
            if let Some(event) = c.poll_for_event()? {
                event
            } else {
                use std::os::fd::AsRawFd;
                let mut fd = libc::pollfd {
                    fd: c.stream().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                unsafe {
                    libc::poll(&mut fd, 1, 16);
                }
                continue;
            }
        } else {
            c.wait_for_event()?
        };
        match event {
            Event::XfixesSelectionNotify(e) if e.selection == sel => {
                owner = e.owner;
                sent = false;
                if owner == 0 || !held.load(Ordering::Acquire) {
                    continue;
                }
                let geo = c.get_geometry(root)?.reply()?;
                let (w, h) = (geo.width as u32, geo.height as u32);
                let b = 32.min(w / 4).min(h / 4);
                for (&edge, (x, y, width, height)) in edges.iter().zip([
                    (0, 0, w, b),
                    (0, h - b, w, b),
                    (0, b, b, h - 2 * b),
                    (w - b, b, b, h - 2 * b),
                ]) {
                    c.configure_window(
                        edge,
                        &ConfigureWindowAux::default()
                            .x(x as i32)
                            .y(y as i32)
                            .width(width)
                            .height(height)
                            .stack_mode(StackMode::ABOVE),
                    )?;
                    c.map_window(edge)?;
                }
                mapped = true;
                c.flush()?;
            }
            Event::ClientMessage(e)
                if mapped && e.type_ == position && edges.contains(&e.window) =>
            {
                let data = e.data.as_data32();
                let src = data[0];
                if !sent {
                    c.convert_selection(e.window, sel, uri, prop, data[3])?;
                }
                let reply = ClientMessageEvent::new(32, src, status, [e.window, 2, 0, 0, 0]);
                c.send_event(false, src, EventMask::NO_EVENT, reply)?;
                c.flush()?;
            }
            Event::SelectionNotify(e)
                if mapped
                    && !sent
                    && e.selection == sel
                    && edges.contains(&e.requestor)
                    && e.property == prop
                    && e.target == uri =>
            {
                let w = e.requestor;
                let data = c.get_property(true, w, prop, uri, 0, 65536)?.reply()?;
                if data.bytes_after != 0
                    || data.format != 8
                    || data.type_ != uri
                    || !held.load(Ordering::Acquire)
                {
                    continue;
                }
                let Some(paths) = files(&data.value) else {
                    continue;
                };
                if c.get_selection_owner(sel)?.reply()?.owner != owner
                    || !held.load(Ordering::Acquire)
                {
                    continue;
                }
                if let Ok(offer) = offers.offer(paths) {
                    control(&out, &offer)?;
                }
                sent = true;
            }
            _ => (),
        }
    }
}
#[test]
fn only_local_dragged_files_once() {
    let dir = std::env::temp_dir().join(format!("dl-drag-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("a b.txt");
    std::fs::write(&f, b"test").unwrap();
    let list =
        files(format!("#item\r\nfile://{}/a%20b.txt\r\n", dir.display()).as_bytes()).unwrap();
    let offers = Offers::default();
    let id = offers.insert(list).unwrap();
    assert!(offers.take(id, 1).is_err());
    assert_eq!(offers.take(id, 0).unwrap(), f);
    assert!(offers.take(id, 0).is_err());
    for bad in [
        b"file://host/etc/passwd".as_slice(),
        b"https://example.org/file",
        b"file:///",
        b"file:///bad%GG",
    ] {
        assert!(files(bad).is_none())
    }
    std::fs::remove_file(f).unwrap();
    std::fs::remove_dir(dir).unwrap();
}
