// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once
#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11.h>
#include <dxgi1_3.h>
#include <stdint.h>
#include <libavcodec/avcodec.h>

typedef struct DLView DLView;
typedef struct {
    int32_t hardware;
    int32_t status;
    uint32_t presented;
    uint32_t refreshed;
    int64_t sync_qpc;
    int64_t refresh_us, blank_us, compose_us, flip_us;
} DLPresent;

// 所有调用均在同一工作线程执行。禁用输入的子窗口由界面线程持有。
DLView *dl_view_new(HWND window, int software);
int dl_view_reset(DLView *view, int width, int height, int hevc);
int dl_view_decode(DLView *view, const uint8_t *bytes, int size, uint32_t id);
int dl_view_present(DLView *view, DLPresent *result, int stats);
int dl_view_snapshot(DLView *view, uint8_t *rgba, size_t size);
void dl_view_drop(DLView *view);

typedef struct DLDraw DLDraw;
DLDraw *dl_draw_new(HWND window, ID3D11Device *device, ID3D11DeviceContext *ctx);
void dl_draw_drop(DLDraw *draw);
HRESULT dl_draw_frame(DLDraw *draw, AVFrame *frame, DLPresent *result, int stats);
int dl_draw_snapshot(DLDraw *draw, uint8_t *rgba, size_t size);
#define RELEASE(p) do { if (p) { IUnknown_Release((IUnknown *)(p)); (p) = NULL; } } while (0)
