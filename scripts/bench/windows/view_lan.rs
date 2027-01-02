// SPDX-License-Identifier: GPL-3.0-or-later
//! 可选的合成视频测试通道，不读取桌面或磁盘上的密钥，
//! 不通过输入、剪贴板、配对和文件服务协议传输数据。
use super::{handshake, Guard};
use crate::wire::*;
use anyhow::Result;
use std::{io::Read, net::TcpStream};

pub(crate) fn pipe(tcp: TcpStream, initiator: bool) -> Result<(Guard, impl Read + Send, Output)> {
    let s = handshake(tcp, initiator, &random()?)?;
    Ok((s.guard, s.r, output(s.w)))
}

#[cfg(target_os = "macos")]
fn sample(tcp: &TcpStream, origin: std::time::Instant, took: u128) {
    use std::os::fd::AsRawFd;
    // Darwin 将 TFO 位域放在一个 u32 中，当前 libc 绑定展开了位域，
    // 导致后续 64 位计数器的位置出现偏移。
    #[repr(C)]
    struct Info {
        fields: [u32; 14],
        counters: [u64; 7],
    }
    unsafe {
        let mut state = std::mem::zeroed::<Info>();
        let mut len = std::mem::size_of_val(&state) as libc::socklen_t;
        if libc::getsockopt(
            tcp.as_raw_fd(),
            libc::IPPROTO_TCP,
            libc::TCP_CONNECTION_INFO,
            (&mut state as *mut Info).cast(),
            &mut len,
        ) == 0
            && len >= 80
        {
            eprintln!("relay us={} took_us={} rtt={} rto={} buffered={} sent={} retransmitted={} cwnd={} wnd={}",
                origin.elapsed().as_micros(),took,state.fields[11],state.fields[3],state.fields[8],
                state.counters[1],state.counters[2],state.fields[6],state.fields[7]);
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "one test peer and an explicitly supplied synthetic fixture"]
fn send_pattern() -> Result<()> {
    use crate::{
        link::Link,
        session::setting,
        video::{Frame, Meta},
    };
    use anyhow::ensure;
    use std::io::Write;
    use std::{
        net::{IpAddr, SocketAddr, TcpListener},
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };
    let local: SocketAddr = setting("VIEW_LISTEN").parse()?;
    let peer: IpAddr = setting("VIEW_PEER").parse()?;
    ensure!(
        !local.ip().is_unspecified() && !peer.is_unspecified(),
        "explicit addresses required"
    );
    let path = setting("VIEW_FILE");
    ensure!(
        matches!(path.as_str(), "test-hevc.frames" | "test-avc.frames"),
        "generated fixture required"
    );
    let hevc = path.contains("hevc");
    let live = setting("VIEW_LIVE") == "1";
    let bytes = if live {
        Vec::new()
    } else {
        std::fs::read(path)?
    };
    let mut records = bytes.as_slice();
    let mut frames = Vec::new();
    let picture = move |index: usize, h: u32, data: Vec<u8>| -> Result<Frame> {
        let mut header = [0; 14];
        header[..4].copy_from_slice(&(index as u32 + 1).to_be_bytes());
        header[4..8].copy_from_slice(&(data.len() as u32).to_be_bytes());
        header[8..10].copy_from_slice(&3840u16.to_be_bytes());
        header[10..12].copy_from_slice(&2160u16.to_be_bytes());
        header[12] = (h >> 31) as u8 | ((hevc as u8) << 1);
        header[13] = 75;
        Ok(Frame {
            m: Meta::parse(&header)?,
            data,
            arrived: Instant::now(),
        })
    };
    while records.len() >= 4 {
        let h = be32(records);
        let n = (h & 0x7fff_ffff) as usize;
        ensure!(n > 0 && n <= MAX_FRAME && records.len() >= n + 4);
        frames.push(picture(frames.len(), h, records[4..4 + n].to_vec())?);
        records = &records[4 + n..];
    }
    ensure!(live || (records.is_empty() && !frames.is_empty() && frames[0].m.key));
    let seconds = match setting("VIEW_SECONDS").as_str() {
        "" => 22,
        duration => duration.parse::<usize>()?,
    };
    ensure!(
        (1..=70).contains(&seconds),
        "test duration exceeds the Windows watchdog"
    );
    let count = if live { seconds * 60 * 3 } else { frames.len() };
    let socket = TcpListener::bind(local)?;
    socket.set_nonblocking(true)?;
    let until = Instant::now() + Duration::from_secs(165);
    let tcp = loop {
        ensure!(Instant::now() < until, "test connection timed out");
        match socket.accept() {
            Ok((s, remote)) if remote.ip() == peer => break s,
            Ok((_, remote)) => anyhow::bail!("unexpected fixture source {}", remote.ip()),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20))
            }
            Err(e) => return Err(e.into()),
        }
    };
    drop(socket);
    tcp.set_nonblocking(false)?;
    let measurement = tcp.try_clone()?;
    let (_guard, mut rx, out) = pipe(tcp, false)?;
    let origin = Instant::now();
    let key = random()?;
    let (mut link, port) = Link::bind_media(&key);
    let mut opts = [0; 2];
    rx.read_exact(&mut opts)?;
    link.configure(75, true);
    link.trace = true;
    link.auto = opts[0] != 0;
    link.burst = opts[1] != 0;
    for _ in 0..24 {
        let mut b = [0];
        rx.read_exact(&mut b)?;
        out.lock()
            .unwrap()
            .write_all(&(origin.elapsed().as_micros() as u64).to_be_bytes())?;
    }
    {
        let mut w = out.lock().unwrap();
        w.write_all(&key)?;
        w.write_all(&port.to_be_bytes())?;
        w.write_all(&(count as u32).to_be_bytes())?;
    }
    // 与 Mac 桌面转发进程一致，每次缓存一条加密记录，
    // 让短帧头和对应载荷可以一起交给写入端。
    let relay = TcpListener::bind(("127.0.0.1", 0))?;
    let sender = TcpStream::connect(relay.local_addr()?)?;
    let (mut local, source) = relay.accept()?;
    ensure!(source == sender.local_addr()?);
    drop(relay);
    sender.set_nodelay(true)?;
    let forward = thread::spawn(move || -> std::io::Result<()> {
        let pace = setting("VIEW_RELAY_MBPS").parse::<u64>().unwrap_or(0);
        let mut buf = vec![0; if pace > 0 { 32768 } else { 65519 }];
        let mut writer = out.lock().unwrap();
        let mut last = Instant::now();
        let mut next = Instant::now();
        let mut base = Clock { numer: 0, denom: 0 };
        unsafe {
            libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
            mach_timebase_info(&mut base);
        }
        loop {
            let n = local.read(&mut buf)?;
            if n == 0 {
                return Ok(());
            }
            if pace > 0 && n >= 4096 {
                let wait = next.saturating_duration_since(Instant::now());
                if wait > Duration::from_micros(70) && base.numer > 0 {
                    let ns = wait.as_nanos() as u64 - 60_000;
                    unsafe {
                        mach_wait_until(
                            mach_absolute_time()
                                + ns * u64::from(base.denom) / u64::from(base.numer),
                        );
                    }
                }
                while Instant::now() < next {
                    std::hint::spin_loop();
                }
            }
            let start = Instant::now();
            if pace > 0 {
                next = start + Duration::from_nanos(n as u64 * 8000 / pace);
            }
            writer.write_all(&buf[..n])?;
            let took = start.elapsed().as_micros();
            if took > 4000 || last.elapsed() >= Duration::from_millis(200) {
                sample(&measurement, origin, took);
                last = Instant::now();
            }
        }
    });
    let out = output(sender);
    // 和桌面主机一样，反馈和画面到达时都唤醒发送线程。
    // 如果阻塞等下一帧再取控制消息，补包会额外等待一个编码周期。
    enum Input {
        Frame(Result<Frame>),
        Control(Cmd, Instant),
        Closed,
    }
    let (producer_tx, events) = mpsc::sync_channel(6);
    let tx = producer_tx.clone();
    // 复现 UDP 正常时控制流的延迟。仅暂停测试接收线程，
    // 保持实际编码和分批发送继续运行。
    let stall_at = setting("VIEW_STALL_AT").parse::<u32>().ok();
    let stall_ms = if setting("VIEW_VIDEO_ACK") == "1" {
        // 只延迟可靠回执。让前后都有足够的带编号视频可以对照。
        let first = stall_at.ok_or_else(|| anyhow::anyhow!("video test requires VIEW_STALL_AT"))?;
        ensure!(setting("VIEW_RETURN_GAP") != "1");
        ensure!(live && first as usize > 2 * count / 3 && first as usize + 180 < count);
        1580
    } else if setting("VIEW_RETURN_GAP") == "1" {
        // 同时停收 75 帧主路回程。正向视频和备路的往返验证继续运行。
        let first = stall_at
            .filter(|n| (120..=900).contains(n))
            .ok_or_else(|| anyhow::anyhow!("return test requires VIEW_STALL_AT in 120..=900"))?;
        link.test_return_gap = Some(first..first + 75);
        eprintln!("fixture_return first={first} frames=75");
        1250
    } else {
        128
    };
    let pause_burst_at = setting("VIEW_PAUSE_BURST_AT").parse::<u32>().ok();
    thread::spawn(move || {
        while let Ok((CONTROL, b)) = read(&mut rx) {
            let Ok(c) = serde_json::from_slice::<Cmd>(&b) else {
                break;
            };
            if matches!(c, Cmd::Ack(id) if stall_at == Some(id)) {
                eprintln!("fixture_ack stall_ms={stall_ms} id={}", stall_at.unwrap());
                thread::sleep(Duration::from_millis(stall_ms));
            }
            if tx.send(Input::Control(c, Instant::now())).is_err() {
                return;
            }
        }
        let _ = tx.send(Input::Closed);
    });
    // 匹配前台服务质量，按绝对截止时间驱动离线数据源。
    // 测试机的普通定时等待曾被合并，延后超过 7 ms。
    #[repr(C)]
    struct Clock {
        numer: u32,
        denom: u32,
    }
    extern "C" {
        fn mach_wait_until(deadline: u64) -> i32;
        fn mach_absolute_time() -> u64;
        fn mach_timebase_info(tb: *mut Clock) -> i32;
    }
    let mut tb = Clock { numer: 0, denom: 0 };
    let ticks = unsafe {
        ensure!(mach_timebase_info(&mut tb) == 0 && tb.numer > 0);
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
        mach_absolute_time()
    };
    let mut epoch = Instant::now() + Duration::from_millis(600);
    eprintln!(
        "clock ticks={ticks} origin_us={} numer={} denom={}",
        origin.elapsed().as_micros(),
        tb.numer,
        tb.denom
    );
    let mut source_log = None;
    let mut generator = if live {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        thread::sleep(Duration::from_millis(500));
        let mut process = Command::new("./pattern")
            .arg("test.mp4")
            .arg((count / 3).to_string())
            .arg(if hevc { "hevc" } else { "avc" })
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let errors = process.stderr.take().unwrap();
        source_log = Some(thread::spawn(move || {
            for line in BufReader::new(errors).lines().map_while(Result::ok) {
                eprintln!("{line}");
            }
        }));
        Some(process)
    } else {
        None
    };
    let reader = generator.as_mut().map(|producer| {
        let mut pipe = producer.stdout.take().unwrap();
        thread::spawn(move || {
            for i in 0..count {
                let frame = (|| {
                    let mut hdr = [0; 4];
                    pipe.read_exact(&mut hdr)?;
                    let h = be32(&hdr);
                    let size = (h & 0x7fffffff) as usize;
                    ensure!((1..=MAX_FRAME).contains(&size));
                    let mut data = vec![0; size];
                    pipe.read_exact(&mut data)?;
                    picture(i, h, data)
                })();
                let failed = frame.is_err();
                if producer_tx.send(Input::Frame(frame)).is_err() || failed {
                    break;
                }
            }
        })
    });
    let mut replay = frames.into_iter();
    let mut last_key = origin;
    let mut last_change = origin;
    let mut current = 75;
    let mut need_key = false;
    let mut long_gop = false;
    let mut losses = 0;
    let mut repairs = 0;
    let mut requested = 0;
    let mut last_mode = None;
    for i in 0..count {
        let ns = 600_000_000 + (i as u64) * 1_000_000_000 / 60;
        let end = ticks + ns * u64::from(tb.denom) / u64::from(tb.numer);
        if !live {
            unsafe {
                mach_wait_until(end - 240_000 * u64::from(tb.denom) / u64::from(tb.numer));
                while mach_absolute_time() < end {
                    std::hint::spin_loop();
                }
            }
        }
        let frame = loop {
            let event = if live {
                // 采集源稀疏时与桌面主机一样及时处理回包。每轮共用原有超时，
                // 不能因为处理探测而无限等待停止交付的生产端。
                let end = Instant::now() + Duration::from_secs(10);
                loop {
                    let remaining = end.saturating_duration_since(Instant::now());
                    ensure!(!remaining.is_zero(), "test producer timeout");
                    match events.recv_timeout(link.poll_idle_path(remaining)) {
                        Ok(item) => break item,
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            anyhow::bail!("test peer disconnected")
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    }
                }
            } else {
                match events.try_recv() {
                    Ok(event) => event,
                    Err(mpsc::TryRecvError::Empty) => break replay.next().unwrap(),
                    Err(_) => anyhow::bail!("test peer disconnected"),
                }
            };
            match event {
                Input::Frame(frame) => break frame?,
                Input::Control(Cmd::Ack(id), now) => link.ack(id, now),
                Input::Control(Cmd::Probe, _) => link.probe(),
                Input::Control(Cmd::Missing(id, indices), received) => {
                    repairs += indices.len();
                    eprintln!(
                        "tx_repair id={id} count={} before={} queued_us={}",
                        indices.len(),
                        i + 1,
                        received.elapsed().as_micros()
                    );
                    link.repair(&out, id, indices)?;
                }
                Input::Control(Cmd::Loss, _) => {
                    losses += 1;
                    need_key = true;
                    link.fallback();
                }
                Input::Control(Cmd::Refresh, _) => {
                    requested += 1;
                    need_key = true;
                }
                Input::Control(..) => (),
                Input::Closed => anyhow::bail!("test peer disconnected"),
            }
        };
        if live && i == 0 {
            epoch = frame.arrived;
        }
        let deadline = epoch + Duration::from_nanos((i as u64) * 1_000_000_000 / 60);
        let size = frame.m.size;
        if let Some(producer) = &mut generator {
            let input = producer.stdin.as_mut().unwrap();
            if i + 3 < count && long_gop != link.longer_interval() {
                long_gop = link.longer_interval();
                input.write_all(&[if long_gop { 1 } else { 2 }])?;
            }
            if frame.m.key {
                need_key = false;
            }
            if need_key && last_key.elapsed() >= Duration::from_millis(250) {
                input.write_all(&[0])?;
                last_key = Instant::now();
                need_key = false;
            }
            if i + 3 < count
                && current != link.budget
                && last_change.elapsed() >= Duration::from_millis(250)
            {
                current = link.budget;
                input.write_all(&[current])?;
                last_change = Instant::now();
            }
        }
        let begin = Instant::now();
        let keyframe = frame.m.key;
        if pause_burst_at == Some((i + 1) as u32) {
            eprintln!("fixture_pause_burst id={}", i + 1);
            link.test_pause_burst();
        }
        link.send_frame(&out, frame, |t| {
            if let Some(left) = t.checked_duration_since(Instant::now()) {
                thread::sleep(left);
            }
        })?;
        let (udp, fast) = link.last_path();
        // 与真实主机一样通知模式变化。主动回退期间的 UDP 静默
        // 不能被测试客户端误判为主网卡断线。
        let mode = (link.budget, link.udp);
        if last_mode != Some(mode) {
            let codec = if hevc { "hevc" } else { "fast" };
            control(&out, &Cmd::Mode(codec.into(), link.budget, link.udp))?;
            last_mode = Some(mode);
        }
        eprintln!(
            "feed id={} qpc_us={} late_us={} sent_us={} bytes={} udp={} budget={} fast={} key={}",
            i + 1,
            begin.duration_since(origin).as_micros(),
            begin.saturating_duration_since(deadline).as_micros(),
            begin.elapsed().as_micros(),
            size,
            udp as u8,
            link.budget,
            fast as u8,
            keyframe as u8
        );
    }
    drop(out);
    if let Some(thread) = reader {
        thread.join().unwrap();
    }
    if let Some(mut producer) = generator {
        ensure!(producer.wait()?.success());
    }
    if let Some(thread) = source_log {
        thread.join().unwrap();
    }
    forward.join().unwrap()?;
    eprintln!("feedback lost={losses} repaired={repairs} refresh={requested}");
    thread::sleep(Duration::from_millis(500));
    Ok(())
}
