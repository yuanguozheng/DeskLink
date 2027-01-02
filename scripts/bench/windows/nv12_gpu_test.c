// SPDX-License-Identifier: GPL-3.0-or-later
// Synthetic BGRA textures only. No monitor capture or desktop permissions.
#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11.h>
#include <d3dcompiler.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#define ICON 128
#define CHECK(x)                                                                                   \
    do {                                                                                           \
        HRESULT hr_ = (x);                                                                         \
        if (FAILED(hr_)) {                                                                         \
            fprintf(stderr, "line %u hr=%lx\n", __LINE__, hr_);                                    \
            exit(1);                                                                               \
        }                                                                                          \
    } while (0)
#define diagnostic(...) fprintf(stderr, __VA_ARGS__)
#include "../../../host/portable/nv12.h"
#include "../../../host/portable/nv12_gpu.h"
#define W 3840
#define H 2160
#define N (W * H)
#define YUV (N * 3 / 2)
static uint32_t pixels[N];
static uint8_t ref[YUV];

static void generate(unsigned sample) {
    uint32_t seed = 0x582c294u + sample;
    for (unsigned i = 0; i < N; ++i) {
        // Sweep all RGB triples in three frames. Then exercise arbitrary
        // chroma sums, extremes, alpha and byte-rounding boundaries.
        if (sample < 3) {
            pixels[i] = (i + sample * N) | 0xff000000u;
        } else {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            pixels[i] = sample == 3 ? ((i ^ (i / W)) & 1 ? 0xff00ff00 : 0x00ff00ff) : seed;
        }
    }
    convert((const unsigned char *)pixels, W * 4, W, H, ref, ref + N, W);
}

static void validate(GpuConvert *g, ID3D11Device *dev, ID3D11DeviceContext *dc,
                     ID3D11Texture2D *image, unsigned sample) {
    RECT clip = {W - ICON, H - ICON, W, H};
    if (!gpu_convert(g, dev, dc, image, W, H, 0, clip))
        exit(2);
    ID3D11Resource *stage = (ID3D11Resource *)g->readback[0];
    D3D11_MAPPED_SUBRESOURCE map;
    CHECK(ID3D11DeviceContext_Map(dc, stage, 0, D3D11_MAP_READ, 0, &map));
    const uint8_t *bytes = map.pData;
    if (memcmp(bytes, ref, YUV)) {
        for (int i = 0; i < YUV; i++)
            if (bytes[i] != ref[i]) {
                fprintf(stderr, "sample=%u byte=%d expected=%d actual=%d\n", sample, i, ref[i],
                        bytes[i]);
                exit(3);
            }
    }
    for (int j = 0; j < ICON; j++) {
        if (memcmp(bytes + YUV + j * ICON * 4, pixels + (clip.top + j) * W + clip.left, ICON * 4)) {
            fprintf(stderr, "sample=%u cursor row=%d\n", sample, j);
            exit(4);
        }
    }
    ID3D11DeviceContext_Unmap(dc, stage, 0);
}
static void wait_result(ID3D11DeviceContext *dc, ID3D11Query *query, void *data, UINT size) {
    ULONGLONG start = GetTickCount64();
    HRESULT hr;
    while ((hr = ID3D11DeviceContext_GetData(dc, (ID3D11Asynchronous *)query, data, size, 0)) ==
           S_FALSE) {
        if (GetTickCount64() - start > 3000)
            exit(5);
        Sleep(1);
    }
    CHECK(hr);
}
static void profile(GpuConvert *g, ID3D11Device *dev, ID3D11DeviceContext *dc,
                    ID3D11Texture2D *image) {
    enum { RUNS = 40 };
    ID3D11Query *disjoint = NULL, *q[RUNS + 1];
    D3D11_QUERY_DESC cfg = {.Query = D3D11_QUERY_TIMESTAMP_DISJOINT};
    CHECK(ID3D11Device_CreateQuery(dev, &cfg, &disjoint));
    cfg.Query = D3D11_QUERY_TIMESTAMP;
    for (int i = 0; i <= RUNS; i++)
        CHECK(ID3D11Device_CreateQuery(dev, &cfg, &q[i]));
    ID3D11DeviceContext_Begin(dc, (ID3D11Asynchronous *)disjoint);
    ID3D11DeviceContext_End(dc, (ID3D11Asynchronous *)q[0]);
    for (int i = 1; i <= RUNS; i++) {
        if (!gpu_convert(g, dev, dc, image, W, H, i % 3, (RECT){0}))
            exit(6);
        ID3D11DeviceContext_End(dc, (ID3D11Asynchronous *)q[i]);
    }
    ID3D11DeviceContext_End(dc, (ID3D11Asynchronous *)disjoint);
    D3D11_QUERY_DATA_TIMESTAMP_DISJOINT freq;
    wait_result(dc, disjoint, &freq, sizeof(freq));
    ID3D11Query_Release(disjoint);
    if (freq.Disjoint || !freq.Frequency) {
        fputs("GPU clock changed, timing unavailable\n", stderr);
        exit(8);
    }
    UINT64 last = 0;
    for (int i = 0; i <= RUNS; i++) {
        UINT64 now;
        wait_result(dc, q[i], &now, sizeof(now));
        ID3D11Query_Release(q[i]);
        if (i)
            printf("gpu_us %.3f\n", (now - last) * 1.0e6 / freq.Frequency);
        last = now;
    }
}
int main(void) {
    ID3D11Device *dev = NULL;
    ID3D11DeviceContext *dc = NULL;
    CHECK(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0, D3D11_SDK_VERSION,
                            &dev, NULL, &dc));
    D3D11_TEXTURE2D_DESC desc = {.Width = W,
                                 .Height = H,
                                 .MipLevels = 1,
                                 .ArraySize = 1,
                                 .Format = DXGI_FORMAT_B8G8R8A8_UNORM,
                                 .SampleDesc = {1, 0},
                                 .Usage = D3D11_USAGE_DEFAULT,
                                 .BindFlags = D3D11_BIND_SHADER_RESOURCE};
    ID3D11Texture2D *image;
    CHECK(ID3D11Device_CreateTexture2D(dev, &desc, NULL, &image));
    GpuConvert g = {0};
    if (init_gpu_convert(&g, dev, W, H))
        return 7;
    for (unsigned sample = 0; sample < 12; sample++) {
        generate(sample);
        ID3D11DeviceContext_UpdateSubresource(dc, (ID3D11Resource *)image, 0, NULL, pixels, W * 4,
                                              0);
        validate(&g, dev, dc, image, sample);
    }
    puts("passed 12 x 3840x2160 NV12 + BGRA cursor");
    profile(&g, dev, dc, image);
    return 0;
}
