//! scripts/test-takeover.sh provides the isolated Xvfb and temporary systemd unit.
use desklink::{session::*, wire::Cmd};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

fn wait_until(timeout: u64, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < Duration::from_secs(timeout),
            "session cleanup timed out"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn handshake() -> Child {
    let mut child = Command::new(std::env::var("DESKLINK_SSH").unwrap())
        .args(["x870.abcdef12", "49215"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let r = child.stdout.as_mut().unwrap();
    assert!(unsafe { libc::fcntl(r.as_raw_fd(), libc::F_SETPIPE_SZ, 4096) } > 0);
    let mut magic = [0; desklink::wire::MAGIC.len()];
    r.read_exact(&mut magic).unwrap();
    assert_eq!(&magic, desklink::wire::MAGIC);
    let (_, hello) = desklink::wire::read(r).unwrap();
    assert!(matches!(
        serde_json::from_slice::<Cmd>(&hello).unwrap(),
        Cmd::Hello { .. }
    ));
    child
}

// Keep the client alive with both pipes open but stop consuming the video.
fn stalled() -> (Child, desklink::wire::Output) {
    let mut child = handshake();
    let out = desklink::wire::output(child.stdin.take().unwrap());
    desklink::wire::control(
        &out,
        &Cmd::Start {
            mode: "keep".into(),
            codec: "fast".into(),
            limit: 25,
            dynamic: true,
            scroll: false,
            bands: false,
            trace: false,
            burst: false,
            drag: false,
            local_cursor: false,
            upload_drop: false,
            high_refresh: false,
        },
    )
    .unwrap();

    // Keep stdin open until the old process is reaped.
    (child, out)
}

fn connect(probe: u32) -> Client {
    Client::open(Options {
        high_refresh: false,
        addr: "127.0.0.1".into(),
        mode: "keep".into(),
        codec: "fast".into(),
        limit: 25,
        dynamic: false,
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
    let pending = connect(0);
    let decision = ask(&pending);
    next.send(Cmd::Quit);
    let runtime = std::path::PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap()).join(unit);
    wait_until(5, || !runtime.exists());
    decision.send(true).unwrap();
    pending
        .frames
        .recv_timeout(Duration::from_secs(5))
        .expect("owner exited while confirming");
    pending.send(Cmd::Quit);
    wait_until(5, || !runtime.exists());
    let mut starting = handshake();
    let early = connect(0);
    let confirm = ask(&early);
    let start = Instant::now();
    confirm.send(true).unwrap();
    early
        .frames
        .recv_timeout(Duration::from_secs(3))
        .expect("takeover before Start");
    eprintln!("handshake takeover_ms={}", start.elapsed().as_millis());
    wait_until(2, || starting.try_wait().unwrap().is_some());
    early.send(Cmd::Quit);
    wait_until(5, || !runtime.exists());
    let (mut stuck, _writer) = stalled();
    std::thread::sleep(Duration::from_millis(900));
    assert!(stuck.try_wait().unwrap().is_none());
    let replacement = connect(0);
    let confirm = ask(&replacement);
    let start = Instant::now();
    confirm.send(true).unwrap();
    replacement
        .frames
        .recv_timeout(Duration::from_secs(6))
        .expect("blocked takeover");
    eprintln!("stalled takeover_ms={}", start.elapsed().as_millis());
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "normal cleanup required forced termination"
    );
    wait_until(2, || stuck.try_wait().unwrap().is_some());
    replacement.send(Cmd::Quit);
    wait_until(5, || !runtime.exists());
    let (mut abandoned, _writer) = stalled();
    let start = Instant::now();
    wait_until(10, || abandoned.try_wait().unwrap().is_some());
    wait_until(3, || !runtime.exists());
    eprintln!("abandoned cleanup_ms={}", start.elapsed().as_millis());
    assert!(start.elapsed() >= Duration::from_secs(4));

    // The SSH relay may continue consuming stdout even when the client stops
    // acknowledging frames. Replayed ACKs and other traffic are not progress.
    let (mut half, writer) = stalled();
    let mut stream = half.stdout.take().unwrap();
    loop {
        let (kind, data) = desklink::wire::read(&mut stream).unwrap();
        if kind == desklink::wire::VIDEO {
            assert_eq!(u32::from_be_bytes(data[..4].try_into().unwrap()), 1);
            break;
        }
    }
    let drain =
        std::thread::spawn(move || std::io::copy(&mut stream, &mut std::io::sink()).unwrap());
    let start = Instant::now();
    while half.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(11) {
        if desklink::wire::control(&writer, &Cmd::Ack(1)).is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(
        half.try_wait().unwrap().is_some() || start.elapsed() < Duration::from_secs(11),
        "no ACK progress but session still owns desktop"
    );
    wait_until(2, || half.try_wait().unwrap().is_some());
    assert!(drain.join().unwrap() > 0);
    wait_until(3, || !runtime.exists());
    eprintln!("no_ack cleanup_ms={}", start.elapsed().as_millis());
    assert!(start.elapsed() >= Duration::from_secs(6));
}
