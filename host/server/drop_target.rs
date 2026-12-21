// Finder 松手时识别 X11 目标。Dolphin 在传输前返回实际落点，客户端不能指定主机路径。
use anyhow::{ensure, Result};
use std::{
    os::unix::ffi::OsStrExt,
    path::PathBuf,
    time::{Duration, Instant},
};
use x11rb::{
    connection::Connection,
    protocol::{xproto::*, Event},
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
    CURRENT_TIME, NONE,
};

#[derive(PartialEq, Debug)]
pub enum Target {
    Folder {
        window: u32,
        x: i16,
        y: i16,
        title: Vec<u8>,
        dolphin: bool,
    },
    Desktop(PathBuf),
}
fn atom(c: &RustConnection, s: &str) -> Result<u32> {
    Ok(c.intern_atom(false, s.as_bytes())?.reply()?.atom)
}
fn prop(c: &RustConnection, w: u32, s: &str) -> Result<Vec<u8>> {
    Ok(
        c.get_property(false, w, atom(c, s)?, AtomEnum::ANY, 0, 1024)?
            .reply()?
            .value,
    )
}
pub fn locate(point: [u16; 2]) -> Result<Option<Target>> {
    let (c, screen) = x11rb::connect(None)?;
    let root = c.setup().roots[screen].root;
    let g = c.get_geometry(root)?.reply()?;
    let pixel = |v: u16, n: u16| ((v as u32 * n.saturating_sub(1) as u32 + 32767) / 65535) as i16;
    let (x, y) = (pixel(point[0], g.width), pixel(point[1], g.height));
    let mut parent = root;
    for _ in 0..12 {
        let window = c.translate_coordinates(root, parent, x, y)?.reply()?.child;
        if window == NONE {
            break;
        }
        let class = prop(&c, window, "WM_CLASS")?;
        let names = class.split(|&b| b == 0);
        if names
            .clone()
            .any(|s| s.eq_ignore_ascii_case(b"plasmashell"))
        {
            let desktop = atom(&c, "_NET_WM_WINDOW_TYPE_DESKTOP")?.to_ne_bytes();
            if prop(&c, window, "_NET_WM_WINDOW_TYPE")?
                .chunks_exact(4)
                .any(|v| v == desktop)
            {
                let out = std::process::Command::new("xdg-user-dir")
                    .arg("DESKTOP")
                    .output()?;
                let dir = PathBuf::from(std::str::from_utf8(&out.stdout)?.trim_end());
                if out.status.success()
                    && dir.is_absolute()
                    && dir.is_dir()
                    && Some(dir.as_os_str()) != std::env::var_os("HOME").as_deref()
                {
                    return Ok(Some(Target::Desktop(dir)));
                }
            }
        }
        let dolphin = names.clone().any(|s| s.eq_ignore_ascii_case(b"dolphin"));
        if names.into_iter().any(|s| {
            [
                b"dolphin".as_slice(),
                b"thunar",
                b"nautilus",
                b"org.gnome.nautilus",
                b"nemo",
                b"pcmanfm-qt",
            ]
            .iter()
            .any(|n| s.eq_ignore_ascii_case(n))
        }) && !prop(&c, window, "XdndAware")?.is_empty()
        {
            return Ok(Some(Target::Folder {
                window,
                x,
                y,
                dolphin,
                title: prop(&c, window, "_NET_WM_NAME")?,
            }));
        }
        parent = window;
    }
    Ok(None)
}

fn uri_list(paths: &[PathBuf]) -> Vec<u8> {
    const HEX: &[u8] = b"0123456789ABCDEF";
    let mut data = vec![];
    for path in paths {
        data.extend_from_slice(b"file://");
        for &b in path.as_os_str().as_bytes() {
            if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
                data.push(b)
            } else {
                data.extend_from_slice(&[b'%', HEX[(b >> 4) as usize], HEX[(b & 15) as usize]])
            }
        }
        data.extend_from_slice(b"\r\n");
    }
    data
}

// 只发布一次性总线名和随机对象路径。收到目标目录时尚未向磁盘写入文件。
pub fn dolphin_directory(target: &Target, point: [u16; 2]) -> Result<PathBuf> {
    resolve_directory(target, point, std::path::Path::new("./desklink-share"))
}
pub fn resolve_directory(
    target: &Target,
    point: [u16; 2],
    helper_path: &std::path::Path,
) -> Result<PathBuf> {
    use std::{
        io::{BufRead, BufReader},
        process::{Command, Stdio},
        sync::mpsc,
        thread,
    };
    let Target::Folder {
        window,
        dolphin: true,
        ..
    } = *target
    else {
        anyhow::bail!("不是 Dolphin")
    };
    let (c, _) = x11rb::connect(None)?;
    let pid = u32::from_ne_bytes(
        prop(&c, window, "_NET_WM_PID")?
            .try_into()
            .map_err(|_| anyhow::anyhow!("无窗口 PID"))?,
    );
    ensure!(pid > 0, "无窗口 PID");
    let path = format!(
        "/DeskLink/drop_{:032x}",
        u128::from_be_bytes(crate::wire::random()?)
    );
    struct Process(std::process::Child);
    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut helper = Process(
        Command::new(helper_path)
            .args(["drop-directory", &pid.to_string(), &path])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let reader = BufReader::new(helper.0.stdout.take().unwrap());
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for line in reader.lines().take(2) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let service = rx.recv_timeout(Duration::from_secs(2))??;
    ensure!(
        service.starts_with(':') && service.len() < 256,
        "无效的总线名称"
    );
    let formats = [
        (
            "application/x-kde-ark-dndextract-service",
            service.as_bytes(),
        ),
        ("application/x-kde-ark-dndextract-path", path.as_bytes()),
    ];
    ensure!(exchange(target, point, &formats)?, "Dolphin 未接受拖放");
    let folder: PathBuf = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(1))??)?;
    ensure!(folder.is_absolute() && folder.is_dir(), "目标不是本地目录");
    Ok(folder.canonicalize()?)
}

pub fn deliver(target: &Target, point: [u16; 2], paths: &[PathBuf]) -> Result<bool> {
    if paths.is_empty() {
        return Ok(false);
    }
    let data = uri_list(paths);
    ensure!(data.len() < 240 * 1024, "拖拽路径过长");
    exchange(target, point, &[("text/uri-list", &data)])
}

fn exchange(target: &Target, point: [u16; 2], formats: &[(&str, &[u8])]) -> Result<bool> {
    let Target::Folder { window, x, y, .. } = *target else {
        return Ok(false);
    };
    if locate(point)?.as_ref() != Some(target) {
        return Ok(false);
    }
    let (c, screen) = x11rb::connect(None)?;
    let root = c.setup().roots[screen].root;
    let source = c.generate_id()?;
    let selection = atom(&c, "XdndSelection")?;
    let types = formats
        .iter()
        .map(|(name, _)| atom(&c, name))
        .collect::<Result<Vec<_>>>()?;
    let targets = atom(&c, "TARGETS")?;
    let copy = atom(&c, "XdndActionCopy")?;
    let status = atom(&c, "XdndStatus")?;
    let finished = atom(&c, "XdndFinished")?;

    c.create_window(
        0,
        source,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::default(),
    )?;
    c.change_property32(
        PropMode::REPLACE,
        source,
        atom(&c, "XdndAware")?,
        AtomEnum::ATOM,
        &[5],
    )?;
    c.change_property32(
        PropMode::REPLACE,
        source,
        atom(&c, "XdndActionList")?,
        AtomEnum::ATOM,
        &[copy],
    )?;
    // Qt can retain XdndSelection after the drop. Only replace a stale
    // owner from this target's X client, with all pointer buttons released.
    let owner = c.get_selection_owner(selection)?.reply()?.owner;
    if owner != NONE {
        if (owner ^ window) & !c.setup().resource_id_mask != 0 {
            return Ok(false);
        }
        for _ in 0..2 {
            if u16::from(c.query_pointer(root)?.reply()?.mask) & 0x1f00 != 0 {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(12));
        }
        let now = c.get_selection_owner(selection)?.reply()?.owner;
        if (now != NONE && now != owner)
            || u16::from(c.query_pointer(root)?.reply()?.mask) & 0x1f00 != 0
        {
            return Ok(false);
        }
    }
    c.set_selection_owner(source, selection, CURRENT_TIME)?;
    if c.get_selection_owner(selection)?.reply()?.owner != source {
        return Ok(false);
    }
    let send = |name: &str, values: [u32; 5]| -> Result<()> {
        let e = ClientMessageEvent::new(32, window, atom(&c, name)?, values);
        c.send_event(false, window, EventMask::NO_EVENT, e)?;
        c.flush()?;
        Ok(())
    };
    send(
        "XdndEnter",
        [
            source,
            5 << 24,
            types[0],
            types.get(1).copied().unwrap_or(0),
            0,
        ],
    )?;
    send(
        "XdndPosition",
        [source, 0, ((x as u32) << 16) | y as u32, CURRENT_TIME, copy],
    )?;
    let mut dropped = false;
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        let Some(event) = c.poll_for_event()? else {
            std::thread::sleep(Duration::from_millis(3));
            continue;
        };
        match event {
            Event::SelectionClear(_) => return Ok(false),
            Event::SelectionRequest(e) if e.selection == selection && e.owner == source => {
                let p = if e.property == NONE {
                    e.target
                } else {
                    e.property
                };
                let property = if let Some(i) = types.iter().position(|&a| a == e.target) {
                    c.change_property8(PropMode::REPLACE, e.requestor, p, e.target, formats[i].1)?;
                    p
                } else if e.target == targets {
                    c.change_property32(PropMode::REPLACE, e.requestor, p, AtomEnum::ATOM, &types)?;
                    p
                } else {
                    NONE
                };
                let reply = SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: e.time,
                    requestor: e.requestor,
                    selection,
                    target: e.target,
                    property,
                };
                c.send_event(false, e.requestor, EventMask::NO_EVENT, reply)?;
                c.flush()?;
            }
            Event::ClientMessage(e) if e.window == source && e.format == 32 => {
                let v = e.data.as_data32();
                if v[0] != window {
                    continue;
                }
                if e.type_ == status && !dropped {
                    if v[1] & 1 == 0 || v[4] != copy {
                        break;
                    }
                    send("XdndDrop", [source, 0, CURRENT_TIME, 0, 0])?;
                    dropped = true;
                } else if e.type_ == finished && dropped {
                    return Ok(v[1] & 1 != 0);
                }
            }
            _ => {}
        }
    }
    if !dropped {
        send("XdndLeave", [source, 0, 0, 0, 0])?
    }
    Ok(false)
}

#[test]
fn uri_encoding() {
    assert_eq!(
        uri_list(&["/tmp/a #%.txt".into(), "/tmp/中".into()]),
        b"file:///tmp/a%20%23%25.txt\r\nfile:///tmp/%E4%B8%AD\r\n"
    );
}
