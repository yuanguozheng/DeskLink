// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once
#include <stdint.h>

// x264 VBV in kbit, not a queue or a presentation delay. With 12 independent
// slices a 40 ms budget can exhaust the first rows on a fast full-screen
// scroll. Allow a larger picture on the fast path and shrink the burst
// allowance again as soon as the feedback controller lowers the target.
static inline unsigned cpu_vbv_kbit(unsigned mbps, int fast_4k) {
    unsigned ms = 40;
    if (fast_4k && mbps > 50)
        ms = mbps >= 75 ? 90 : 40 + 2 * (mbps - 50);
    return mbps * ms;
}

// While the 60 Hz source is moving, give a decoder refresh a chance to
// carry the next picture. A duplicate IDR just ahead of that picture spends
// the wire budget twice. Never wait for a first frame or for an idle source.
static inline unsigned refresh_wait_ms(int64_t now, int64_t sent, int64_t freq) {
    if (!sent || sent > now)
        return 0;
    int64_t remaining = freq * 18 / 1000 - (now - sent);
    if (remaining <= 0)
        return 0;
    unsigned ms = (unsigned)((remaining * 1000 + freq - 1) / freq);
    return ms > 8 ? 8 : ms;
}

// A 60 Hz producer and a second periodic sampling clock can slip by nearly
// a whole frame even when encoding takes only 5 ms. Let the encoder start
// early, with at most half a frame of credit for short capture bursts.
static inline int64_t sample_limit(int64_t next, int64_t now, int64_t freq) {
    int64_t period = (freq + 30) / 60;
    int64_t earliest = now - period / 2;
    return (next < earliest ? earliest : next) + period;
}

typedef struct {
    int64_t previous, next;
} FrameClock;

// Adjust the phase after encoding, when both capture and codec jitter are
// known. No queue, synthetic pictures or waits after idle/late arrivals.
static inline int64_t packet_deadline(FrameClock *clock, int64_t now, int64_t freq) {
    int64_t period = (freq + 30) / 60;
    int64_t target = clock->next;
    if (!clock->previous || now - clock->previous >= period * 3 / 2 ||
        now - target > period / 2) {
        target = now;
    } else {
        int64_t error = now + freq / 500 - target;
        int64_t correction = error / (error > 0 ? 8 : 32);
        int64_t step = freq / 10000;
        if (correction > step)
            correction = step;
        if (correction < -step)
            correction = -step;
        target += correction;
        if (target > now + freq / 200)
            target = now + freq / 200;
    }
    clock->previous = now;
    clock->next = target + period;
    return target > now ? target : now;
}
