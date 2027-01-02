// 输入为微秒时钟。模拟持续争用、单次长帧、静止和慢速视频。
#include <assert.h>
#include <stdio.h>
#include "../../../host/portable/amf_pressure.h"

static int window(DesktopPressure *p, int step, int cost, int every) {
    int64_t start = p->start;
    for (int i = 1; i <= 24; i++) {
        int signal = desktop_pressure(p, start + i * step, 1000000, cost, i % every == 0);
        if (signal) {
            assert(i == 24);
            return 1;
        }
    }
    return 0;
}
int main(void) {
    DesktopPressure p = {0};
    assert(!desktop_pressure(&p, 1000000, 1000000, 0, 0));
    assert(!window(&p, 21700, 35000, 4));
    assert(!window(&p, 16667, 35000, 4));
    assert(!window(&p, 21700, 35000, 4));
    assert(!window(&p, 21700, 35000, 24));
    assert(!window(&p, 21700, 20000, 3));
    assert(!window(&p, 33333, 35000, 2));
    assert(!window(&p, 500000, 500000, 1));
    assert(!window(&p, 21700, 35000, 4));
    assert(window(&p, 21700, 35000, 4));
    // 每 24 次更新中，12 次慢帧不能触发，13 次则需连续两组。
    p = (DesktopPressure){.start = 1000000};
    int64_t now = p.start;
    for (int group = 0; group < 4; group++) {
        for (int i = 0; i < 24; i++) {
            now += 21700;
            int slow = i < (group < 2 ? 12 : 13);
            int signal = desktop_pressure(&p, now, 1000000, slow ? 30001 : 30000, i % 4 == 0);
            assert(signal == (group == 3 && i == 23));
        }
    }
    // Neither a slow encoder alone, sustained 60 Hz, a 30 Hz source
    // nor an isolated burst can trip the short queue-pressure path.
    EncoderPressure q = {.start = 1000000};
    now = q.start;
    for (int group = 0; group < 8; ++group) {
        int step = group == 0 ? 33333 : group == 1 ? 16667 : 19500;
        for (int i = 0; i < 6; ++i) {
            now += step;
            unsigned depth = group == 2 || (group == 5 && i >= 4) ? 1 : 2;
            int signal = encoder_pressure(&q, now, 1000000, group == 3 ? 33999 : 35000, depth,
                                          group != 7 && !i);
            assert(signal == (group == 7 && i == 5));
        }
    }
    // A stale skip cannot reduce the threshold for a later sequence.
    q = (EncoderPressure){.start = now};
    for (int i = 1; i <= 36; ++i) {
        now += 22000;
        int signal = encoder_pressure(&q, now, 1000000, 39000, i > 6 && i <= 12 ? 1 : 2, i == 3);
        assert(signal == (i == 36));
    }
    // 模拟保活、低帧率内容、长时间阻塞和第二轮静止。
    DesktopIdle idle = {0};
    now = 1000000;
    for (int i = 0; i < 40; ++i)
        assert(!desktop_idle(&idle, now += 500000, 1000000, i % 5 == 0));
    assert(!desktop_idle(&idle, now += 14000000, 1000000, 0));
    for (int cycle = 0; cycle < 2; ++cycle) {
        for (int i = 1; i <= 32; ++i)
            assert(desktop_idle(&idle, now += 500000, 1000000, 0) == (i == 16));
        if (!cycle)
            assert(desktop_idle(&idle, now += 10000, 1000000, 1) == -1);
        else
            assert(desktop_idle(&idle, now += 1500000, 1000000, 0) == -1);
        assert(!desktop_idle(&idle, now += 10000, 1000000, 1));
    }
    puts("pressure tests passed");
}
