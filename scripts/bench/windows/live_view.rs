// SPDX-License-Identifier: GPL-3.0-or-later
//! 仅在显式编译的测量版中，对本进程的真实桌面窗口读取中心编号条。
use super::*;
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};

extern "C" {
    fn dl_sample_live(hwnd: HWND, finished: HANDLE, ready: HANDLE, width: u32, height: u32) -> i32;
}

pub(super) struct Sample {
    events: [usize; 2],
    sampler: Option<thread::JoinHandle<i32>>,
    deadline: Instant,
}

impl Sample {
    pub(super) fn start(hwnd: HWND, fullscreen: &mut Option<SavedWindow>) -> Option<Self> {
        let seconds: u64 = setting("VIEW_LIVE").parse().ok()?;
        if !(5..=3600).contains(&seconds) {
            return None;
        }
        let mut rect = RECT::default();
        unsafe {
            toggle_fullscreen(hwnd, fullscreen);
            GetClientRect(hwnd, &mut rect);
        }
        let (w, h) = (rect.right as u32, rect.bottom as u32);
        eprintln!("live_window w={w} h={h} seconds={seconds}");
        if !(1280..=7680).contains(&w) || !(720..=4320).contains(&h) {
            return None;
        }
        let events = [0; 2].map(|_| unsafe { CreateEventW(null(), 1, 0, null()) as usize });
        if events.contains(&0) {
            for event in events.into_iter().filter(|&v| v != 0) {
                unsafe { CloseHandle(event as HANDLE) };
            }
            return None;
        }
        let window = hwnd as usize;
        let sampler = thread::spawn(move || unsafe {
            dl_sample_live(
                window as HWND,
                events[0] as HANDLE,
                events[1] as HANDLE,
                w,
                h,
            )
        });
        Some(Self {
            events,
            sampler: Some(sampler),
            deadline: Instant::now() + Duration::from_secs(seconds),
        })
    }
    pub(super) fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }
}

impl Drop for Sample {
    fn drop(&mut self) {
        unsafe { SetEvent(self.events[0] as HANDLE) };
        if let Some(t) = self.sampler.take() {
            eprintln!("live_end result={:?}", t.join());
        }
        for event in self.events {
            unsafe { CloseHandle(event as HANDLE) };
        }
    }
}
