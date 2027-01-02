// 在 Linux 上模拟 DXGI 元数据、复制和乱序复用的 CPU 缓冲槽，逐帧对照全图。
#include "../../../host/portable/nv12.h"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#define min(a, b) ((a) < (b) ? (a) : (b))
#define max(a, b) ((a) > (b) ? (a) : (b))
#define S_OK 0
enum { W = 190, H = 108 };
typedef unsigned UINT;
typedef struct {
    int64_t QuadPart;
} LARGE_INTEGER;
typedef struct {
    int Visible, x, y;
} DXGI_OUTDUPL_POINTER_POSITION;
typedef struct {
    LARGE_INTEGER LastPresentTime, LastMouseUpdateTime;
    UINT AccumulatedFrames;
    DXGI_OUTDUPL_POINTER_POSITION PointerPosition;
} DXGI_OUTDUPL_FRAME_INFO;
typedef struct {
    int left, top, right, bottom;
} RECT;
typedef struct {
    RECT DestinationRect;
} DXGI_OUTDUPL_MOVE_RECT;
typedef struct {
    RECT dirty, move;
    int error;
} IDXGIOutputDuplication;
typedef struct {
    unsigned left, top, front, right, bottom, back;
} D3D11_BOX;
typedef struct {
    uint32_t pixels[H][W];
} ID3D11Texture2D;
typedef ID3D11Texture2D ID3D11Resource;
typedef int ID3D11DeviceContext;

static int IDXGIOutputDuplication_GetFrameDirtyRects(IDXGIOutputDuplication *d, UINT len, RECT *r,
                                                     UINT *n) {
    assert(len >= sizeof(*r));
    *r = d->dirty;
    *n = sizeof(*r);
    return d->error;
}
static int IDXGIOutputDuplication_GetFrameMoveRects(IDXGIOutputDuplication *d, UINT len,
                                                    DXGI_OUTDUPL_MOVE_RECT *r, UINT *n) {
    assert(len >= sizeof(*r));
    r->DestinationRect = d->move;
    *n = d->move.right ? sizeof(*r) : 0;
    return 0;
}
static void ID3D11DeviceContext_CopyResource(ID3D11DeviceContext *dc, ID3D11Resource *dst,
                                             ID3D11Resource *src) {
    *dst = *src;
}
static void ID3D11DeviceContext_CopySubresourceRegion(ID3D11DeviceContext *dc, ID3D11Resource *dst,
                                                      int i, int x, int y, int z,
                                                      ID3D11Resource *src, int j, D3D11_BOX *box) {
    for (unsigned row = box->top; row < box->bottom; row++)
        memcpy(&dst->pixels[y + row - box->top][x], &src->pixels[row][box->left],
               4 * (box->right - box->left));
}
#include "../../../host/portable/dxgi_damage.h"

int main(void) {
    InitialPointer saved = {0};
    DXGI_OUTDUPL_FRAME_INFO info = {0};
    assert(!first_desktop(&saved, &info));
    info.LastMouseUpdateTime.QuadPart = 1;
    info.PointerPosition.Visible = 1;
    assert(!first_desktop(&saved, &info));
    info.LastMouseUpdateTime.QuadPart = 2;
    info.PointerPosition.x = 45;
    assert(!first_desktop(&saved, &info));
    info = (DXGI_OUTDUPL_FRAME_INFO){.LastPresentTime = {3}};
    assert(first_desktop(&saved, &info));
    assert(info.LastMouseUpdateTime.QuadPart == 2 && info.PointerPosition.Visible &&
           info.PointerPosition.x == 45);
    info = (DXGI_OUTDUPL_FRAME_INFO){.AccumulatedFrames = 1, .LastMouseUpdateTime = {4}};
    assert(first_desktop(&saved, &info));
    assert(info.LastMouseUpdateTime.QuadPart == 4 && !info.PointerPosition.Visible);
    if (!__builtin_cpu_supports("avx2"))
        return 77;
    RECT full = {0, 0, W, H}, gpu[3] = {full, full, full}, cpu[3] = {full, full, full};
    static ID3D11Texture2D stage[3], src;
    static unsigned char nv[3][W * H * 3 / 2], expected[W * H * 3 / 2];
    for (int f = 0; f < 1200; f++) {
        int i = f % 3, j = (f / 5 + f) % 3, x = f * 19 % W, y = f * 29 % H;
        IDXGIOutputDuplication d = {{x, y, x + 1, y + 1}, {0}, 0};
        src.pixels[y][x] = f * 174321u;
        if (f % 7 == 0) {
            d.move = (RECT){W - 1, H - 1, W, H};
            src.pixels[H - 1][W - 1] = f * 63377u;
        }
        if (f % 61 == 0) {
            d.error = 1;
            memset(&src, f, sizeof(src));
        }
        if (f % 53 == 0) {
            d.dirty.left = -1;
            memset(&src, 255 - f, sizeof(src));
        }
        RECT change = desktop_damage(&d, full);
        for (int k = 0; k < 3; k++) {
            gpu[k] = damage_union(gpu[k], change);
            cpu[k] = damage_union(cpu[k], change);
        }
        copy_region(NULL, &stage[i], &src, gpu[i], full);
        gpu[i] = (RECT){0};
        assert(!memcmp(&stage[i], &src, sizeof(src)));
        RECT r = cpu[j];
        convert((unsigned char *)&stage[i].pixels[r.top][r.left], 4 * W, r.right - r.left,
                r.bottom - r.top, nv[j] + r.top * W + r.left,
                nv[j] + W * H + r.top / 2 * W + r.left, W);
        cpu[j] = (RECT){0};
        convert((unsigned char *)&src, 4 * W, W, H, expected, expected + W * H, W);
        assert(!memcmp(nv[j], expected, sizeof(expected)));
    }
    puts("1200 incremental frames passed");
}
