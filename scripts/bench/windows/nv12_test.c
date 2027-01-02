// 在具备 AVX2 的 x86-64 主机上比较生产转换路径，包含行填充和非对齐光标区域。
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "../../../host/portable/nv12.h"

static int check(int w, int h, int pad) {
    int pitch = 4 * w + pad, stride = w + pad;
    size_t len = stride * h * 3 / 2 + 32;
    unsigned char *src = malloc(pitch * h + 1), *a = malloc(len), *b = malloc(len);
    if (!src || !a || !b)
        abort();
    unsigned seed = 123;
    for (int i = 0; i <= pitch * h; ++i) {
        seed = seed * 1664525u + 1013904223u;
        src[i] = seed >> 24;
    }
    for (int i = 0; i < w && i < 32; ++i)
        for (int j = 0; j < 3; ++j)
            src[1 + i * 4 + j] = src[1 + pitch + i * 4 + j] = ((i >> (j + 1)) & 1) * 255;
    memset(a, 0xa5, len);
    memset(b, 0xa5, len);
    convert_avx2(src + 1, pitch, w, h, a + 1, a + 1 + h * stride, stride);
    int failed = 0;
    for (int lanes = 1; lanes <= 4 && !failed; lanes++) {
        memset(b, 0xa5, len);
        for (int i = lanes - 1; i >= 0; i--) {
            int y = nv12_row(h, i, lanes), end = nv12_row(h, i + 1, lanes);
            if ((y | end) & 1 || end < y || end > h)
                abort();
            convert(src + 1 + y * pitch, pitch, w, end - y, b + 1 + y * stride,
                    b + 1 + (h + y / 2) * stride, stride);
        }
        failed = memcmp(a, b, len) != 0;
    }
    free(src);
    free(a);
    free(b);
    if (failed)
        fprintf(stderr, "mismatch %dx%d pad=%d\n", w, h, pad);
    return failed;
}
int main(void) {
    if (!__builtin_cpu_supports("avx2"))
        return 77;
    for (int w = 2; w <= 256; w += 2)
        if (check(w, 64, 13))
            return 1;
    if (check(3840, 2160, 0) || check(2160, 3840, 64) || check(2960, 1202, 33) ||
        check(1920, 1078, 17))
        return 1;
    printf("132 cases passed for 1-4 lanes, VNNI=%d\n", !!__builtin_cpu_supports("avx512vnni"));
    return 0;
}
