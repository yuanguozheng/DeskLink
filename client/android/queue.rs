//! Android 解码输入可能连续阻塞数帧。关键帧可以替换整个待解码序列，
//! 预测帧只能按序追加，绝不能从中间丢一帧后继续解码。
use crate::video::Frame;
use std::{
    collections::VecDeque,
    sync::{
        mpsc::{RecvTimeoutError, TrySendError},
        Arc, Condvar, Mutex, Weak,
    },
    time::Duration,
};

const LIMIT: usize = 5;

#[derive(Default)]
pub struct Frames {
    pending: Mutex<VecDeque<Frame>>,
    ready: Condvar,
}

#[derive(Clone)]
pub struct FrameSender(Weak<Frames>);
pub type FrameReceiver = Arc<Frames>;

pub fn frame_channel() -> (FrameSender, FrameReceiver) {
    let frames = Arc::new(Frames::default());
    (FrameSender(Arc::downgrade(&frames)), frames)
}

impl FrameSender {
    pub fn try_send(&self, f: Frame) -> Result<(), TrySendError<Frame>> {
        let Some(frames) = self.0.upgrade() else {
            return Err(TrySendError::Disconnected(f));
        };
        let mut queue = frames.pending.lock().unwrap();
        if f.m.key {
            queue.clear();
        } else if queue.len() >= LIMIT {
            return Err(TrySendError::Full(f));
        }
        queue.push_back(f);
        drop(queue);
        frames.ready.notify_one();
        Ok(())
    }
}

impl Frames {
    // JNI 只在独占消费线程查询，生产者也只能用更新的关键帧替换队首的关键帧。
    pub fn key_pending(&self) -> bool {
        self.pending
            .lock()
            .unwrap()
            .front()
            .is_some_and(|f| f.m.key)
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<Frame, RecvTimeoutError> {
        // 会话关闭事件另走更新通道，JNI 每次至多等待 4 ms。
        let queue = self.pending.lock().unwrap();
        let (mut queue, _) = self
            .ready
            .wait_timeout_while(queue, timeout, |q| q.is_empty())
            .unwrap();
        queue.pop_front().ok_or(RecvTimeoutError::Timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::Meta;
    use std::time::Instant;

    fn frame(id: u32, key: bool) -> Frame {
        Frame {
            m: Meta {
                high_refresh: false,
                id,
                key,
                w: 3840,
                h: 2160,
                size: 1,
                hevc: true,
                rate: 35,
            },
            data: vec![0],
            arrived: Instant::now(),
        }
    }

    #[test]
    fn key_replaces_full_backlog_but_prediction_never_evicts() {
        let (tx, rx) = frame_channel();
        assert!(!rx.key_pending());
        for id in 1..=5 {
            assert!(tx.try_send(frame(id, id == 1)).is_ok());
        }
        assert!(matches!(
            tx.try_send(frame(6, false)),
            Err(TrySendError::Full(_))
        ));
        assert!(rx.key_pending());
        assert_eq!(rx.recv_timeout(Duration::ZERO).unwrap().m.id, 1);
        assert!(!rx.key_pending());
        assert!(tx.try_send(frame(7, true)).is_ok());
        for id in 8..=11 {
            assert!(tx.try_send(frame(id, false)).is_ok());
        }
        assert!(tx.try_send(frame(12, true)).is_ok());
        assert!(tx.try_send(frame(13, false)).is_ok());
        assert!(rx.key_pending());
        for id in 12..=13 {
            assert_eq!(rx.recv_timeout(Duration::ZERO).unwrap().m.id, id);
        }
        assert!(rx.recv_timeout(Duration::ZERO).is_err());
        drop(rx);
        assert!(matches!(
            tx.try_send(frame(14, true)),
            Err(TrySendError::Disconnected(_))
        ));
    }
}
