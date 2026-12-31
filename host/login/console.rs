// WTS_CONNECTSTATE_CLASS 中 0 为 Active、1 为 Connected、4 为 Disconnected。
// 登录界面可能尚无活跃用户，但仍属于物理控制台。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Console {
    pub session: u32,
    pub locked: bool,
}
pub(crate) fn select(session: u32, state: i32, unlocked: bool) -> Option<Console> {
    if session == 0 || session == u32::MAX || !matches!(state, 0 | 1 | 4) {
        return None;
    }
    Some(Console {
        session,
        locked: state != 0 || !unlocked,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn console_covers_login_lock_unlock() {
        // 实机登录界面为 Connected，不能依赖 Active 才启动工作进程。
        assert_eq!(
            select(3, 1, false),
            Some(Console {
                session: 3,
                locked: true
            })
        );
        assert_eq!(
            select(3, 1, true),
            Some(Console {
                session: 3,
                locked: true
            })
        );
        assert_eq!(
            select(3, 4, true),
            Some(Console {
                session: 3,
                locked: true
            })
        );
        assert_eq!(
            select(2, 0, false),
            Some(Console {
                session: 2,
                locked: true
            })
        );
        assert_eq!(
            select(2, 0, true),
            Some(Console {
                session: 2,
                locked: false
            })
        );
    }
    #[test]
    fn console_rejects_session_zero_and_transitions() {
        assert_eq!(select(0, 0, true), None);
        assert_eq!(select(u32::MAX, 1, false), None);
        for state in [2, 3, 5, 6, 7, 8, 9] {
            assert_eq!(select(2, state, false), None);
        }
    }
}

pub(crate) const NEED_SECURE: u32 = 75;
pub(crate) const NEED_NORMAL: u32 = 76;
#[derive(Default)]
pub(crate) struct DesktopState {
    input: Option<Console>,
}
impl DesktopState {
    pub fn feedback(&mut self, current: Console, worker_secure: bool, code: u32) {
        // 实机主动锁屏再解锁后，WTS 可能继续报告 LOCK。
        // 只有本服务启动的工作进程可反馈实际输入桌面；不能用滞后的 WTS 标记否决它。
        self.input = match (worker_secure, code) {
            (false, NEED_SECURE) => Some(Console {
                session: current.session,
                locked: true,
            }),
            (true, NEED_NORMAL) => Some(Console {
                session: current.session,
                locked: false,
            }),
            _ => None,
        };
    }
    pub fn select(&mut self, mut current: Console) -> Console {
        match self.input {
            Some(input) if input.session == current.session => current.locked = input.locked,
            _ => self.input = None,
        }
        current
    }
}
#[cfg(test)]
#[test]
fn actual_input_desktop_recovers_from_stale_wts_lock() {
    let mut mode = DesktopState::default();
    let normal = Console {
        session: 2,
        locked: false,
    };
    mode.feedback(normal, false, NEED_SECURE);
    assert!(mode.select(normal).locked);
    mode.feedback(
        Console {
            session: 2,
            locked: true,
        },
        true,
        NEED_NORMAL,
    );
    assert!(!mode.select(normal).locked);
    mode.feedback(normal, true, NEED_NORMAL);
    assert!(!mode.select(normal).locked);
    mode.feedback(normal, false, NEED_SECURE);
    assert!(
        !mode
            .select(Console {
                session: 3,
                locked: false
            })
            .locked
    );
}

#[cfg(test)]
#[test]
fn actual_desktop_override_resets_after_crash_and_observes_next_lock() {
    let locked = Console {
        session: 2,
        locked: true,
    };
    let mut mode = DesktopState::default();
    mode.feedback(locked, true, NEED_NORMAL);
    assert!(!mode.select(locked).locked);
    mode.feedback(locked, false, NEED_SECURE);
    assert!(mode.select(locked).locked);
    mode.feedback(locked, true, NEED_NORMAL);
    assert!(!mode.select(locked).locked);
    mode.feedback(locked, false, 1);
    assert!(mode.select(locked).locked);
}
