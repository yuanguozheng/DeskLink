// SPDX-License-Identifier: GPL-3.0-or-later
#include "../../../host/portable/frame_clock.h"
#include <assert.h>
#include <stdio.h>

int main(void) {
    for (unsigned mbps = 8; mbps <= 240; ++mbps) {
        assert(cpu_vbv_kbit(mbps, 0) == mbps * 40);
        assert(cpu_vbv_kbit(mbps, 1) > cpu_vbv_kbit(mbps - 1, 1));
        assert(cpu_vbv_kbit(mbps, 1) <= mbps * 90);
    }
    assert(cpu_vbv_kbit(50, 1) == 2000);
    assert(cpu_vbv_kbit(75, 1) == 6750);
    assert(cpu_vbv_kbit(240, 1) == 21600);
    const int64_t hz = 10000000, period = (hz + 30) / 60;
    assert(!refresh_wait_ms(hz, 0, hz));
    assert(!refresh_wait_ms(hz, hz + 1, hz));
    assert(refresh_wait_ms(hz, hz, hz) == 8);
    assert(refresh_wait_ms(hz + period, hz, hz) == 2);
    assert(refresh_wait_ms(hz + 179999, hz, hz) == 1);
    assert(!refresh_wait_ms(hz + 180000, hz, hz));
    assert(!refresh_wait_ms(2 * hz, hz, hz));
    FrameClock clock = {0};
    int64_t begin = 15682754536424, now = begin;
    assert(packet_deadline(&clock, now, hz) == now);
    // Alternating early and late packets. Only the most recent timestamp is
    // available, never insert an extra frame to bridge a missed refresh.
    int64_t previous = now;
    for (int i = 1; i <= 1000; i++) {
        now = begin + i * period + (i & 1 ? 8000 : -8000);
        int64_t target = packet_deadline(&clock, now, hz);
        assert(target >= now && target - now <= hz / 200);
        if (i > 80) {
            assert(target - previous <= period + hz / 10000);
            assert(target - previous >= period - hz / 10000);
        }
        previous = target;
    }
    now += 2 * period;
    assert(packet_deadline(&clock, now, hz) == now);
    now += hz * 120;
    assert(packet_deadline(&clock, now, hz) == now);
    assert(packet_deadline(&clock, now + period / 8, hz) <= now + period / 8 + hz / 200);
    // 120 Hz input may borrow only half a frame, even after being idle.
    int64_t next = 0;
    for (int i = 0; i < 1200; ++i) {
        int64_t at = now + i * hz / 120;
        if (at < next)
            at = next;
        next = sample_limit(next, at, hz);
    }
    assert(next == now + 1200 * period - period / 2);
    assert(sample_limit(next, next + hz, hz) == next + hz + period - period / 2);
    puts("frame clock passed");
    return 0;
}
