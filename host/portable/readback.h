// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once

// The WGC producer can wait for either a new desktop frame or completion of
// its oldest copy. The event is only a wakeup. Map is always authoritative.
typedef struct {
    ID3D11DeviceContext4 *dc;
    ID3D11Fence *fence;
    UINT64 next;
    HANDLE ready[3];
    int enabled;
} Readback;

static void readback_init(Readback *r, ID3D11Device *dev, ID3D11DeviceContext *dc) {
    ID3D11Device5 *d5 = NULL;
    if (FAILED(ID3D11Device_QueryInterface(dev, &IID_ID3D11Device5, (void **)&d5)))
        return;
    HRESULT hr = ID3D11Device5_CreateFence(d5, 0, D3D11_FENCE_FLAG_NONE, &IID_ID3D11Fence,
                                           (void **)&r->fence);
    ID3D11Device5_Release(d5);
    if (FAILED(hr) || FAILED(ID3D11DeviceContext_QueryInterface(dc, &IID_ID3D11DeviceContext4,
                                                               (void **)&r->dc)))
        return;
    for (int i = 0; i < 3; i++) {
        r->ready[i] = CreateEventW(NULL, FALSE, FALSE, NULL);
        if (!r->ready[i])
            return;
    }
    r->enabled = 1;
}

static void readback_signal(Readback *r, int slot) {
    if (!r->enabled)
        return;
    ++r->next;
    if (FAILED(ID3D11DeviceContext4_Signal(r->dc, r->fence, r->next)) ||
        FAILED(ID3D11Fence_SetEventOnCompletion(r->fence, r->next, r->ready[slot]))) {
        // Continue with nonblocking Map and a short frame-arrival timeout.
        r->enabled = 0;
        diagnostic("amf fence disabled\n");
    }
}

static void readback_wait(Readback *r, int slot, HANDLE arrived) {
    if (r->enabled) {
        HANDLE events[] = {r->ready[slot], arrived};
        if (WaitForMultipleObjects(2, events, FALSE, 4) == WAIT_FAILED)
            r->enabled = 0;
    }
}
