//! scripts/test-takeover.sh provides the isolated Xvfb and temporary systemd unit.
use desklink::{session::*, wire::Cmd};
use std::sync::mpsc::Sender;
use std::time::Duration;
fn connect(probe: u32) -> Client {
    Client::open(Options {
        addr: "127.0.0.1".into(),
        mode: "keep".into(),
        codec: "fast".into(),
        limit: 25,
        tcp: true,
        sync: false,
        direct: true,
        scroll: false,
        probe,
    })
}
fn ask(c: &Client) -> Sender<bool> {
    loop {
        match c.updates.recv_timeout(Duration::from_secs(6)).unwrap() {
            Update::Busy(_, peer, reply) => {
                assert_eq!(peer, "192.0.2.14");
                return reply;
            }
            Update::Closed(s) => panic!("expected prompt: {s}"),
            Update::Mode(..) => panic!("unexpected connection"),
            _ => (),
        }
    }
}
fn closed(c: &Client) -> String {
    loop {
        match c.updates.recv_timeout(Duration::from_secs(6)).unwrap() {
            Update::Closed(s) => return s,
            Update::Busy(..) => panic!("unexpected prompt"),
            _ => (),
        }
    }
}
fn invocation() -> String {
    let output = std::process::Command::new("systemctl")
        .args([
            "--user",
            "show",
            "-p",
            "InvocationID",
            "--value",
            &format!("{}.service", std::env::var("DESKLINK_TEST_UNIT").unwrap()),
        ])
        .output()
        .unwrap();
    let id = String::from_utf8(output.stdout).unwrap().trim().to_string();
    assert_eq!(id.len(), 32);
    id
}
#[test]
#[ignore]
fn replacement() {
    assert_eq!(std::env::var("DISPLAY").unwrap(), ":187");
    let unit = std::env::var("DESKLINK_TEST_UNIT").unwrap();
    assert!(unit.starts_with("desklink-claim."));
    assert_eq!(
        std::env::var("DESKLINK_SSH").unwrap(),
        format!("/tmp/{unit}/ssh")
    );
    let first = connect(0);
    first.frames.recv_timeout(Duration::from_secs(5)).unwrap();
    let id = invocation();
    let probe = connect(1);
    assert!(closed(&probe).contains("探测"));
    let cancel = connect(0);
    ask(&cancel).send(false).unwrap();
    assert!(closed(&cancel).is_empty());
    assert_eq!(invocation(), id);
    let delayed = connect(0);
    let stale = ask(&delayed);
    let next = connect(0);
    ask(&next).send(true).unwrap();
    assert!(closed(&first).contains("接管"));
    next.frames.recv_timeout(Duration::from_secs(6)).unwrap();
    let fresh = invocation();
    assert_ne!(id, fresh);
    stale.send(true).unwrap();
    assert!(closed(&delayed).contains("变化"));
    assert_eq!(invocation(), fresh);
    next.send(Cmd::Quit);
}
