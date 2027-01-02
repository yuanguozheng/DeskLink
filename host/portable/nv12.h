#pragma once
#include <immintrin.h>

__attribute__((target("avx2"))) static void
convert_avx2(const unsigned char *restrict src, int pitch, int w, int h,
             unsigned char *restrict dest, unsigned char *restrict chroma, int stride) {
    for (int y = 0; y < h; y += 2) {
        const unsigned char *a = src + y * pitch, *b = a + pitch;
        unsigned char *yy = dest + y * stride, *uv = chroma + y / 2 * stride;
        for (int x = 0; x < w; x++) {
            yy[x] = 16 + ((16 * a[4 * x] + 157 * a[4 * x + 1] + 47 * a[4 * x + 2] + 128) >> 8);
            yy[stride + x] =
                16 + ((16 * b[4 * x] + 157 * b[4 * x + 1] + 47 * b[4 * x + 2] + 128) >> 8);
        }
        for (int x = 0; x < w; x += 2) {
            int B = a[4 * x] + b[4 * x] + a[4 * x + 4] + b[4 * x + 4];
            int G = a[4 * x + 1] + b[4 * x + 1] + a[4 * x + 5] + b[4 * x + 5];
            int R = a[4 * x + 2] + b[4 * x + 2] + a[4 * x + 6] + b[4 * x + 6];
            uv[x] = 128 + ((112 * B - 86 * G - 26 * R + 512) >> 10);
            uv[x + 1] = 128 + ((112 * R - 102 * G - 10 * B + 512) >> 10);
        }
    }
}

// 每个 BGRA 像素做一次无符号字节与有符号系数的点积。
// 157 超出 int8 范围，将绿色拆成 256 - 99，直接加回原像素中的 G 字节。
__attribute__((target("avx512f,avx512vnni"))) static inline __m128i luma16(__m512i p) {
    __m512i base = _mm512_add_epi32(_mm512_and_si512(p, _mm512_set1_epi32(0xff00)),
                                    _mm512_set1_epi32(16 * 256 + 128));
    return _mm512_cvtepi32_epi8(
        _mm512_srli_epi32(_mm512_dpbusd_epi32(base, p, _mm512_set1_epi32(0x002f9d10)), 8));
}

__attribute__((target("avx512f,avx512vnni"))) static void
convert_vnni(const unsigned char *restrict src, int pitch, int w, int h,
             unsigned char *restrict dest, unsigned char *restrict chroma, int stride) {
    const __m512i even =
        _mm512_setr_epi32(0, 16, 2, 18, 4, 20, 6, 22, 8, 24, 10, 26, 12, 28, 14, 30);
    const __m512i odd = _mm512_add_epi32(even, _mm512_set1_epi32(1));
    // BGRA 小端打包，Cb 系数为 (112,-86,-26,0)，Cr 为 (-10,-102,112,0)。
    const __m512i cb = _mm512_set1_epi32(0x00e6aa70), cr = _mm512_set1_epi32(0x00709af6);
    const __m512i bias = _mm512_set1_epi32(128 * 512 + 256);
    for (int y = 0; y < h; y += 2) {
        const unsigned char *a = src + y * pitch;
        unsigned char *yy = dest + y * stride, *uv = chroma + y / 2 * stride;
        for (int x = 0; x < w; x += 16) {
            __m512i p = _mm512_loadu_si512(a + 4 * x), q = _mm512_loadu_si512(a + 4 * x + pitch);
            _mm_storeu_si128((__m128i *)(yy + x), luma16(p));
            _mm_storeu_si128((__m128i *)(yy + x + stride), luma16(q));
            // 先按列累加两行色度，再合并相邻列，保持 2x2 采样只舍入一次。
            __m512i u = _mm512_dpbusd_epi32(_mm512_dpbusd_epi32(bias, p, cb), q, cb);
            __m512i v = _mm512_dpbusd_epi32(_mm512_dpbusd_epi32(bias, p, cr), q, cr);
            __m512i sum = _mm512_add_epi32(_mm512_permutex2var_epi32(u, even, v),
                                           _mm512_permutex2var_epi32(u, odd, v));
            _mm_storeu_si128((__m128i *)(uv + x), _mm512_cvtepi32_epi8(_mm512_srli_epi32(sum, 10)));
        }
    }
}
// 裁剪后的光标块可能不足 16 像素，避免跨行读取或写到光标区域外。
static int use_vnni(int w) {
    return w % 16 == 0 && __builtin_cpu_supports("avx512f") && __builtin_cpu_supports("avx512vnni");
}

// Relative to the top of an even-height region. Never split a 2x2 UV sample.
static inline int nv12_row(int height, int part, int count) {
    return (height / 2 * part / count) * 2;
}

static void convert(const unsigned char *src, int pitch, int w, int h, unsigned char *dest,
                    unsigned char *chroma, int stride) {
    if (use_vnni(w))
        convert_vnni(src, pitch, w, h, dest, chroma, stride);
    else
        convert_avx2(src, pitch, w, h, dest, chroma, stride);
}
