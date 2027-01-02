#pragma once

// DuplicateOutput can wake for the cursor before it supplies the first
// desktop. Keep the newest cursor state for that first complete texture.
typedef struct {
    LARGE_INTEGER time;
    DXGI_OUTDUPL_POINTER_POSITION position;
} InitialPointer;

static int first_desktop(InitialPointer *saved, DXGI_OUTDUPL_FRAME_INFO *info) {
    if (!info->LastPresentTime.QuadPart && !info->AccumulatedFrames) {
        if (info->LastMouseUpdateTime.QuadPart) {
            saved->time = info->LastMouseUpdateTime;
            saved->position = info->PointerPosition;
        }
        return 0;
    }
    if (!info->LastMouseUpdateTime.QuadPart && saved->time.QuadPart) {
        info->LastMouseUpdateTime = saved->time;
        info->PointerPosition = saved->position;
    }
    return 1;
}

// 桌面纹理包含移动后的最终像素，直接复制移动目标，避免重叠移动依赖上一帧。
static RECT damage_union(RECT a, RECT b) {
    if (a.right <= a.left || a.bottom <= a.top)
        return b;
    if (b.right <= b.left || b.bottom <= b.top)
        return a;
    return (RECT){min(a.left, b.left), min(a.top, b.top), max(a.right, b.right),
                  max(a.bottom, b.bottom)};
}

static RECT desktop_damage(IDXGIOutputDuplication *dup, RECT full) {
    RECT dirty[128], result = {0};
    DXGI_OUTDUPL_MOVE_RECT moves[64];
    UINT nd = 0, nm = 0;
    // 元数据缺失、过多或无效时，使用完整桌面恢复缓存。
    if (IDXGIOutputDuplication_GetFrameDirtyRects(dup, sizeof(dirty), dirty, &nd) != S_OK ||
        IDXGIOutputDuplication_GetFrameMoveRects(dup, sizeof(moves), moves, &nm) != S_OK ||
        nd > sizeof(dirty) || nm > sizeof(moves) || nd % sizeof(*dirty) || nm % sizeof(*moves))
        return full;
    nd /= sizeof(*dirty);
    nm /= sizeof(*moves);
    if (!nd && !nm)
        return full;
    for (UINT i = 0; i < nd + nm; i++) {
        RECT r = i < nd ? dirty[i] : moves[i - nd].DestinationRect;
        if (r.left < 0 || r.top < 0 || r.right > full.right || r.bottom > full.bottom ||
            r.left >= r.right || r.top >= r.bottom)
            return full;
        result = damage_union(result, r);
    }
    // 色度以 2x2 为单位，水平扩展至向量边界。
    result.left &= ~15;
    result.right = min(full.right, (result.right + 15) & ~15);
    result.top &= ~1;
    result.bottom = (result.bottom + 1) & ~1;
    return result;
}

static void copy_region(ID3D11DeviceContext *dc, ID3D11Texture2D *dst, ID3D11Texture2D *src,
                        RECT r, RECT full) {
    if (r.right <= r.left || r.bottom <= r.top)
        return;
    if (r.right - r.left == full.right && r.bottom - r.top == full.bottom) {
        ID3D11DeviceContext_CopyResource(dc, (ID3D11Resource *)dst, (ID3D11Resource *)src);
        return;
    }
    D3D11_BOX box = {r.left, r.top, 0, r.right, r.bottom, 1};
    ID3D11DeviceContext_CopySubresourceRegion(dc, (ID3D11Resource *)dst, 0, r.left, r.top, 0,
                                             (ID3D11Resource *)src, 0, &box);
}
