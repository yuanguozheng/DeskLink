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
    pub screen: u32,
    pub sample_text: bool,
    pub text_frame: Option<Owned>,
    pub pipeline: u64,
    pub generation: u64,
    pub received: u64,
    pub decoded: u64,
    pub size: Size,
    pub count: u64,
    pub bytes: u64,
    pub skips: u64,
    pub failures: u64,
    pub shifted: u64,
    pub gaps: Vec<u64>,
    pub gap_limit: usize,
}
struct Ready {
    generation: u64,
    image: Owned,
    meta: Meta,
    arrived: Instant,
    begin: Instant,
    vt: Instant,
    ready: Instant,
    shifted: bool,
    reset: bool,
}

// 仅在显式场景诊断中采样显示层当前画面；停止时归还 DisplayLink。
struct SceneProbe(Id);
impl SceneProbe {
    fn new(renderer: Id) -> Self {
        Self(if setting("SCENE_TRACE") == "1" {
            unsafe { dl_scene_start(renderer) }
        } else {
            0
        })
    }
}
impl Drop for SceneProbe {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { dl_scene_stop(self.0) }
        }
    }
}

fn interactive() {
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
}

pub type Frames = Arc<Mutex<Receiver<Frame>>>;
pub fn render(rx: Frames, tx: Sender<Action>, stats: Arc<Mutex<Stats>>, layer: Id) {
    // The VT callback is synchronous. Hand off only the independently retained
    // CMSampleBuffer, never a borrowed block or a Metal command in flight.
    // Leave room for two decoded pictures when the capture device
    // delivers a short burst. The stale-picture deadline still applies.
    let (images, display) = sync_channel::<Ready>(2);
    let counters = stats.clone();
    let pipeline = stats.lock().unwrap().pipeline;
    thread::spawn(move || {
        interactive();
        let _pool = Pool::new();
        Decoder::warm();
        let mut parser = Parser::default();
        let mut decoder = Decoder::default();
        let mut wait_key = true;
        let mut bad = 0;
        let mut previous = 0;
        let mut generation = 0;
        loop {
            // Never hold the receiver lock while inside VT, Metal or AVFoundation.
            let msg = {
                let q = rx.lock().unwrap();
                if counters.lock().unwrap().pipeline != pipeline {
                    break;
                }
                q.recv_timeout(Duration::from_millis(100))
            };
            let f = match msg {
                Ok(f) => f,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => break,
            };
            let requested = {
                let mut s = counters.lock().unwrap();
                if s.pipeline != pipeline {
                    break;
                }
                s.received += 1;
                s.generation
            };
            if f.m.id <= previous || generation != requested {
                generation = requested;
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
            if counters.lock().unwrap().pipeline != pipeline {
                break;
            }
            let (image, vt) = match result {
                Ok(img) => img,
                Err(e) => {
                    ui_log!(
                        "video_decode frame={} hevc={} key={} shift={} pipeline={} error=1",
                        f.m.id,
                        f.m.hevc,
                        f.m.key,
                        shifted,
                        pipeline
                    );
                    ui_log!("decode frame={} {e}", f.m.id);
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
                ui_log!(
                    "render_start hevc={} frame={} queued_ms={:.2} decode_ms={:.2}",
                    f.m.hevc,
                    f.m.id,
                    begin.duration_since(f.arrived).as_secs_f64() * 1000.,
                    begin.elapsed().as_secs_f64() * 1000.
                );
            }
            counters.lock().unwrap().decoded += 1;
            let frame = Ready {
                generation,
                image,
                meta: f.m,
                arrived: f.arrived,
                begin,
                vt,
                ready,
                shifted,
                reset: wait_key,
            };
            // Under load retain decoder continuity but allow obsolete decoded
            // pictures to be superseded. Never discard a pipeline reset.
            if !wait_key && ready.saturating_duration_since(f.arrived) >= Duration::from_millis(16)
            {
                match images.try_send(frame) {
                    Ok(()) => (),
                    Err(std::sync::mpsc::TrySendError::Full(_)) => {
                        counters.lock().unwrap().skips += 1;
                        continue;
                    }
                    Err(_) => break,
                }
            } else if images.send(frame).is_err() {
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
        let supports_flush = yes!(
            output,
            "respondsToSelector:",
            sel("requiresFlushToResumeDecoding")
        );
        let _scene = SceneProbe::new(output);
        let mut cadence = Cadence::default();
        let mut refresh = super::refresh::Refresh::default();
        let trace = setting("TRACE") == "1";
        let measure = trace && !setting("UI_PROBE").is_empty();
        let epoch = Instant::now();
        let paced = setting("PACING") != "0";
        let mut policy_fps = 0;
        let mut busy = 0;
        let mut last_id = 0;
        let mut last = None;
        let mut recent = Vec::with_capacity(300);
        while let Ok(Ready {
            generation,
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
                if policy_fps != meta.fps() {
                    policy_fps = meta.fps();
                    cadence.set_refresh(meta.high_refresh);
                    presentation_policy(policy_fps);
                    ui_log!("presentation target_fps={policy_fps}");
                }
                // Keep the fallback clock warm across display changes, sleep
                // and unsupported refresh modes. Only one deadline is used.
                let fallback = cadence.deadline(arrived, ready, discontinuity);
                let screen = if policy_fps == 60 && (meta.w, meta.h) == (3840, 2160) {
                    stats.lock().unwrap().screen
                } else {
                    0
                };
                refresh
                    .deadline(screen, arrived, ready, discontinuity)
                    .unwrap_or(fallback)
            } else {
                ready
            };
            wait_until(deadline);
            let late = Instant::now();
            last_id = meta.id;
            {
                let s = stats.lock().unwrap();
                if s.pipeline != pipeline {
                    break;
                }
                if s.generation != generation {
                    continue;
                }
            }
            let required = supports_flush && yes!(output, "requiresFlushToResumeDecoding");
            if reset || required || get!(output, "status") == 2 {
                if reset {
                    busy = 0;
                    last = None;
                    recent.clear();
                }
                if required || (reset && generation > 0) {
                    ui_log!(
                        "video_flush generation={generation} frame={} required={required}",
                        meta.id
                    );
                }
                say!(output, "flush")
            }
            // A surface can still be in use on the previous refresh.
            // Retry only on the presentation worker and never past the
            // age bound. Avoid losing a full tick for a transient busy flag.
            if !yes!(output, "isReadyForMoreMediaData") {
                let until = (late + Duration::from_millis(2)).min(arrived + Duration::from_millis(32));
                while Instant::now() < until && !yes!(output, "isReadyForMoreMediaData") {
                    wait_until((Instant::now() + Duration::from_micros(400)).min(until));
                }
            }
            if !yes!(output, "isReadyForMoreMediaData") {
                busy += 1;
                if busy >= 3 {
                    say!(output, "flush");
                    busy = usize::from(!yes!(output, "isReadyForMoreMediaData"))
                }
            } else {
                busy = 0
            }
            if (!reset && arrived.elapsed() > Duration::from_millis(34)) || busy > 0 {
                let mut s = stats.lock().unwrap();
                s.skips += 1;
                if s.skips <= 5 || s.skips % 120 == 0 {
                    ui_log!(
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
            let (w, h) = (meta.w as usize, meta.h as usize);
            crate::agent::present(w, h, meta.w, meta.h, || {
                let retained = Owned(unsafe { CFRetain(image.0) });
                Box::new(move || {
                    let _pool = Pool::new();
                    let mut data = vec![0; w * h * 4];
                    anyhow::ensure!(
                        unsafe { dl_frame_rgba(retained.0, w, h, data.as_mut_ptr()) },
                        "VideoToolbox readback failed"
                    );
                    drop(retained);
                    Ok(data)
                })
            });
            let now = Instant::now();
            if trace {
                let line = format!(
                    "path_rx id={} rx_us={} queue_us={} vt_us={} restore_us={} wait_us={} local_us={} late_us={}",
                    meta.id, arrived.duration_since(epoch).as_micros(),
                    begin.duration_since(arrived).as_micros(),
                    vt.duration_since(begin).as_micros(), ready.duration_since(vt).as_micros(),
                    now.duration_since(ready).as_micros(), now.duration_since(arrived).as_micros(),
                    late.duration_since(deadline).as_micros());
                if measure {
                    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
                    println!("{line} wall_ms={stamp} width={} height={} budget={} bytes={}",meta.w,meta.h,meta.rate,meta.size);
                } else {
                    println!("{line}");
                }
            }
            let mut s = stats.lock().unwrap();
            if s.pipeline != pipeline {
                break;
            }
            s.size = Size {
                w: meta.w as f64,
                h: meta.h as f64,
            };
            if s.sample_text {
                s.sample_text = false;
                s.text_frame = Some(Owned(unsafe { CFRetain(image.0) }));
            }
            s.count += 1;
            s.bytes += meta.size as u64;
            s.shifted += shifted as u64;
            if let Some(t) = last.replace(now) {
                let gap = now.duration_since(t).as_micros() as u64;
                if s.gaps.len() < s.gap_limit {
                    s.gaps.push(gap)
                }
                recent.push(gap);
                if recent.len() == 300 {
                    drop(s);
                    recent.sort_unstable();
                    ui_log!(
                        "presentation frames=300 p50_us={} p99_us={} max_us={}",
                        recent[149],
                        recent[296],
                        recent[299]
                    );
                    recent.clear();
                }
            }
        }
        // Release the +1 from new(). The view separately retains its current sublayer.
        say!(layer, "release");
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
fn presentation_policy(fps: i32) {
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
        let policy = [
            ticks(1_000_000_000 / fps as u64),
            ticks(500_000),
            ticks(2_000_000),
            1,
        ];
        let thread = pthread_mach_thread_np(libc::pthread_self());
        let status = thread_policy_set(thread, 2, policy.as_ptr(), 4);
        if status != 0 {
            ui_log!("presentation_policy status={status} fallback=interactive");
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

extern "C" {
    fn dl_frame_rgba(frame: Id, w: usize, h: usize, data: *mut u8) -> bool;
    fn dl_scene_start(renderer: Id) -> Id;
    fn dl_scene_stop(probe: Id);
}
