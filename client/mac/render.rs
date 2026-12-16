use super::{objc::*, Decoder};
use crate::{
    session::{setting, Action},
    video::*,
    wire::Cmd,
};
use std::{
    sync::{
        mpsc::{sync_channel, Receiver, Sender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
#[derive(Default)]
pub struct Stats {
    pub size: Size,
    pub count: u64,
    pub bytes: u64,
    pub skips: u64,
    pub failures: u64,
    pub shifted: u64,
    pub gaps: Vec<u64>,
}
struct Ready {
    image: Owned,
    meta: Meta,
    arrived: Instant,
    begin: Instant,
    vt: Instant,
    ready: Instant,
    shifted: bool,
    reset: bool,
}

fn interactive() {
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
}

pub fn render(rx: Receiver<Frame>, tx: Sender<Action>, stats: Arc<Mutex<Stats>>, layer: Id) {
    // The VT callback is synchronous. Hand off only the independently retained
    // CMSampleBuffer, never a borrowed block or a Metal command in flight.
    let (images, display) = sync_channel::<Ready>(1);
    let counters = stats.clone();
    thread::spawn(move || {
        interactive();
        let _pool = Pool::new();
        Decoder::warm();
        let mut parser = Parser::default();
        let mut decoder = Decoder::default();
        let mut wait_key = true;
        let mut bad = 0;
        let mut previous = 0;
        while let Ok(f) = rx.recv() {
            if f.m.id <= previous {
                // A fresh SSH session restarts numbering and presentation times.
                decoder = Decoder::default();
                parser = Parser::default();
                wait_key = true;
                bad = 0;
            }
            previous = f.m.id;
            let _pool = Pool::new();
            if wait_key && !f.m.key {
                continue;
            }
            let begin = Instant::now();
            let mut shifted = false;
            let result = parser.parse(&f).and_then(|(data, rows)| {
                shifted = rows.is_some();
                decoder.decode(&parser, &data, rows, &f)
            });
            let (image, vt) = match result {
                Ok(img) => img,
                Err(e) => {
                    eprintln!("decode frame={} {e}", f.m.id);
                    counters.lock().unwrap().failures += 1;
                    wait_key = true;
                    bad += 1;
                    decoder = Decoder::default();
                    parser = Parser::default();
                    let _ = tx.send(Action::Cmd(if shifted {
                        Cmd::NoScroll
                    } else if bad >= 2 && f.m.hevc {
                        Cmd::Codec("fast".into())
                    } else {
                        Cmd::Refresh
                    }));
                    continue;
                }
            };
            let ready = Instant::now();
            bad = 0;
            if f.m.id <= 3 {
                eprintln!(
                    "render_start hevc={} frame={} queued_ms={:.2} decode_ms={:.2}",
                    f.m.hevc,
                    f.m.id,
                    begin.duration_since(f.arrived).as_secs_f64() * 1000.,
                    begin.elapsed().as_secs_f64() * 1000.
                );
            }
            let frame = Ready {
                image,
                meta: f.m,
                arrived: f.arrived,
                begin,
                vt,
                ready,
                shifted,
                reset: wait_key,
            };
            if images.send(frame).is_err() {
                break;
            }
            wait_key = false;
        }
    });
    thread::spawn(move || {
        interactive();
        let _pool = Pool::new();
        let output = if setting("VIDEO_MAIN") != "1"
            && yes!(layer, "respondsToSelector:", sel("sampleBufferRenderer"))
        {
            get!(layer, "sampleBufferRenderer")
        } else {
            layer
        };
        let mut cadence = Cadence::default();
        let trace = setting("TRACE") == "1";
        let epoch = Instant::now();
        let paced = setting("PACING") != "0";
        if paced {
            presentation_policy();
        }
        let mut busy = 0;
        let mut last_id = 0;
        let mut last = None;
        let mut recent = Vec::with_capacity(300);
        while let Ok(Ready {
            image,
            meta,
            arrived,
            begin,
            vt,
            ready,
            shifted,
            reset,
        }) = display.recv()
        {
            let _pool = Pool::new();
            let discontinuity = reset || last_id + 1 != meta.id;
            let deadline = if paced {
                cadence.deadline(arrived, ready, discontinuity)
            } else {
                ready
            };
            wait_until(deadline);
            let late = Instant::now();
            last_id = meta.id;
            if reset || get!(output, "status") == 2 {
                say!(output, "flush")
            }
            if !yes!(output, "isReadyForMoreMediaData") {
                busy += 1;
                if busy >= 3 {
                    say!(output, "flush");
                    busy = 0
                }
            } else {
                busy = 0
            }
            if !reset && (arrived.elapsed() > Duration::from_millis(34) || busy > 0) {
                let mut s = stats.lock().unwrap();
                s.skips += 1;
                if s.skips <= 5 || s.skips % 120 == 0 {
                    eprintln!(
                        "render_skip frame={} age_ms={:.2} decode_ms={:.2} busy={busy}",
                        meta.id,
                        arrived.elapsed().as_secs_f64() * 1000.,
                        ready.duration_since(begin).as_secs_f64() * 1000.
                    );
                }
                last_id = 0;
                continue;
            }
            say!(output, "enqueueSampleBuffer:", image.0);
            let now = Instant::now();
            if trace {
                let line = format!(
                    "path_rx id={} rx_us={} queue_us={} vt_us={} restore_us={} wait_us={} local_us={} late_us={}",
                    meta.id, arrived.duration_since(epoch).as_micros(),
                    begin.duration_since(arrived).as_micros(),
                    vt.duration_since(begin).as_micros(), ready.duration_since(vt).as_micros(),
                    now.duration_since(ready).as_micros(), now.duration_since(arrived).as_micros(),
                    late.duration_since(deadline).as_micros());
                println!("{line}");
            }
            let mut s = stats.lock().unwrap();
            s.size = Size {
                w: meta.w as f64,
                h: meta.h as f64,
            };
            s.count += 1;
            s.bytes += meta.size as u64;
            s.shifted += shifted as u64;
            if let Some(t) = last.replace(now) {
                let gap = now.duration_since(t).as_micros() as u64;
                if s.gaps.len() < 3600 {
                    s.gaps.push(gap)
                }
                recent.push(gap);
                if recent.len() == 300 {
                    drop(s);
                    recent.sort_unstable();
                    eprintln!(
                        "presentation frames=300 p50_us={} p99_us={} max_us={}",
                        recent[149], recent[296], recent[299]
                    );
                    recent.clear();
                }
            }
        }
    });
}

#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}
extern "C" {
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut Timebase) -> i32;
    fn mach_wait_until(ticks: u64) -> i32;
}
// Apply a short, preemptible reservation only to the presentation thread.
// Decoding and Metal work stay on the ordinary interactive QoS thread.
fn presentation_policy() {
    extern "C" {
        fn pthread_mach_thread_np(thread: libc::pthread_t) -> u32;
        fn thread_policy_set(thread: u32, policy: u32, data: *const u32, count: u32) -> i32;
    }
    if setting("REALTIME") == "0" {
        return;
    }
    unsafe {
        let mut tb = Timebase { numer: 0, denom: 0 };
        if mach_timebase_info(&mut tb) != 0 || tb.numer == 0 {
            return;
        }
        let ticks = |ns: u64| (ns * tb.denom as u64 / tb.numer as u64) as u32;
        let policy = [ticks(16_666_667), ticks(500_000), ticks(2_000_000), 1];
        let thread = pthread_mach_thread_np(libc::pthread_self());
        let status = thread_policy_set(thread, 2, policy.as_ptr(), 4);
        if status != 0 {
            eprintln!("presentation_policy status={status} fallback=interactive");
        }
    }
}

// Darwin may coalesce sleeps. Block on the monotonic Mach clock, reserving
// only the final 100 us (at most 0.6% of one core at 60 Hz) for fine timing.
fn wait_until(deadline: Instant) {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let coarse = remaining.saturating_sub(Duration::from_micros(100));
    if !coarse.is_zero() {
        let mut tb = Timebase { numer: 0, denom: 0 };
        unsafe {
            if mach_timebase_info(&mut tb) != 0 || tb.numer == 0 {
                return thread::sleep(remaining);
            }
            let ticks = coarse.as_nanos() * tb.denom as u128 / tb.numer as u128;
            if mach_wait_until(mach_absolute_time() + ticks as u64) != 0 {
                return;
            }
        }
    }
    while Instant::now() < deadline {
        std::hint::spin_loop();
    }
}
