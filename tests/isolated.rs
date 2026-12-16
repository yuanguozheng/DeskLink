//! Runs only inside scripts/test-session.sh with a dedicated Xvfb and HOME.
use desklink::{session::*, wire::*};
use std::{
    fs,
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
#[test]
#[ignore]
fn session() {
    assert_eq!(std::env::var("DISPLAY").unwrap(), ":186");
    assert!(std::env::var("HOME")
        .unwrap()
        .starts_with("/tmp/desklink-test."));
    let c = Client::open(Options {
        addr: "127.0.0.1".into(),
        mode: "keep".into(),
        codec: "hevc".into(),
        limit: 75,
        tcp: false,
        sync: true,
        direct: true,
        scroll: true,
        probe: 0,
    });
    let frames = c.frames;
    let updates = c.updates;
    let tx = c.tx;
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
    cmd(Cmd::Key(54, true));
    cmd(Cmd::Key(54, false));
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
    cmd(Cmd::Key(55, true));
    cmd(Cmd::Key(55, false));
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
    cmd(Cmd::Quit);
    drop(tx);
    while updates.recv_timeout(Duration::from_secs(1)).is_ok() {}
}
