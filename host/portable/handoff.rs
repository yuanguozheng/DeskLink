// SPDX-License-Identifier: GPL-3.0-or-later
//! 在同一个视频连接上预热另一条编码链路。新编码器交付独立关键帧前，旧链路继续工作。
use super::{Cmd, Event};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hint {
    Pressure,
    Idle,
    Active,
}

impl Hint {
    pub(super) fn parse(line: &str) -> Option<Self> {
        match line {
            "amf contention sustained" => Some(Self::Pressure),
            "amf desktop idle" => Some(Self::Idle),
            "amf desktop active" => Some(Self::Active),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Cpu,
    Amf,
}

impl Target {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Cpu => "h264_x264_native_dxgi",
            Self::Amf => "hevc_amf_native_dxgi",
        }
    }

    pub(super) fn reason(self) -> &'static str {
        match self {
            Self::Cpu => "local_contention",
            Self::Amf => "desktop_idle",
        }
    }
}

#[derive(Default)]
pub(super) struct Policy {
    offloaded: Option<u64>,
    last_probe: Option<Instant>,
    deferred: Option<u64>,
}

impl Policy {
    pub(super) fn committed(&mut self, id: u64, target: Target) {
        // 每次重启分配新一代，手动选择或故障降级的 CPU 编码器不能触发回切。
        self.offloaded = (target == Target::Cpu).then_some(id);
        self.deferred = None;
    }

    pub(super) fn observe(
        &mut self,
        id: u64,
        current: &str,
        event: &Event,
        now: Instant,
    ) -> Option<Target> {
        let hint = match event {
            Event::Hint(source, hint) if *source == id => *hint,
            // 静止通知每段只发一次。若撞上冷却期，借当前编码器的下一次
            // 保活帧重查，不启动定时器，也不主动制造重复帧。
            Event::Frame(source, _) if *source == id && self.deferred == Some(id) => Hint::Idle,
            Event::Command(Cmd::Mouse(..) | Cmd::Key(..)) => Hint::Active,
            _ => return None,
        };
        self.request(id, current, hint, now)
    }

    fn request(&mut self, id: u64, current: &str, hint: Hint, now: Instant) -> Option<Target> {
        match hint {
            Hint::Pressure if current == Target::Amf.name() => Some(Target::Cpu),
            Hint::Idle if self.offloaded == Some(id) && current == Target::Cpu.name() => {
                if self
                    .last_probe
                    .is_some_and(|t| now.duration_since(t) < Duration::from_secs(45))
                {
                    self.deferred = Some(id);
                    return None;
                }
                // 冷却仅限制回切，恢复播放导致的核显争用可以立即再次分流。
                self.deferred = None;
                self.last_probe = Some(now);
                Some(Target::Amf)
            }
            Hint::Active => {
                self.deferred = None;
                None
            }
            _ => None,
        }
    }
}

pub(super) struct Warmup<T> {
    pub id: u64,
    pub started: Instant,
    pub rate: u8,
    pub target: Target,
    pub encoder: T,
}

impl<T> Warmup<T> {
    pub(super) fn ready(
        &self,
        now: Instant,
        current: u64,
        event: Option<&Event>,
    ) -> Result<bool, &'static str> {
        if now.duration_since(self.started) >= Duration::from_millis(1500) {
            return Err("timeout");
        }
        if self.target == Target::Amf {
            match event {
                Some(Event::Hint(id, Hint::Active)) if *id == current => return Err("activity"),
                Some(Event::Command(Cmd::Mouse(..) | Cmd::Key(..))) => return Err("input"),
                _ => {}
            }
        }
        match event {
            Some(Event::End(id)) if *id == self.id => Err("eof"),
            Some(Event::Frame(id, f)) if *id == self.id => {
                if !f.m.key || f.m.hevc != (self.target == Target::Amf) {
                    return Err("invalid_first_frame");
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::{Frame, Meta};

    #[test]
    fn idle_recovery_requires_an_automatic_handoff_and_cools_down_only_amf() {
        let mut policy = Policy::default();
        let t = Instant::now();
        let cpu = Target::Cpu.name();
        let amf = Target::Amf.name();
        assert_eq!(Hint::parse("amf desktop idle"), Some(Hint::Idle));
        assert_eq!(Hint::parse("amf desktop active"), Some(Hint::Active));
        assert_eq!(
            Hint::parse("amf contention sustained"),
            Some(Hint::Pressure)
        );
        assert_eq!(Hint::parse("amf desktop idle timeout"), None);
        assert_eq!(policy.request(1, cpu, Hint::Idle, t), None);
        assert_eq!(policy.request(2, amf, Hint::Pressure, t), Some(Target::Cpu));
        policy.committed(3, Target::Cpu);
        assert_eq!(policy.request(4, cpu, Hint::Idle, t), None);
        assert_eq!(policy.request(3, cpu, Hint::Idle, t), Some(Target::Amf));
        assert_eq!(policy.request(3, cpu, Hint::Idle, t), None);
        policy.committed(5, Target::Amf);
        assert_eq!(policy.request(5, amf, Hint::Pressure, t), Some(Target::Cpu));
        policy.committed(6, Target::Cpu);
        assert_eq!(
            policy.request(6, cpu, Hint::Idle, t + Duration::from_secs(44)),
            None
        );
        assert_eq!(
            policy.request(6, cpu, Hint::Idle, t + Duration::from_secs(45)),
            Some(Target::Amf)
        );
        assert_ne!(Target::Cpu.reason(), Target::Amf.reason());
    }

    fn frame(id: u64, hevc: bool, key: bool) -> Event {
        Event::Frame(
            id,
            Frame {
                m: Meta {
                    w: 3840,
                    h: 2160,
                    id: 0,
                    rate: 75,
                    size: 5,
                    hevc,
                    key,
                    high_refresh: false,
                },
                arrived: Instant::now(),
                data: vec![0, 0, 0, 1, 0x65],
            },
        )
    }

    #[test]
    fn cooldown_rechecks_only_live_idle_frames_once() {
        let t = Instant::now();
        let cpu = Target::Cpu.name();
        let due = t + Duration::from_secs(45);
        let parked = || {
            let mut p = Policy::default();
            p.committed(2, Target::Cpu);
            assert_eq!(p.request(2, cpu, Hint::Idle, t), Some(Target::Amf));
            p.committed(3, Target::Amf);
            p.committed(4, Target::Cpu);
            assert_eq!(
                p.observe(
                    4,
                    cpu,
                    &Event::Hint(4, Hint::Idle),
                    t + Duration::from_secs(21)
                ),
                None
            );
            p
        };
        let mut p = parked();
        let heartbeat = frame(4, false, false);
        assert_eq!(
            p.observe(4, cpu, &heartbeat, due - Duration::from_millis(1)),
            None
        );
        assert_eq!(p.observe(4, cpu, &Event::Hint(2, Hint::Active), due), None);
        assert_eq!(p.observe(4, cpu, &frame(2, false, true), due), None);
        assert_eq!(p.observe(4, cpu, &heartbeat, due), Some(Target::Amf));
        assert_eq!(
            p.observe(4, cpu, &heartbeat, due + Duration::from_secs(50)),
            None
        );
        for cancel in [
            Event::Hint(4, Hint::Active),
            Event::Command(Cmd::Key(1, true)),
            Event::Command(Cmd::Mouse(1, 2, 0, false)),
        ] {
            let mut p = parked();
            assert_eq!(p.observe(4, cpu, &cancel, due), None);
            assert_eq!(p.observe(4, cpu, &heartbeat, due), None);
        }
        let mut p = parked();
        assert_eq!(p.observe(5, cpu, &frame(5, false, true), due), None);
        p.committed(6, Target::Cpu);
        assert_eq!(p.observe(6, cpu, &frame(6, false, true), due), None);
    }

    #[test]
    fn only_the_requested_encoders_initial_keyframe_can_commit() {
        let now = Instant::now();
        for target in [Target::Cpu, Target::Amf] {
            let next = Warmup {
                id: 5,
                started: now,
                encoder: (),
                rate: 75,
                target,
            };
            let hevc = target == Target::Amf;
            let ready = |event| next.ready(now, 4, Some(&event));
            assert_eq!(next.ready(now, 4, None), Ok(false));
            assert_eq!(ready(Event::End(3)), Ok(false));
            assert_eq!(ready(frame(4, !hevc, true)), Ok(false));
            assert_eq!(ready(Event::End(5)), Err("eof"));
            assert!(ready(frame(5, !hevc, true)).is_err());
            assert!(ready(frame(5, hevc, false)).is_err());
            assert_eq!(ready(frame(5, hevc, true)), Ok(true));
            assert_eq!(ready(Event::Hint(3, Hint::Active)), Ok(false));
            let motion = ready(Event::Hint(4, Hint::Active));
            assert_eq!(motion, if hevc { Err("activity") } else { Ok(false) });
            let input = ready(Event::Command(Cmd::Mouse(0, 0, 0, false)));
            assert_eq!(input, if hevc { Err("input") } else { Ok(false) });
            let deadline = now + Duration::from_millis(1500);
            assert_eq!(
                next.ready(deadline, 4, Some(&frame(5, hevc, true))),
                Err("timeout")
            );
            assert_eq!(next.ready(deadline, 4, None), Err("timeout"));
        }
    }
}
