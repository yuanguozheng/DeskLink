// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once
#include <stddef.h>
#include <stdint.h>

// Only used when DESKLINK_SCENE_TRACE is enabled on a benchmark child. The
// 48-cell source marker is shared by the Windows fixtures and both viewers.
static inline unsigned scene_marker_pitch(const uint8_t *y, unsigned width, unsigned height, int pitch) {
    if (!y || width != 3840 || height != 2160 || pitch < 3840)
        return 0;
    y += 16 * (size_t)pitch;
    uint64_t bits = 0;
    for (unsigned i = 0; i < 48; i++)
        bits |= (uint64_t)(y[i * 16 + 8] > 125) << i;
    unsigned id = (bits >> 16) & 0xffffff;
    unsigned check = (id ^ (id >> 8) ^ (id >> 16) ^ 0xa5) & 255;
    if ((bits & 0xffff) != 0xd35a || check != bits >> 40 || id >> 20 < 1 || id >> 20 > 4)
        return 0;
    return id;
}

static inline unsigned scene_marker(const uint8_t *y, unsigned width, unsigned height) {
    return scene_marker_pitch(y, width, height, (int)width);
}

// The test's marker and its moving HWND are distinct surfaces. Test for a
// change to the large white window itself as a separate, approximate metric.
// Never log coordinates or pixels. Call only for a verified drag marker.
static inline uint64_t scene_window(const uint8_t *y, unsigned width, unsigned height) {
    if (width != 3840 || height != 2160)
        return 0;
    unsigned best = 0, left = 0, top = 0;
    for (unsigned j = 105; j < height - 64; j += 23) {
        unsigned run = 0;
        for (unsigned i = 64; i < width - 64; i += 16) {
            run = y[j * width + i] > 228 ? run + 16 : 0;
            if (run > best) {
                best = run;
                left = i + 16 - run;
                top = j;
            }
        }
    }
    if (best < 420)
        return 0;
    unsigned right = left + best - 16;
    while (left && y[top * width + left - 1] > 228)
        left--;
    while (right < width && y[top * width + right] > 228)
        right++;
    unsigned bottom = top;
    while (top && y[(top - 1) * width + left + 20] > 228)
        top--;
    while (bottom + 1 < height && y[(bottom + 1) * width + left + 20] > 228)
        bottom++;
    return (((uint64_t)left * 4096 + right) * 2161 + top) * 2161 + bottom;
}
