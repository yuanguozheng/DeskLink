#pragma once
#include <stdint.h>

// 只在已允许 CPU 分流的机器上使用。两个连续窗口都必须有密集桌面更新、
// 多次独立合帧和持续的本地编码延迟。单次停顿、指针活动和低帧率内容不触发。
typedef struct {
    int64_t start;
    unsigned frames, slow, merged, streak;
} DesktopPressure;

// WGC can coalesce frames before they reach the pool. A frame we actually
// drained without encoding is stronger evidence than a low capture rate.
typedef struct {
    int64_t start;
    unsigned frames, full, streak;
    int skipped, previous_skip;
} EncoderPressure;

// 仅从 x264 已逐字节比较过的 NV12 帧判断静止，低帧率内容仍算活动。
// 连续静止只发一次通知。保活中断、系统休眠不能累积为静止时间。
typedef struct {
    int64_t last, since;
    int reported;
} DesktopIdle;

static int desktop_idle(DesktopIdle *p, int64_t now, int64_t freq, int changed) {
    int interrupted = !p->last || now < p->last || now - p->last > freq;
    p->last = now;
    if (changed || interrupted) {
        p->since = now;
        if (p->reported) {
            p->reported = 0;
            return -1;
        }
    } else if (!p->reported && now - p->since >= 8 * freq) {
        p->reported = 1;
        return 1;
    }
    return 0;
}

static int encoder_pressure(EncoderPressure *p, int64_t ready, int64_t freq, int cost_us,
                            unsigned depth, int accumulated) {
    if (!p->start) {
        p->start = ready;
        return 0;
    }
    // Two frames in flight for over two display periods. Count service
    // time before packet pacing, so the controller never trips itself.
    p->full += depth >= 2 && cost_us >= 34000;
    p->skipped |= accumulated > 0;
    if (++p->frames < 6)
        return 0;
    int64_t elapsed = ready - p->start;
    int busy = elapsed >= freq * 111 / 1000 && elapsed <= freq * 156 / 1000 && p->full >= 5;
    unsigned streak = busy ? p->streak + 1 : 0;
    int skipped = p->skipped || p->previous_skip;
    *p = (EncoderPressure){.start = ready, .streak = streak, .previous_skip = busy && p->skipped};
    // Require twice as much evidence on drivers without a visible backlog.
    return streak >= (skipped ? 2u : 4u);
}

static int desktop_pressure(DesktopPressure *p, int64_t end, int64_t freq, int cost_us,
                            int accumulated) {
    if (!p->start) {
        p->start = end;
        return 0;
    }
    p->slow += cost_us > 30000;
    p->merged += accumulated > 0;
    if (++p->frames < 24)
        return 0;
    // 24 帧耗时 480–600 ms 对应 40–50 fps，至少五次合帧且更新需求接近 60 Hz。
    int64_t elapsed = end - p->start;
    // 沿用长窗口 32/60 的慢帧比例，向上取整到 13/24。
    int busy = elapsed >= freq * 48 / 100 && elapsed <= freq * 60 / 100 &&
               p->slow >= 13 && p->merged >= 5 &&
               (24 + p->merged) * freq >= elapsed * 55;
    unsigned streak = busy ? p->streak + 1 : 0;
    *p = (DesktopPressure){.start = end, .streak = streak};
    return streak >= 2;
}
