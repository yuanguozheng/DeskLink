// 主机端独立执行权限策略，不能信任客户端是否隐藏了按钮。
use super::*;
use crate::wire::{self, Cmd};
use anyhow::bail;
use sha2::{Digest, Sha256};
use std::{net::IpAddr, time::SystemTime};

pub(super) fn id(key: &Key) -> String {
    Sha256::digest(key)[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(super) struct Networks(Vec<ipnet::IpNet>);
impl Networks {
    pub(super) fn parse(s: &str) -> Result<Self> {
        let list = s
            .split(',')
            .map(|s| s.trim().parse())
            .collect::<std::result::Result<Vec<_>, _>>()
            .context("DESKLINK_ALLOW 需要逗号分隔的 CIDR")?;
        Ok(Self(list))
    }
    pub(super) fn configured() -> Result<Self> {
        match std::env::var("DESKLINK_ALLOW"){
            Ok(s)=> Self::parse(&s),
            Err(std::env::VarError::NotPresent)=>Self::parse("127.0.0.0/8,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,169.254.0.0/16,::1/128,fc00::/7,fe80::/10"),
            Err(e)=>Err(e.into())
        }
    }
    pub(super) fn allows(&self, ip: IpAddr) -> bool {
        self.0
            .iter()
            .any(|network| network.contains(&ip.to_canonical()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Policy {
    control: bool,
    clipboard: bool,
    pub files: bool,
    audio: bool,
}
impl Policy {
    pub(super) fn parse(value: &str) -> Result<Self> {
        let mut p = Self {
            control: false,
            clipboard: false,
            files: false,
            audio: false,
        };
        if value == "full" {
            return Ok(Self {
                control: true,
                clipboard: true,
                files: true,
                audio: true,
            });
        }
        let mut parts = value.split(',');
        match parts.next() {
            Some("view") => (),
            Some("control") => p.control = true,
            _ => bail!("权限格式 view 或 control，可追加 ,clipboard ,files ,audio，或使用 full"),
        }
        for part in parts {
            match part {
                "clipboard" => p.clipboard = true,
                "files" => p.files = true,
                "audio" => p.audio = true,
                _ => bail!("未知权限"),
            }
        }
        Ok(p)
    }
    pub(super) fn get(d: &Devices, k: &Key) -> Result<Self> {
        ensure!(d.clients.contains(k), "设备未授权");
        Self::parse(d.policies.get(&id(k)).map_or("full", String::as_str))
    }
    // 仅受限会话检查上行命令，视频、音频下行及完整权限会话不经过此解析。
    pub(super) fn forward(self, mut r: impl Read, mut w: impl Write) -> Result<()> {
        if self.control && self.clipboard && self.audio && self.files {
            io::copy(&mut r, &mut w)?;
            return Ok(());
        }
        let mut first = true;
        loop {
            let mut byte = [0];
            r.read_exact(&mut byte)?;
            // 接管确认在二进制帧之前，观看者不能踢出已有连接。
            if first && byte[0] == b'R' {
                ensure!(self.control, "仅观看设备不能接管");
                let mut line = [0u8; 41];
                line[0] = b'R';
                r.read_exact(&mut line[1..])?;
                ensure!(
                    line.starts_with(b"REPLACE ")
                        && line[40] == b'\n'
                        && line[8..40].iter().all(u8::is_ascii_hexdigit),
                    "无效接管请求"
                );
                w.write_all(&line)?;
                first = false;
                continue;
            }
            first = false;
            let (kind, mut b) = wire::read(&mut byte.as_slice().chain(&mut r))?;
            let allow = match kind {
                wire::CONTROL => {
                    let mut cmd: Cmd = serde_json::from_slice(&b)?;
                    match &mut cmd {
                        Cmd::Start {
                            mode,
                            drag,
                            local_cursor,
                            upload_drop,
                            ..
                        } => {
                            *drag &= self.control && self.files;
                            *local_cursor &= self.control;
                            *upload_drop &= self.control && self.files;
                            if !self.control {
                                *mode = "keep".into();
                            }
                            b = serde_json::to_vec(&cmd)?;
                            true
                        }
                        Cmd::Key(..) | Cmd::Mouse(..) | Cmd::Scroll(..) | Cmd::Rotate(_) => {
                            self.control
                        }
                        Cmd::Copy(select) => self.clipboard && (!*select || self.control),
                        Cmd::Sync(_) => self.clipboard,
                        Cmd::Audio(_) => self.audio,
                        Cmd::Auto(_)
                        | Cmd::Release
                        | Cmd::Codec(_)
                        | Cmd::Rate(_)
                        | Cmd::HighRefresh(_)
                        | Cmd::Refresh
                        | Cmd::NoScroll
                        | Cmd::Probe
                        | Cmd::Ack(_)
                        | Cmd::Missing(..)
                        | Cmd::Loss
                        | Cmd::Ping
                        | Cmd::Pong
                        | Cmd::Quit => true,
                        _ => false,
                    }
                }
                wire::CLIP => self.clipboard,
                wire::WRITE | wire::PASTE => self.control && self.clipboard,
                _ => false,
            };
            if allow {
                w.write_all(&((b.len() + 1) as u32).to_be_bytes())?;
                w.write_all(&[kind])?;
                w.write_all(&b)?;
                w.flush()?;
            }
        }
    }
}

pub(super) fn initial() -> Result<String> {
    let value = std::env::var("DESKLINK_GRANT").unwrap_or_else(|_| "full".into());
    Policy::parse(&value)?;
    Ok(value)
}

pub(super) fn audit(event: &str, device: &str, peer: &str) {
    // 单元测试使用临时设备库，禁止写入真实用户审计文件。
    if cfg!(test) {
        return;
    }
    static LOG: Mutex<()> = Mutex::new(());
    let Ok(_guard) = LOG.lock() else { return };
    let Ok(p) = path() else { return };
    let p = p.with_file_name("access.log");
    if fs::symlink_metadata(&p).is_ok_and(|m| !m.is_file()) {
        return;
    }
    if fs::metadata(&p).is_ok_and(|m| m.len() > 512 * 1024) {
        let _ = fs::rename(&p, p.with_extension("old"));
    }
    let mut opt = fs::OpenOptions::new();
    opt.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opt.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    if let Ok(mut f) = opt.open(&p) {
        let time = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let _ = writeln!(f, "{time} {event} {device} {peer}");
    }
}

pub(crate) fn manage(cmd: &str, args: &[String]) -> Result<()> {
    let p = path()?;
    let _lock = transaction(&p)?;
    let mut d = Devices::load(&p)?;
    match (cmd, args) {
        ("--devices", []) => {
            for key in &d.clients {
                let name = id(key);
                println!(
                    "{}  {}",
                    name,
                    d.policies.get(&name).map_or("full", String::as_str)
                );
            }
            if d.clients.is_empty() {
                println!("暂无授权设备")
            }
        }
        ("--revoke", [name]) | ("--allow", [name, _]) => {
            let k = *d
                .clients
                .iter()
                .find(|k| id(k) == *name)
                .context("找不到此设备，请先执行 --devices")?;
            let action = if let Some(value) = args.get(1) {
                Policy::parse(value)?;
                d.policies.insert(name.clone(), value.clone());
                format!("allow={value}")
            } else {
                d.clients.remove(&k);
                d.policies.remove(name);
                "revoke".to_string()
            };
            d.save(&p, false)?;
            audit(&action, name, "local");
            println!("{action} {name}");
        }
        _ => bail!("--devices | --allow 设备ID 权限 | --revoke 设备ID"),
    }
    Ok(())
}

// 只监视授权库的变更。无需占用视频线程，也不轮询系统密钥库。
pub(super) struct Watch(std::sync::mpsc::Sender<()>);
impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}
pub(super) fn watch(p: &Path, peer: Key, socket: &TcpStream) -> Result<(Policy, Watch)> {
    let p = p.to_owned();
    let _lock = transaction(&p)?;
    let data = fs::read(&p)?;
    let policy = Policy::get(&vault::decode(&data)?, &peer)?;
    let fd = socket.try_clone()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut last = data;
        while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
            rx.recv_timeout(Duration::from_secs(1))
        {
            if let Ok(current) = fs::read(&p) {
                if last == current {
                    continue;
                }
                if vault::decode(&current)
                    .and_then(|d| Policy::get(&d, &peer))
                    .is_ok_and(|p| p == policy)
                {
                    last = current;
                    continue;
                }
            }
            let _ = fd.shutdown(Shutdown::Both);
            break;
        }
    });
    Ok((policy, Watch(tx)))
}

#[cfg(any(feature = "linux-gui", windows))]
pub(crate) fn manage_ui(
    ask: impl FnOnce(&str) -> Option<String>,
    mut choose: impl FnMut(&str, &[String]) -> Option<usize>,
) -> String {
    manage_panel(ask, |devices, choices| {
        let mut items = devices.to_vec();
        items.push("设置或修改共享密码…".into());
        let index = choose("授权设备 · 最近地址 / 设备指纹 / 权限", &items)?;
        let action = if index == devices.len() {
            0
        } else {
            choose("修改权限会断开该设备的当前连接", choices)?
        };
        Some((index, action))
    })
}

#[cfg(any(feature = "linux-gui", windows, target_os = "macos"))]
pub(crate) fn manage_panel(
    ask: impl FnOnce(&str) -> Option<String>,
    choose: impl FnOnce(&[String], &[String]) -> Option<(usize, usize)>,
) -> String {
    fn run(
        ask: impl FnOnce(&str) -> Option<String>,
        choose: impl FnOnce(&[String], &[String]) -> Option<(usize, usize)>,
    ) -> Result<&'static str> {
        let p = path()?;
        // 不在等待用户操作时持有设备库锁。提交时再次按指纹核对。
        let d = {
            let _guard = transaction(&p)?;
            Devices::load(&p)?
        };
        let keys: Vec<_> = d.clients.iter().map(id).collect();
        let log = fs::read_to_string(p.with_file_name("access.log")).unwrap_or_default();
        let items = keys
            .iter()
            .map(|k| {
                let last = log.lines().rev().find_map(|line| {
                    let mut f = line.split_whitespace();
                    f.next()?;
                    (f.next()? == "desktop-open" && f.next()? == k)
                        .then(|| f.next()?.parse::<IpAddr>().ok())
                        .flatten()
                });
                format!(
                    "{}  ·  {}  ·  {}",
                    last.map(|v| v.to_string())
                        .unwrap_or_else(|| "未知地址".into()),
                    k,
                    d.policies.get(k).map_or("full", String::as_str)
                )
            })
            .collect::<Vec<_>>();
        let choices = [
            "保持不变",
            "仅观看",
            "观看和键鼠控制",
            "控制与剪贴板",
            "控制与文件传输",
            "控制、剪贴板与文件",
            "全部权限（含音频）",
            "撤销授权",
        ]
        .map(String::from);
        let Some((index, i)) = choose(&items, &choices) else {
            return Ok("");
        };
        if index == keys.len() {
            let Some(value) = ask("设置新共享密码（至少 12 个字符），已授权设备保留")
            else {
                return Ok("");
            };
            password::host::configure(value)?;
            return Ok("共享密码已更新");
        }
        let key = keys.get(index).context("设备选择无效")?;
        match i {
            0 => return Ok(""),
            7 => manage("--revoke", std::slice::from_ref(key))?,
            1..=6 => manage(
                "--allow",
                &[
                    key.clone(),
                    [
                        "view",
                        "control",
                        "control,clipboard",
                        "control,files",
                        "control,clipboard,files",
                        "full",
                    ][i - 1]
                        .into(),
                ],
            )?,
            _ => bail!("无效权限"),
        }
        Ok("已保存设备授权")
    }
    run(ask, choose)
        .map(str::to_owned)
        .unwrap_or_else(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn network_and_permissions() {
        let n = Networks::parse("172.16.0.0/12,fd11::/64").unwrap();
        for a in ["172.16.0.7", "::ffff:172.31.255.10", "fd11::7"] {
            assert!(n.allows(a.parse().unwrap()))
        }
        for a in ["172.32.0.1", "::ffff:192.0.2.7", "fd11:1::7"] {
            assert!(!n.allows(a.parse().unwrap()))
        }
        assert!(Networks::parse("bad").is_err());
        assert!(Policy::parse("view,typo").is_err());
        assert!(Policy::parse("control,files").unwrap().files);
        assert!(!Policy::parse("view").unwrap().files);
    }
    #[test]
    fn limited_commands() {
        let mut raw = Vec::new();
        let commands = [
            Cmd::Start {
                mode: "portrait".into(),
                codec: "hevc".into(),
                limit: 35,
                dynamic: true,
                scroll: false,
                bands: false,
                trace: false,
                burst: false,
                drag: true,
                local_cursor: true,
                upload_drop: true,
                high_refresh: false,
            },
            Cmd::Mouse(1, 2, 1, true),
            Cmd::Scroll(1, 2, 0, 12),
            Cmd::Key(1, true),
            Cmd::Copy(true),
            Cmd::Sync(true),
            Cmd::Rotate("portrait".into()),
            Cmd::Audio(true),
            Cmd::Ack(7),
        ];
        for c in commands {
            let data = serde_json::to_vec(&c).unwrap();
            raw.extend_from_slice(&((data.len() + 1) as u32).to_be_bytes());
            raw.push(wire::CONTROL);
            raw.extend(data)
        }
        for k in [wire::CLIP, wire::WRITE, wire::PASTE] {
            raw.extend_from_slice(&[0, 0, 0, 3, k, 84, 65])
        }
        for (policy, expected) in [
            ("view", 2),
            ("control", 6),
            ("control,clipboard", 11),
            ("control,clipboard,audio", 12),
            ("control,files", 6),
            ("view,audio", 3),
        ] {
            let mut result = vec![];
            let _ = Policy::parse(policy)
                .unwrap()
                .forward(&raw[..], &mut result);
            let mut r = &result[..];
            let mut count = 0;
            while !r.is_empty() {
                let (_, body) = wire::read(&mut r).unwrap();
                if count == 0 {
                    let Cmd::Start {
                        drag,
                        upload_drop,
                        local_cursor,
                        ..
                    } = serde_json::from_slice(&body).unwrap()
                    else {
                        panic!("missing start")
                    };
                    assert_eq!(drag, policy == "control,files");
                    assert_eq!(drag, upload_drop);
                    assert_eq!(local_cursor, policy.starts_with("control"));
                }
                if count == 0 && policy.starts_with("view") {
                    assert!(
                        matches!(serde_json::from_slice::<Cmd>(&body).unwrap(),Cmd::Start{mode,..} if mode=="keep")
                    )
                }
                count += 1
            }
            assert_eq!(count, expected, "{policy}")
        }
        let mut output = vec![];
        let _ = Policy::parse("view").unwrap().forward(
            &b"REPLACE 00000000000000000000000000000000\n"[..],
            &mut output,
        );
        assert!(output.is_empty());
    }
    #[test]
    fn vault_round_trip() {
        let d = Devices {
            password: None,
            secret: [4; 32],
            clients: BTreeSet::new(),
            last: None,
            hosts: BTreeMap::new(),
            policies: BTreeMap::new(),
        };
        let blob = vault::encode(&d).unwrap();
        assert_ne!(blob, vault::encode(&d).unwrap());
        assert_eq!(vault::decode(&blob).unwrap().secret, d.secret);
        assert!(vault::decode(&blob[..blob.len() - 1]).is_err());
        assert!(vault::decode(&serde_json::to_vec(&d).unwrap()).is_err())
    }
}
