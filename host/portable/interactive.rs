// SPDX-License-Identifier: GPL-3.0-or-later
//! 发送大帧时，在分组之间穿插执行耗时短的本地输入事件。
//! 媒体和回执可以暂缓处理，但禁止跨过剪贴板、控制命令或会话边界。
//! 限制暂存的事件数，防止采集队列转移到无界缓存。
use super::{Cmd, Duration, Event};
use std::{
    collections::VecDeque,
    sync::mpsc::{Receiver, RecvTimeoutError},
};

#[derive(Default)]
pub(super) struct DuringSend {
    held: VecDeque<Event>,
}

impl DuringSend {
    pub fn next(
        &mut self,
        rx: &Receiver<Event>,
        timeout: Duration,
    ) -> Result<Event, RecvTimeoutError> {
        self.held
            .pop_front()
            .map_or_else(|| rx.recv_timeout(timeout), Ok)
    }

    pub fn poll(&mut self, rx: &Receiver<Event>, mut dispatch: impl FnMut(&Cmd) -> bool) {
        if self
            .held
            .back()
            .is_some_and(|e| !matches!(e, Event::Ack(..) | Event::Frame(..)))
        {
            return;
        }
        for _ in 0..4 {
            if self.held.len() >= 3 {
                return;
            }
            let Ok(event) = rx.try_recv() else { return };
            match &event {
                Event::Command(cmd) if dispatch(cmd) => (),
                Event::Frame(..) | Event::Ack(..) => self.held.push_back(event),
                _ => {
                    self.held.push_back(event);
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Instant};

    #[test]
    fn input_is_ordered_and_cannot_cross_paste_or_quit() {
        let (tx, rx) = mpsc::channel();
        let mut q = DuringSend::default();
        for ev in [
            Event::Ack(1, Instant::now()),
            Event::Command(Cmd::Mouse(1, 2, 1, true)),
            Event::Command(Cmd::Scroll(1, 2, 3, 4)),
            Event::Clip(1, vec![]),
            Event::Command(Cmd::Release),
            Event::Command(Cmd::Quit),
            Event::Command(Cmd::Key(1, true)),
        ] {
            tx.send(ev).unwrap();
        }
        let mut seen = Vec::new();
        q.poll(&rx, |c| {
            seen.push(match c {
                Cmd::Mouse(..) => 1,
                Cmd::Scroll(..) => 2,
                _ => panic!(),
            });
            true
        });
        q.poll(&rx, |_| panic!("past clipboard"));
        assert_eq!(seen, [1, 2]);
        assert!(matches!(q.next(&rx, Duration::ZERO), Ok(Event::Ack(1, _))));
        q.poll(&rx, |_| panic!("past clipboard"));
        assert!(matches!(q.next(&rx, Duration::ZERO), Ok(Event::Clip(..))));
        q.poll(&rx, |c| matches!(c, Cmd::Release));
        q.poll(&rx, |_| panic!("past quit"));
        assert!(matches!(
            q.next(&rx, Duration::ZERO),
            Ok(Event::Command(Cmd::Quit))
        ));
    }

    #[test]
    #[ignore = "queue benchmark, does not post any input"]
    fn input_during_large_picture() {
        // 模拟 32 批大帧分片，复用实际发送时的节奏控制回调。
        // 另一个线程将 1,000 个合成指针事件送入队列。
        for pump in [false, true] {
            let mut q = DuringSend::default();
            let (tx, rx) = mpsc::sync_channel(6);
            let sender = std::thread::spawn(move || {
                let mut sent = Vec::new();
                for i in 0..1000 {
                    std::thread::sleep(Duration::from_millis(1));
                    sent.push(Instant::now());
                    tx.send(Event::Command(Cmd::Mouse(i, 0, 0, false))).unwrap();
                }
                sent
            });
            let mut received = Vec::new();
            let mut consume = |c: &Cmd| {
                let Cmd::Mouse(i, ..) = c else { panic!() };
                assert_eq!(received.len(), *i as usize);
                received.push(Instant::now());
                true
            };
            for _ in 0..32 {
                let start = Instant::now();
                for group in 1..=142 {
                    let deadline = start + Duration::from_micros(group * 212);
                    crate::link::pace_until(deadline, true, &mut |due| {
                        if pump {
                            q.poll(&rx, &mut consume);
                        }
                        if let Some(left) = due.checked_duration_since(Instant::now()) {
                            std::thread::sleep(left);
                        }
                    });
                }
                while let Ok(Event::Command(c)) = q.next(&rx, Duration::ZERO) {
                    consume(&c);
                }
            }
            while let Ok(Event::Command(c)) = q.next(&rx, Duration::from_secs(1)) {
                consume(&c);
            }
            let sent = sender.join().unwrap();
            assert_eq!(received.len(), sent.len());
            let mut us = sent
                .into_iter()
                .zip(received)
                .map(|(s, r)| (r - s).as_micros())
                .collect::<Vec<_>>();
            us.sort_unstable();
            eprintln!(
                "queue pump={pump} count={} p50_us={} p95_us={} p99_us={} max_us={}",
                us.len(),
                us[499],
                us[949],
                us[989],
                us[999]
            );
        }
    }
}
