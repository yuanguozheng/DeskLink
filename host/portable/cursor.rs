//! 首次采样成功后才能启用客户端本地指针。
//! 其余情况由采集进程继续将指针合成到视频里。
use crate::wire::{send, valid_cursor, Output, CURSOR_SHAPE, MAX_CURSOR};
use anyhow::Result;
use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    thread,
    time::Duration,
};

#[cfg(not(test))]
fn sample(pixels: &mut [u8]) -> usize {
    extern "C" {
        fn dl_pointer_shape(data: *mut u8, capacity: usize) -> usize;
    }
    unsafe { dl_pointer_shape(pixels.as_mut_ptr(), pixels.len()) }
}

#[cfg(test)]
fn sample(_: &mut [u8]) -> usize {
    // 单元测试和合成负载测试都不读取系统光标。
    0
}

struct Worker {
    rx: Receiver<Vec<u8>>,
    // 释放发送端可唤醒采样线程，即便光标形状一直未变。
    _stop: SyncSender<()>,
}

fn read_shape(pixels: &mut [u8], n: usize) -> &[u8] {
    pixels
        .get(..n)
        .filter(|p| n > 4 && valid_cursor(p))
        .unwrap_or(&[0])
}

impl Worker {
    fn start() -> Option<(Self, Vec<u8>)> {
        // AppKit 偶尔需要等待窗口服务器，另起线程避免阻塞发包和输入。
        // 启动等待和待发队列均设置上限。
        let (tx, rx) = mpsc::sync_channel(1);
        let (stop, quit) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("cursor-shape".into())
            .spawn(move || {
                let mut pixels = vec![0; MAX_CURSOR];
                let mut previous = Vec::new();
                loop {
                    let n = sample(&mut pixels);
                    let data = read_shape(&mut pixels, n);
                    if previous != data && tx.try_send(data.to_vec()).is_ok() {
                        previous.clear();
                        previous.extend_from_slice(data);
                    }
                    if quit.recv_timeout(Duration::from_millis(32))
                        != Err(RecvTimeoutError::Timeout)
                    {
                        break;
                    }
                }
            })
            .ok()?;
        let initial = rx.recv_timeout(Duration::from_millis(75)).ok()?;
        if initial == [0] {
            return None;
        }
        Some((Self { rx, _stop: stop }, initial))
    }
}

#[derive(Default)]
pub(super) struct Shapes(Option<Worker>);

impl Shapes {
    pub(super) fn configure(&mut self, out: &Output, enabled: bool) -> Result<bool> {
        if self.0.is_some() && !enabled {
            self.0 = None;
            send(out, CURSOR_SHAPE, &[], &[0])?;
        } else if self.0.is_none() && enabled {
            if let Some((worker, first)) = Worker::start() {
                send(out, CURSOR_SHAPE, &[], &first)?;
                self.0 = Some(worker);
            }
        }
        Ok(self.0.is_some())
    }

    pub(super) fn poll(&mut self, out: &Output) -> Result<()> {
        if let Some(w) = &self.0 {
            if let Ok(data) = w.rx.try_recv() {
                send(out, CURSOR_SHAPE, &[], &data)?;
            }
        }
        Ok(())
    }
}

#[test]
fn unavailable_sample_uses_video_and_disables_the_worker() {
    let out = crate::wire::output(std::io::sink());
    let mut cache = Shapes::default();
    assert!(!cache.configure(&out, true).unwrap());
    cache.poll(&out).unwrap();
    assert!(cache.0.is_none());
    let mut pixels = [1, 1, 0, 0, 20, 40, 50, 255];
    assert_eq!(read_shape(&mut pixels, 8).len(), 8);
    assert_eq!(read_shape(&mut pixels, 7), &[0]);
    assert_eq!(read_shape(&mut pixels, 9), &[0]);
}
