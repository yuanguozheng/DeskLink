// SPDX-License-Identifier: GPL-3.0-or-later
//! 解码器与交换链由同一工作线程管理，窗口过程无需等待 GPU。
use super::*;
#[path = "timing.rs"]
mod timing;
use std::{ffi::c_void, io::Write, ptr::NonNull, sync::mpsc::Receiver};
use windows_sys::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateWaitableTimerExW,
    SetWaitableTimer, WaitForSingleObject, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS,
};

struct Playback {
    mmcss: HANDLE,
    timer: HANDLE,
    filtered: timing::Clock,
}
impl Playback {
    fn new() -> Self {
        unsafe {
            let mut index = 0;
            Self {
                mmcss: AvSetMmThreadCharacteristicsW(w!("Playback"), &mut index),
                timer: CreateWaitableTimerExW(
                    null(),
                    null(),
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_ALL_ACCESS,
                ),
                filtered: Default::default(),
            }
        }
    }
    fn wait(&mut self, arrived: Instant, ready: Instant, reset: bool) -> Duration {
        let deadline = self.filtered.due(arrived, ready, reset);
        let delay = deadline.saturating_duration_since(Instant::now());
        if delay.is_zero() || self.timer.is_null() {
            return Duration::ZERO;
        }
        let due = -(delay.as_nanos().div_ceil(100) as i64);
        unsafe {
            if SetWaitableTimer(self.timer, &due, 0, None, null(), 0) != 0 {
                // 分片提前到达时，固定超时可能截掉计时器最后 2 ms。
                // 按本次计划等待时长设置超时。
                let timeout = delay.as_micros().div_ceil(1000) as u32 + 2;
                WaitForSingleObject(self.timer, timeout);
                return delay.min(ready.elapsed());
            }
        }
        Duration::ZERO
    }
}
impl Drop for Playback {
    fn drop(&mut self) {
        unsafe {
            if !self.mmcss.is_null() {
                AvRevertMmThreadCharacteristics(self.mmcss);
            }
            if !self.timer.is_null() {
                CloseHandle(self.timer);
            }
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct Present {
    hardware: i32,
    status: i32,
    presented: u32,
    refreshed: u32,
    sync_qpc: i64,
    refresh_us: i64,
    blank_us: i64,
    compose_us: i64,
    flip_us: i64,
}

extern "C" {
    fn dl_view_new(window: HWND, software: i32) -> *mut c_void;
    fn dl_view_reset(view: *mut c_void, w: i32, h: i32, hevc: i32) -> i32;
    fn dl_view_decode(view: *mut c_void, data: *const u8, size: i32, id: u32) -> i32;
    fn dl_view_present(view: *mut c_void, result: *mut Present, stats: i32) -> i32;
    fn dl_view_snapshot(view: *mut c_void, rgba: *mut u8, size: usize) -> i32;
    fn dl_view_drop(view: *mut c_void);
}

struct Viewer(NonNull<c_void>);
impl Viewer {
    fn new(target: HWND, software: bool) -> Result<Self> {
        let v = unsafe { dl_view_new(target, software.into()) };
        NonNull::new(v).map(Self).context("D3D11 初始化失败")
    }

    fn reset(&self, w: i32, h: i32, hevc: bool) -> Result<()> {
        let rc = unsafe { dl_view_reset(self.0.as_ptr(), w, h, hevc.into()) };
        ensure!(rc == 0, "decoder init rc={rc}");
        Ok(())
    }

    fn decode(&self, f: &Frame) -> Result<bool> {
        let n = i32::try_from(f.data.len())?;
        let rc = unsafe { dl_view_decode(self.0.as_ptr(), f.data.as_ptr(), n, f.m.id) };
        ensure!(rc >= 0, "decode rc={rc}");
        Ok(rc == 1)
    }

    fn present(&self, stats: bool) -> Result<Present> {
        let mut p = Present::default();
        let rc = unsafe { dl_view_present(self.0.as_ptr(), &mut p, stats.into()) };
        ensure!(rc >= 0, "present hr={rc:#x}");
        Ok(p)
    }

    fn snapshot(&self, w: usize, h: usize) -> Result<Vec<u8>> {
        let mut rgba = vec![0; w * h * 4];
        let ok = unsafe { dl_view_snapshot(self.0.as_ptr(), rgba.as_mut_ptr(), rgba.len()) };
        ensure!(ok != 0, "D3D11 读取画面失败");
        Ok(rgba)
    }
}
impl Drop for Viewer {
    fn drop(&mut self) {
        unsafe { dl_view_drop(self.0.as_ptr()) }
    }
}

pub(super) fn run(
    frames: &Receiver<Frame>,
    tx: &Sender<Action>,
    latest: &Latest,
    parent: usize,
    target: usize,
) -> Result<Option<Frame>> {
    let hwnd = parent as HWND;
    let child = target as HWND;
    let mut metrics = (setting("VIDEO_METRICS") == "1")
        .then(|| std::io::BufWriter::with_capacity(64 * 1024, std::io::stderr()));
    let epoch = Instant::now();
    #[cfg(win_view_bench)]
    if metrics.is_some() {
        extern "C" {
            fn dl_test_us() -> i64;
        }
        // 与窗口合成采样共用 QPC 原点，区分网络、提交和显示间隔。
        let qpc = unsafe { dl_test_us() };
        eprintln!(
            "gpu_clock epoch_us={}",
            qpc - epoch.elapsed().as_micros() as i64
        );
    }
    let mut software = setting("WIN_VIDEO") == "cpu";
    let mut view = Viewer::new(child, software)?;
    let mut spec = None;
    let mut previous = 0u32;
    let mut retry: Option<Instant> = None;
    let mut empty = 0;
    let mut pending = None;
    let mut dropped = 0;
    let mut submissions = 0;
    let mut clock = Playback::new();
    let align = !cfg!(win_view_bench) || setting("VIEW_VSYNC") != "0";
    loop {
        let Some(f) = pending.take().or_else(|| frames.recv().ok()) else {
            break;
        };
        if unsafe { IsWindow(child) } == 0 {
            break;
        }
        let (w, h, hevc) = (f.m.w as i32, f.m.h as i32, f.m.hevc);
        let format = (w, h, hevc);
        if previous.wrapping_add(1) != f.m.id || spec != Some(format) {
            spec = None;
        }
        previous = f.m.id;
        if spec.is_none() && !f.m.key {
            if retry.is_none_or(|t| t.elapsed() >= Duration::from_millis(250)) {
                let _ = tx.send(Action::Cmd(Cmd::Refresh));
                retry = Some(Instant::now());
            }
            continue;
        }
        let reset = spec.is_none();
        let output = (|| -> Result<_> {
            if spec.is_none() {
                view.reset(w, h, hevc)?;
                spec = Some(format);
                retry = None;
                empty = 0;
            }
            // D3D11VA 解码较小的 AVC 帧时，分开调度解码和提交
            // 会让稳定的 60 Hz 输入也出现 DXGI 跳帧。
            // 因此把这两步放在一起调度。HEVC 和软解仍立即开始，
            // 以便充分利用每帧的解码时间。
            let pace_decoder = align && !reset && clock.filtered.hardware_avc;
            let scheduled = if pace_decoder && unsafe { IsIconic(hwnd) } == 0 {
                clock.wait(f.arrived, Instant::now(), false)
            } else {
                Duration::ZERO
            };
            let begin = Instant::now();
            if !view.decode(&f)? {
                empty += 1;
                ensure!(empty <= 4, "decoder stalled");
                return Ok(None);
            }
            empty = 0;
            let decoded = Instant::now();
            // 最小化期间继续维护解码参考链，跳过隐藏窗口的等待和提交，
            // 恢复窗口时从当前帧继续。
            if unsafe { IsIconic(hwnd) } != 0 {
                return Ok(None);
            }
            // 解码器已消费此帧。即使来不及显示，
            // 后续的预测帧仍可以引用它。
            if submissions > 0 && timing::superseded(f.arrived.elapsed(), scheduled) {
                if let Ok(next) = frames.try_recv() {
                    pending = Some(next);
                    if let Some(trace) = &mut metrics {
                        let _ = writeln!(
                            trace,
                            "superseded id={} age_us={} scheduled_us={} queued_us={} decode_us={}",
                            f.m.id,
                            f.arrived.elapsed().as_micros(),
                            scheduled.as_micros(),
                            begin.saturating_duration_since(f.arrived).as_micros(),
                            decoded.duration_since(begin).as_micros()
                        );
                    }
                    return Ok(None);
                }
            }
            if align && !pace_decoder {
                clock.wait(f.arrived, decoded, reset);
            }
            let p = view.present(metrics.is_some())?;
            if align {
                clock.filtered.hardware_avc = !hevc && p.hardware != 0;
                let shown = if hevc && p.hardware != 0 && p.status == 0 {
                    p.presented
                } else {
                    0
                };
                clock.filtered.record_hevc(shown);
                clock
                    .filtered
                    .observe(Instant::now(), p.refresh_us, p.blank_us);
            }
            if let Some(trace) = &mut metrics {
                let _ = writeln!(trace, "win_video id={} hw={} arrival={} start={} decoded={} present={} status={:#x} shown={} refresh={} qpc={} tick={} blank={} compose={} flip_us={}",
                    f.m.id,p.hardware,f.arrived.saturating_duration_since(epoch).as_micros(),
                    begin.duration_since(epoch).as_micros(),decoded.duration_since(epoch).as_micros(),
                    epoch.elapsed().as_micros(),p.status,p.presented,p.refreshed,p.sync_qpc,
                    p.refresh_us,p.blank_us,p.compose_us,p.flip_us);
            }
            if p.status != 0 && unsafe { IsWindowVisible(child) } != 0 {
                // 切换桌面等操作触发 DXGI_STATUS_OCCLUDED 属于正常情况。
                if p.status == 0x087a0001 {
                    return Ok(None);
                }
                dropped += 1;
                ensure!(dropped < 8, "DXGI not presenting hr={:#x}", p.status);
                return Ok(None);
            }
            dropped = 0;
            Ok(Some(p))
        })();
        let p = match output {
            Ok(Some(p)) => p,
            Ok(None) => continue,
            Err(error) => {
                eprintln!("win_video reset id={} cpu={} {error:#}", f.m.id, software);
                if software {
                    if f.m.key {
                        return Ok(Some(f));
                    }
                    return Err(error);
                }
                drop(view);
                software = true;
                view = Viewer::new(child, true)?;
                spec = None;
                dropped = 0;
                if f.m.key {
                    pending = Some(f);
                } else {
                    let _ = tx.send(Action::Cmd(Cmd::Refresh));
                    retry = Some(Instant::now());
                }
                continue;
            }
        };
        if p.status == 0 {
            submissions += 1;
        }
        if p.status == 0
            && !latest.suspended.load(Ordering::Acquire)
            && unsafe { IsWindowVisible(child) } != 0
        {
            crate::agent::present(w as _, h as _, w as _, h as _, || {
                let image = view.snapshot(w as _, h as _);
                Box::new(move || image)
            });
        }
        let post = latest
            .image
            .lock()
            .unwrap()
            .replace(Image {
                w,
                h,
                pixels: Pixels::Texture {
                    hardware: p.hardware != 0,
                    submissions,
                },
            })
            .is_none();
        if post && unsafe { PostMessageW(hwnd, PRESENT, 0, 0) } == 0 {
            break;
        }
        if let Some(trace) = &mut metrics {
            let _ = writeln!(
                trace,
                "publish id={} at={}",
                f.m.id,
                epoch.elapsed().as_micros()
            );
            if trace.buffer().len() >= 60 * 1024 {
                let _ = trace.flush();
            }
        }
    }
    Ok(None)
}
