// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once
#include "dxgi_damage.h"
#include "wgc.h"

typedef struct {
    ID3D11Device *dev;
    IDXGIOutput1 *out;
    HMONITOR monitor;
    UINT w, h;
    int prefer_wgc;
    IDXGIOutputDuplication *dup;
    Wgc wgc;
    ULONGLONG started;
    int have_frame;
    InitialPointer initial;
} DesktopSource;

static HRESULT source_duplicate(DesktopSource *s) {
    HRESULT hr = IDXGIOutput1_DuplicateOutput(s->out, (IUnknown *)s->dev, &s->dup);
    if (FAILED(hr))
        return hr;
    DXGI_OUTDUPL_DESC desc;
    IDXGIOutputDuplication_GetDesc(s->dup, &desc);
    if (desc.ModeDesc.Width != s->w || desc.ModeDesc.Height != s->h ||
        desc.ModeDesc.Format != DXGI_FORMAT_B8G8R8A8_UNORM)
        return DXGI_ERROR_UNSUPPORTED;
    diagnostic("amf source=dxgi\n");
    return S_OK;
}

// Open on the capture thread. WGC owns cursor composition, and the frame
// pool is driven by the primary monitor's clock, not an extra 60 Hz timer.
static HRESULT source_open(DesktopSource *s) {
    if (s->prefer_wgc) {
        HRESULT hr = RoInitialize(RO_INIT_MULTITHREADED);
        if (SUCCEEDED(hr)) {
            hr = wgc_start(&s->wgc, s->dev, s->monitor, s->w, s->h);
            if (SUCCEEDED(hr)) {
                s->started = GetTickCount64();
                diagnostic("amf source=wgc interval_us=1000\n");
                return S_OK;
            }
            RoUninitialize();
        }
        diagnostic("amf wgc fallback start=%lx\n", hr);
    }
    return source_duplicate(s);
}

static HRESULT source_acquire(DesktopSource *s, DWORD timeout, DXGI_OUTDUPL_FRAME_INFO *info,
                              ID3D11Texture2D **image) {
    if (s->wgc.pool) {
        HRESULT hr = wgc_acquire(&s->wgc, timeout, info, image);
        if (hr == S_OK)
            s->have_frame = 1;
        if (s->have_frame || (hr == DXGI_ERROR_WAIT_TIMEOUT && GetTickCount64() - s->started < 800))
            return hr;
        // Starting a session can succeed without yielding a usable texture.
        // A switch is safe here because no slot was published yet.
        diagnostic("amf wgc fallback first_frame=%lx\n", hr);
        wgc_end(&s->wgc);
        RoUninitialize();
        hr = source_duplicate(s);
        if (FAILED(hr))
            return hr;
    }
    IDXGIResource *desktop = NULL;
    HRESULT hr = IDXGIOutputDuplication_AcquireNextFrame(s->dup, timeout, info, &desktop);
    if (FAILED(hr))
        return hr;
    // An empty first image must never become the IDR that commits a handoff.
    // Later pointer-only events continue to use the populated desktop cache.
    if (!s->have_frame && !first_desktop(&s->initial, info)) {
        IDXGIResource_Release(desktop);
        hr = IDXGIOutputDuplication_ReleaseFrame(s->dup);
        return FAILED(hr) ? hr : DXGI_ERROR_WAIT_TIMEOUT;
    }
    hr = IDXGIResource_QueryInterface(desktop, &IID_ID3D11Texture2D, (void **)image);
    IDXGIResource_Release(desktop);
    if (FAILED(hr))
        IDXGIOutputDuplication_ReleaseFrame(s->dup);
    else
        s->have_frame = 1;
    return hr;
}

static HRESULT source_release(DesktopSource *s, ID3D11Texture2D *image) {
    ID3D11Texture2D_Release(image);
    if (!s->wgc.pool)
        return IDXGIOutputDuplication_ReleaseFrame(s->dup);
    wgc_close(s->wgc.frame);
    s->wgc.frame = NULL;
    return S_OK;
}
