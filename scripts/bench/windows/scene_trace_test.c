// SPDX-License-Identifier: GPL-3.0-or-later
#include "../../../host/portable/scene_trace.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

enum { width = 3840, height = 2160 };
static uint8_t luma[width * height];

static void draw(unsigned id) {
    uint64_t check = (id ^ (id >> 8) ^ (id >> 16) ^ 0xa5) & 255;
    uint64_t bits = 0xd35a | (uint64_t)id << 16 | check << 40;
    for (unsigned i = 0; i < 48; ++i)
        luma[width * 16 + 8 + i * 16] = bits & ((uint64_t)1 << i) ? 235 : 16;
}

int main(void) {
    assert(!scene_marker(luma, width, height));
    draw(0x30000a);
    assert(scene_marker(luma, width, height) == 0x30000a);
    assert(!scene_marker_pitch(NULL, width, height, width));
    assert(!scene_marker_pitch(luma, width, height, -1));
    assert(!scene_marker_pitch(luma, width, height, width - 64));
    uint8_t padded[(width + 64) * 17] = {0};
    memcpy(padded + (width + 64) * 16, luma + width * 16, width);
    assert(scene_marker_pitch(padded, width, height, width + 64) == 0x30000a);
    assert(!scene_marker(luma, 1280, 720));
    luma[width * 16 + 8 + 43 * 16] ^= 255;
    assert(!scene_marker(luma, width, height));
    draw(0x500001);
    assert(!scene_marker(luma, width, height));
    draw(0x200001);
    assert(!scene_window(luma, width, height));
    for (int i = 340; i < 1000; i++)
        memset(luma + width * i + 500, 235, 800);
    uint64_t first = scene_window(luma, width, height);
    assert(first);
    draw(0x200002);
    assert(first == scene_window(luma, width, height));
    memset(luma + width * 339 + 500, 235, 800);
    assert(first != scene_window(luma, width, height));
    memset(luma + width * 339 + 500, 0, 800);
    for (int i = 340; i < 1000; i++)
        luma[width * i + 1300] = 235;
    assert(first != scene_window(luma, width, height));
    memset(luma, 255, sizeof(luma));
    assert(scene_window(luma, width, height));
    puts("scene trace passed");
    return 0;
}
