//! Only the live session test needs scripts/test-session.sh with isolated Xvfb and HOME.
#[path = "../client/mac/keys.rs"]
mod keys;
use desklink::{session::*, wire::*};
use std::{
    fs,
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
// Apple virtual key codes in US keyboard row order, independent of X11.
const ROWS: &[(&[u8], u8)] = &[
    (&[18, 19, 20, 21, 23, 22, 26, 28, 25, 29, 27, 24], 10),
    (&[12, 13, 14, 15, 17, 16, 32, 34, 31, 35, 33, 30], 24),
    (&[0, 1, 2, 3, 5, 4, 38, 40, 37, 41, 39], 38),
    (&[6, 7, 8, 9, 11, 45, 46, 43, 47, 44], 52),
    (&[50], 49),
    (&[42], 51),
    (&[49], 65),
];

#[test]
fn mac_printable_keys() {
    for &(row, first) in ROWS {
        for (i, &mac) in row.iter().enumerate() {
            assert_eq!(keys::KEYS[mac as usize], first + i as u8, "Mac key {mac}");
        }
    }
}

#[test]
fn mac_extended_keys() {
    for (offset, mac) in [105, 107, 113, 106, 64, 79, 80, 90].into_iter().enumerate() {
        assert_eq!(keys::KEYS[mac], 191 + offset as u8);
    }
    assert_eq!(keys::KEYS[10], 94); // ISO extra key
    assert_eq!(keys::KEYS[81], 125); // keypad equals
}

#[test]
#[ignore]
fn session() {
    assert_eq!(std::env::var("DISPLAY").unwrap(), ":186");
    assert!(std::env::var("HOME")
        .unwrap()
        .starts_with("/var/tmp/desklink-test."));
    struct Server(std::process::Child);
    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let addr = std::env::var("DESKLINK_TEST_ADDR").unwrap_or_else(|_| "127.0.0.1".into());
    let launch = || {
        std::env::var("DESKLINK_TEST_SERVER").ok().map(|bin| {
            let server = Server(
                Command::new(bin)
                    .args(["--server", addr.rsplit_once(':').unwrap().1])
                    .spawn()
                    .unwrap(),
            );
            std::thread::sleep(Duration::from_millis(300));
            server
        })
    };
    let mut server = launch();
    let high = std::env::var_os("DESKLINK_TEST_HIGH_REFRESH").is_some();
    let c = Client::open(Options {
        high_refresh: high,
        addr: addr.clone(),
        // Xvfb 无可旋转输出，自动请求竖屏时仍应出画并能重连。
        mode: if server.is_some() { "portrait" } else { "keep" }.into(),
        codec: "hevc".into(),
        limit: 75,
        dynamic: false,
        tcp: false,
        sync: true,
        direct: true,
        scroll: true,
        probe: 0,
    });
    let frames = c.frames;
    let updates = c.updates;
    let tx = c.tx;
    if high {
        for (i, expected) in [true, false, true].into_iter().enumerate() {
            if i > 0 {
                tx.send(Action::Cmd(Cmd::HighRefresh(expected))).unwrap();
            }
            let until = Instant::now() + Duration::from_secs(5);
            let mut count = 0;
            let mut first = Instant::now();
            while count < 121 {
                let f = frames
                    .recv_timeout(until.saturating_duration_since(Instant::now()))
                    .unwrap();
                if f.m.high_refresh != expected {
                    assert_eq!(count, 0);
                    continue;
                }
                if count == 0 {
                    assert!(f.m.key);
                    first = Instant::now();
                }
                count += 1;
            }
            let fps = 120. / first.elapsed().as_secs_f64();
            eprintln!("high_refresh={expected} received_fps={fps:.2}");
            assert!(if expected {
                fps > 90.
            } else {
                fps < 75. && fps > 45.
            });
        }
    }
    std::thread::spawn(move || while frames.recv().is_ok() {});
    let wait = |mut test: Box<dyn FnMut(Update) -> bool>| {
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            let u = updates
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .unwrap();
            if let Update::Closed(s) = u {
                panic!("closed: {s}")
            }
            if test(u) {
                break;
            }
        }
    };
    let cmd = |c| tx.send(Action::Cmd(c)).unwrap();
    wait(Box::new(|u| matches!(u, Update::Mode(_, _, true))));
    if server.is_some() {
        // 首帧交付后强制中断隔离主机。重新建立连接后必须收到新视频才继续输入测试。
        wait(Box::new(|u| matches!(u, Update::VideoActivity(..))));
        let start = Instant::now();
        drop(server.take());
        wait(Box::new(|u| matches!(u, Update::Recovering(true))));
        server = launch();
        assert!(server.is_some());
        wait(Box::new(|u| matches!(u, Update::Recovering(false))));
        wait(Box::new(|u| matches!(u, Update::VideoActivity(..))));
        eprintln!("direct recovery video_ms={}", start.elapsed().as_millis());
    }
    cmd(Cmd::Auto(false));
    wait(Box::new(|u| matches!(u, Update::Mode(_, _, false))));
    cmd(Cmd::Auto(true));
    wait(Box::new(|u| matches!(u, Update::Mode(_, _, true))));
    cmd(Cmd::Codec("fast".into()));
    wait(Box::new(
        |u| matches!(u,Update::Mode(ref c,_,_) if c=="fast"),
    ));
    cmd(Cmd::Rate(25));
    wait(Box::new(|u| matches!(u, Update::Mode(_, 25, _))));
    cmd(Cmd::Mouse(u16::MAX, 0, 1, true));
    cmd(Cmd::Release);
    assert!(Command::new("/usr/bin/python3")
        .args(["client/testdata/share_fixture.py", "pointer"])
        .status()
        .unwrap()
        .success());
    // Verify the Mac mapping through the live media channel, XTest and a
    // focused Qt editor. Both Shift states use the same physical keys.
    let mut typing = Command::new("/usr/bin/python3")
        .args(["client/testdata/share_fixture.py", "typing"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(typing.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), "ready");
    for shift in [false, true] {
        if shift {
            cmd(Cmd::Key(50, true));
        }
        for &(row, _) in ROWS {
            for &mac in row {
                let key = keys::KEYS[mac as usize];
                cmd(Cmd::Key(key, true));
                cmd(Cmd::Key(key, false));
            }
        }
        cmd(Cmd::Release);
    }
    assert!(
        typing.wait().unwrap().success(),
        "Mac keyboard input mismatch"
    );
    let mut edit = Command::new("/usr/bin/python3")
        .args(["client/testdata/share_fixture.py", "edit"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(edit.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(line.trim(), "ready");
    cmd(Cmd::Key(37, true));
    cmd(Cmd::Key(keys::KEYS[8], true));
    cmd(Cmd::Key(keys::KEYS[8], false));
    cmd(Cmd::Release);
    wait(Box::new(
        |u| matches!(u,Update::Clipboard(true,ref b) if b.get(4..)==Some("T远端选中 123".as_bytes())),
    ));
    let mut data = 1u32.to_be_bytes().to_vec();
    data.extend_from_slice("T粘贴验证 456".as_bytes());
    tx.send(Action::Data(CLIP, data)).unwrap();
    wait(Box::new(
        |u| matches!(u,Update::Clipboard(true,ref b) if b==&[0,0,0,1]),
    ));
    cmd(Cmd::Key(37, true));
    cmd(Cmd::Key(keys::KEYS[9], true));
    cmd(Cmd::Key(keys::KEYS[9], false));
    cmd(Cmd::Release);
    assert!(edit.wait().unwrap().success());
    let home = std::path::PathBuf::from(std::env::var("HOME").unwrap());
    let path = home.join("upload.bin");
    let bytes = vec![75; 400000];
    fs::write(&path, &bytes).unwrap();
    tx.send(Action::Files(Some(vec![path]))).unwrap();
    wait(Box::new(|u| {
        if let Update::FilesDone(s) = u {
            assert!(s.contains("已校验"), "{s}");
            return true;
        }
        false
    }));
    assert_eq!(
        fs::read(home.join("Downloads/DeskLink/upload.bin")).unwrap(),
        bytes
    );
    tx.send(Action::Files(None)).unwrap();
    wait(Box::new(|u| match u {
        Update::FilesDone(s) => {
            assert!(s.contains("已校验"), "{s}");
            true
        }
        _ => false,
    }));
    assert_eq!(
        fs::read(home.join("Downloads/DeskLink/upload (1).bin")).unwrap(),
        bytes
    );
    if let Ok(bin) = std::env::var("DESKLINK_TEST_SERVER") {
        let db = home.join(".desklink");
        assert!(fs::read(db.join("devices.vault"))
            .unwrap()
            .starts_with(b"DLVAULT1"));
        assert!(!db.join("devices.json").exists());
        let admin = |args: &[&str]| {
            let result = Command::new(&bin).args(args).output().unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            String::from_utf8(result.stdout).unwrap()
        };
        let list = admin(&["--devices"]);
        let id = list.split_whitespace().next().unwrap();
        assert_eq!(id.len(), 32);
        admin(&["--allow", id, "view"]);
        wait(Box::new(|u| matches!(u, Update::Recovering(true))));
        wait(Box::new(|u| matches!(u, Update::Recovering(false))));
        wait(Box::new(|u| matches!(u, Update::VideoActivity(..))));
        tx.send(Action::Files(None)).unwrap();
        wait(Box::new(
            |u| matches!(u,Update::FilesDone(msg) if !msg.contains("已校验")),
        ));
        admin(&["--revoke", id]);
        wait(Box::new(|u| matches!(u, Update::Recovering(true))));
        assert!(!admin(&["--devices"]).contains(id));
        assert!(fs::read_to_string(db.join("access.log"))
            .unwrap()
            .contains("revoke"));
        eprintln!("vault migration, live downgrade, file denial, live revoke OK");
    }
    cmd(Cmd::Quit);
    drop(tx);
    while updates.recv_timeout(Duration::from_secs(1)).is_ok() {}
}
