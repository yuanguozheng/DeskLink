// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once
#define WIDL_using_Windows_Graphics_Capture
#define WIDL_using_Windows_Graphics_DirectX_Direct3D11
#include <roapi.h>
#include <winstring.h>
#include <initguid.h>
#include <windows.graphics.capture.h>
#include <windows.graphics.capture.interop.h>
typedef __x_ABI_CWindows_CGraphics_CSizeInt32 WgcSize;
typedef __x_ABI_CWindows_CFoundation_CTimeSpan WgcTime;
typedef __x_ABI_CWindows_CFoundation_CIClosable WgcClose;
typedef __FITypedEventHandler_2_Windows__CGraphics__CCapture__CDirect3D11CaptureFramePool_IInspectable
    WgcCallback;
typedef __FITypedEventHandler_2_Windows__CGraphics__CCapture__CDirect3D11CaptureFramePool_IInspectableVtbl
    WgcCallbackVtbl;

// SDK interop and Windows 11 24H2 interfaces absent in older MinGW headers.
static const GUID wgc_access = {
    0xa9b3d012, 0x3df2, 0x4ee3, {0xb8, 0xd1, 0x86, 0x95, 0xf4, 0x57, 0xd3, 0xc1}};
static const GUID wgc_session5 = {
    0x67c0ea62, 0x1f85, 0x5061, {0x92, 0x5a, 0x23, 0x9b, 0xe0, 0xac, 0x09, 0xcb}};
typedef struct {
    IUnknownVtbl base;
    HRESULT(STDMETHODCALLTYPE *GetInterface)(void *, REFIID, void **);
} WgcAccessVtbl;
typedef struct {
    WgcAccessVtbl *lpVtbl;
} WgcAccess;
typedef struct {
    IInspectableVtbl base;
    HRESULT(STDMETHODCALLTYPE *get_MinUpdateInterval)(void *, WgcTime *);
    HRESULT(STDMETHODCALLTYPE *put_MinUpdateInterval)(void *, WgcTime);
} WgcSession5Vtbl;
typedef struct {
    WgcSession5Vtbl *lpVtbl;
} WgcSession5;

typedef struct {
    WgcCallback callback;
    LONG refs;
    HANDLE arrived;
    int trace;
    volatile LONG64 notified;
} WgcSignal;
typedef struct {
    IDirect3D11CaptureFramePool *pool;
    IGraphicsCaptureSession *session;
    IDirect3D11CaptureFrame *frame;
    WgcSignal *signal;
    EventRegistrationToken token;
    WgcSize size;
    int registered;
    int64_t acquired_at, notified_at, system_time;
    unsigned frame_number;
} Wgc;

static ULONG STDMETHODCALLTYPE wgc_retain(WgcCallback *self) {
    return InterlockedIncrement(&((WgcSignal *)self)->refs);
}
static ULONG STDMETHODCALLTYPE wgc_release(WgcCallback *self) {
    WgcSignal *s = (WgcSignal *)self;
    LONG left = InterlockedDecrement(&s->refs);
    if (!left) {
        if (s->arrived)
            CloseHandle(s->arrived);
        free(s);
    }
    return left;
}
static HRESULT STDMETHODCALLTYPE wgc_query(WgcCallback *self, REFIID iid, void **out) {
    if (!out)
        return E_POINTER;
    *out = NULL;
    if (!IsEqualIID(iid, &IID_IUnknown) && !IsEqualIID(iid, &IID_IAgileObject) &&
        !IsEqualIID(
            iid,
            &IID___FITypedEventHandler_2_Windows__CGraphics__CCapture__CDirect3D11CaptureFramePool_IInspectable))
        return E_NOINTERFACE;
    *out = self;
    wgc_retain(self);
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE wgc_arrived(WgcCallback *self, IDirect3D11CaptureFramePool *pool,
                                             IInspectable *args) {
    WgcSignal *signal = (WgcSignal *)self;
    if (signal->trace)
        InterlockedExchange64(&signal->notified, ticks());
    SetEvent(signal->arrived);
    return S_OK;
}
static WgcCallbackVtbl wgc_vtable = {wgc_query, wgc_retain, wgc_release, wgc_arrived};
static HRESULT wgc_factory(const wchar_t *name, REFIID iid, void **out) {
    HSTRING key = NULL;
    HRESULT hr = WindowsCreateString(name, wcslen(name), &key);
    if (SUCCEEDED(hr)) {
        hr = RoGetActivationFactory(key, iid, out);
        WindowsDeleteString(key);
    }
    return hr;
}
static void wgc_close(void *item) {
    IUnknown *p = item;
    WgcClose *c = NULL;
    if (p && SUCCEEDED(IUnknown_QueryInterface(p, &IID___x_ABI_CWindows_CFoundation_CIClosable,
                                               (void **)&c))) {
        c->lpVtbl->Close(c);
        c->lpVtbl->Release(c);
    }
    if (p)
        IUnknown_Release(p);
}
static void wgc_end(Wgc *g) {
    if (g->registered)
        IDirect3D11CaptureFramePool_remove_FrameArrived(g->pool, g->token);
    wgc_close(g->frame);
    wgc_close(g->session);
    wgc_close(g->pool);
    if (g->signal)
        wgc_release(&g->signal->callback);
    *g = (Wgc){0};
}
#define WGC_TRY(call)                                                                              \
    do {                                                                                           \
        hr = (call);                                                                               \
        if (FAILED(hr))                                                                            \
            goto finish;                                                                           \
    } while (0)
#ifdef DL_VIEW_BENCH
static HRESULT wgc_start(Wgc *g, ID3D11Device *dev, HWND window, unsigned w, unsigned h) {
    DWORD owner = 0;
    if (!GetWindowThreadProcessId(window, &owner) || owner != GetCurrentProcessId())
        return E_INVALIDARG;
#else
static HRESULT wgc_start(Wgc *g, ID3D11Device *dev, HMONITOR monitor, unsigned w, unsigned h) {
#endif
    IGraphicsCaptureItemInterop *interop = NULL;
    IGraphicsCaptureItem *item = NULL;
    IDXGIDevice *dx = NULL;
    IInspectable *obj = NULL;
    IDirect3DDevice *d = NULL;
    IDirect3D11CaptureFramePoolStatics2 *p = NULL;
    WgcSession5 *s5 = NULL;
    typedef HRESULT(WINAPI * Make)(IDXGIDevice *, IInspectable **);
    Make make = (Make)GetProcAddress(GetModuleHandleW(L"d3d11.dll"),
                                     "CreateDirect3D11DeviceFromDXGIDevice");
    if (!make)
        return E_NOINTERFACE;
    HRESULT hr;
    WGC_TRY(wgc_factory(L"Windows.Graphics.Capture.GraphicsCaptureItem",
                        &IID_IGraphicsCaptureItemInterop, (void **)&interop));
#ifdef DL_VIEW_BENCH
    WGC_TRY(IGraphicsCaptureItemInterop_CreateForWindow(
        interop, window, &IID_IGraphicsCaptureItem, (void **)&item));
#else
    WGC_TRY(IGraphicsCaptureItemInterop_CreateForMonitor(
        interop, monitor, &IID_IGraphicsCaptureItem, (void **)&item));
#endif
    WGC_TRY(IGraphicsCaptureItem_get_Size(item, &g->size));
    if (g->size.Width != w || g->size.Height != h) {
        hr = E_INVALIDARG;
        goto finish;
    }
    WGC_TRY(ID3D11Device_QueryInterface(dev, &IID_IDXGIDevice, (void **)&dx));
    WGC_TRY(make(dx, &obj));
    WGC_TRY(IInspectable_QueryInterface(obj, &IID_IDirect3DDevice, (void **)&d));
    WGC_TRY(wgc_factory(L"Windows.Graphics.Capture.Direct3D11CaptureFramePool",
                        &IID_IDirect3D11CaptureFramePoolStatics2, (void **)&p));
    WGC_TRY(IDirect3D11CaptureFramePoolStatics2_CreateFreeThreaded(p, d, DXGI_FORMAT_B8G8R8A8_UNORM,
                                                                   3, g->size, &g->pool));
    WGC_TRY(IDirect3D11CaptureFramePool_CreateCaptureSession(g->pool, item, &g->session));
    WGC_TRY(IGraphicsCaptureSession_QueryInterface(g->session, &wgc_session5, (void **)&s5));
    WgcTime min_interval = {.Duration = 10000};
    WGC_TRY(s5->lpVtbl->put_MinUpdateInterval(s5, min_interval));
    g->signal = calloc(1, sizeof(*g->signal));
    if (!g->signal) {
        hr = E_OUTOFMEMORY;
        goto finish;
    }
    g->signal->refs = 1;
    g->signal->trace = GetEnvironmentVariableW(L"DESKLINK_TRACE_PRESENT", NULL, 0) > 0;
    g->signal->callback.lpVtbl = &wgc_vtable;
    g->signal->arrived = CreateEventW(NULL, FALSE, FALSE, NULL);
    if (!g->signal->arrived) {
        hr = HRESULT_FROM_WIN32(GetLastError());
        goto finish;
    }
    WGC_TRY(IDirect3D11CaptureFramePool_add_FrameArrived(g->pool, &g->signal->callback, &g->token));
    g->registered = 1;
    WGC_TRY(IGraphicsCaptureSession_StartCapture(g->session));
finish:
    if (s5)
        IUnknown_Release((IUnknown *)s5);
    if (p)
        IDirect3D11CaptureFramePoolStatics2_Release(p);
    if (d)
        IDirect3DDevice_Release(d);
    if (obj)
        IInspectable_Release(obj);
    if (dx)
        IDXGIDevice_Release(dx);
    if (item)
        IGraphicsCaptureItem_Release(item);
    if (interop)
        IGraphicsCaptureItemInterop_Release(interop);
    if (FAILED(hr))
        wgc_end(g);
    return hr;
}

// Compare delivery with the source timestamp. An event can be coalesced or
// arrive after TryGetNextFrame succeeds, so never use it to pace capture.
static void wgc_trace(Wgc *g, int64_t at, unsigned acquired) {
    int64_t notice = InterlockedCompareExchange64(&g->signal->notified, 0, 0);
    WgcTime source = {0};
    if (FAILED(IDirect3D11CaptureFrame_get_SystemRelativeTime(g->frame, &source)))
        source.Duration = 0;
    LARGE_INTEGER frequency;
    QueryPerformanceFrequency(&frequency);
    int64_t freq = frequency.QuadPart;
    ++g->frame_number;
    if (g->acquired_at && at - g->acquired_at > freq / 40) {
        int64_t updated = g->system_time && source.Duration > g->system_time
                              ? (source.Duration - g->system_time) / 10 : -1;
        int64_t notified = g->notified_at && notice > g->notified_at && notice <= at
                               ? (notice - g->notified_at) * 1000000 / freq : -1;
        diagnostic("amf wgc_gap=%u qpc=%lld gap_us=%lld source_us=%lld notice_us=%lld "
                   "wake_us=%lld textures=%u\n", g->frame_number, at,
                   (at - g->acquired_at) * 1000000 / freq, updated, notified,
                   notified < 0 ? -1LL : (at - notice) * 1000000 / freq, acquired);
    }
    g->acquired_at = at;
    g->notified_at = notice;
    g->system_time = source.Duration;
}

static HRESULT wgc_acquire(Wgc *g, DWORD timeout, DXGI_OUTDUPL_FRAME_INFO *info,
                           ID3D11Texture2D **image) {
    HRESULT hr;
    WgcSize size;
    IDirect3DSurface *surface = NULL;
    WgcAccess *access = NULL;
    WGC_TRY(IDirect3D11CaptureFramePool_TryGetNextFrame(g->pool, &g->frame));
    if (!g->frame && timeout && WaitForSingleObject(g->signal->arrived, timeout) == WAIT_OBJECT_0)
        WGC_TRY(IDirect3D11CaptureFramePool_TryGetNextFrame(g->pool, &g->frame));
    if (!g->frame)
        return DXGI_ERROR_WAIT_TIMEOUT;
    // If the encoder fell behind, never drain a stale backlog to the viewer.
    // Report actual skipped textures only, not elapsed idle refresh periods.
    unsigned acquired = 1;
    while (acquired < 3) {
        IDirect3D11CaptureFrame *newer = NULL;
        WGC_TRY(IDirect3D11CaptureFramePool_TryGetNextFrame(g->pool, &newer));
        if (!newer)
            break;
        wgc_close(g->frame);
        g->frame = newer;
        acquired++;
    }
    WGC_TRY(IDirect3D11CaptureFrame_get_ContentSize(g->frame, &size));
    if (size.Width != g->size.Width || size.Height != g->size.Height) {
        hr = DXGI_ERROR_ACCESS_LOST;
        goto finish;
    }
    // SystemRelativeTime is a 100 ns timestamp. On a virtual display it can
    // point at the upcoming refresh, so measure latency at actual acquisition.
    *info = (DXGI_OUTDUPL_FRAME_INFO){.AccumulatedFrames = acquired,
                                      .LastPresentTime = {.QuadPart = ticks()}};
    if (g->signal->trace)
        wgc_trace(g, info->LastPresentTime.QuadPart, acquired);
    WGC_TRY(IDirect3D11CaptureFrame_get_Surface(g->frame, &surface));
    WGC_TRY(IDirect3DSurface_QueryInterface(surface, &wgc_access, (void **)&access));
    WGC_TRY(access->lpVtbl->GetInterface(access, &IID_ID3D11Texture2D, (void **)image));
finish:
    if (access)
        IUnknown_Release((IUnknown *)access);
    if (surface)
        IDirect3DSurface_Release(surface);
    if (FAILED(hr)) {
        wgc_close(g->frame);
        g->frame = NULL;
    }
    return hr;
}
#undef WGC_TRY
