#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d11_4.h>
#include <d3dcompiler.h>
#include <dxgi1_2.h>
#include <stdio.h>
#include "core/Factory.h"
#include "components/VideoEncoderHEVC.h"
#include <stdint.h>
#include <d3d10.h>
#include <mmsystem.h>
#include <stdarg.h>

// GUI-subsystem children do not always inherit the CRT's stderr stream.
static void diagnostic(const char *format, ...) {
    char line[256];
    va_list args;
    va_start(args, format);
    int n = vsnprintf(line, sizeof(line), format, args);
    va_end(args);
    DWORD written;
    if (n > 0 && (size_t)n < sizeof(line))
        WriteFile(GetStdHandle(STD_ERROR_HANDLE), line, (DWORD)n, &written, NULL);
}

static int compare_us(const void *a, const void *b) {
    int x = *(const int *)a, y = *(const int *)b;
    return (x > y) - (x < y);
}

// Run for exactly one generation in a capture child. Exiting tears down the
// device even after access loss or a blocked driver call.
#define CHECK(x)                                                                                   \
    do {                                                                                           \
        long result = (long)(x);                                                                   \
        if (result != 0) {                                                                         \
            diagnostic("amf line=%d status=%lx\n", __LINE__, result);                              \
            return 1;                                                                              \
        }                                                                                          \
    } while (0)
#define SET(prop, value)                                                                           \
    do {                                                                                           \
        AMF_RESULT r;                                                                              \
        AMF_ASSIGN_PROPERTY_INT64(r, encoder, AMF_VIDEO_ENCODER_HEVC_##prop, value);               \
        CHECK(r);                                                                                  \
    } while (0)
#define FLAG(prop, value)                                                                          \
    do {                                                                                           \
        AMF_RESULT r;                                                                              \
        AMF_ASSIGN_PROPERTY_BOOL(r, encoder, AMF_VIDEO_ENCODER_HEVC_##prop, value);                \
        CHECK(r);                                                                                  \
    } while (0)
static AMFComponent *encoder;
static int change_rate(unsigned rate, unsigned prev) {
    if (rate > prev)
        SET(PEAK_BITRATE, rate * 1000000);
    SET(TARGET_BITRATE, rate * 1000000);
    if (rate < prev)
        SET(PEAK_BITRATE, rate * 1000000);
    return 0;
}
static int write_all(HANDLE out, const void *src, DWORD n) {
    const BYTE *p = src;
    while (n) {
        DWORD sent = 0;
        if (!WriteFile(out, p, n, &sent, NULL) || !sent)
            return 1;
        p += sent;
        n -= sent;
    }
    return 0;
}
static int64_t ticks(void) {
    LARGE_INTEGER t;
    QueryPerformanceCounter(&t);
    return t.QuadPart;
}
static int send_packet(AMFData *data) {
    AMFBuffer *b = NULL;
    AMF_RESULT r;
    AMF_QUERY_INTERFACE(r, data, AMFBuffer, b);
    CHECK(r);
    const uint8_t *p = b->pVtbl->GetNative(b);
    size_t n = b->pVtbl->GetSize(b);
    if (n < 6 || n > 32 * 1024 * 1024)
        return 1;
    int key = -1;
    for (size_t i = 0; i + 4 < n; i++) {
        if (!p[i] && !p[i + 1] && p[i + 2] == 1) {
            unsigned type = (p[i + 3] >> 1) & 63;
            if (type <= 31) {
                key = (type >= 16 && type <= 21);
                break;
            }
        }
    }
    if (key < 0)
        return 1;
    DWORD hdr = __builtin_bswap32((uint32_t)n | ((uint32_t)key << 31));
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    int rc = write_all(out, &hdr, 4) || write_all(out, p, (DWORD)n);
    b->pVtbl->Release(b);
    return rc;
}
#define SLOTS 4
#define ICON 128
#include "frame_clock.h"
static int64_t pace_packet(FrameClock *clock, HANDLE timer, int64_t now, int64_t freq) {
    int64_t target = packet_deadline(clock, now, freq);
    int64_t sleep = target - now - freq * 4 / 10000;
    if (sleep > 0) {
        LARGE_INTEGER due = {.QuadPart = -sleep * 10000000 / freq};
        if (!SetWaitableTimer(timer, &due, 0, NULL, NULL, 0) ||
            WaitForSingleObject(timer, 5) != WAIT_OBJECT_0)
            return ticks();
        now = ticks();
    }
    // The final fraction of a millisecond is shorter than the wakeup jitter
    // of a second timer. Never busy-wait for the full frame period.
    while (now < target) {
        YieldProcessor();
        now = ticks();
    }
    return now;
}

// 4K x264 管道读取线程复用同一套节拍算法。计时器和时钟均由当前采集代持有，
// 不占用编码线程、输入线程或网络线程，也不引入第二层画面队列。
void dl_pace_read(HANDLE timer, int64_t state[2]) {
    LARGE_INTEGER freq;
    QueryPerformanceFrequency(&freq);
    FrameClock clock = {.previous = state[0], .next = state[1]};
    pace_packet(&clock, timer, ticks(), freq.QuadPart);
    state[0] = clock.previous;
    state[1] = clock.next;
}

#include "amf_output.h"
// Only the small cursor bitmap crosses the CPU/GPU boundary.
static int cursor(ID3D11DeviceContext *dc, ID3D11Texture2D *tex, RECT *dst) {
    static HCURSOR last;
    static POINT hot;
    CURSORINFO ci = {.cbSize = sizeof(ci)};
    if (!GetCursorInfo(&ci) || !(ci.flags & CURSOR_SHOWING))
        return 0;
    if (ci.hCursor != last) {
        ICONINFO icon;
        if (!GetIconInfo(ci.hCursor, &icon))
            return 0;
        hot = (POINT){icon.xHotspot, icon.yHotspot};
        BITMAP bm = {0};
        GetObjectW(icon.hbmColor ? icon.hbmColor : icon.hbmMask, sizeof(bm), &bm);
        int w = bm.bmWidth, h = bm.bmHeight / (icon.hbmColor ? 1 : 2);
        if (icon.hbmColor)
            DeleteObject(icon.hbmColor);
        DeleteObject(icon.hbmMask);
        if (w < 1 || h < 1 || w > ICON || h > ICON)
            return 0;
        BITMAPINFO bi = {.bmiHeader = {sizeof(BITMAPINFOHEADER), ICON, -ICON, 1, 32, BI_RGB}};
        void *bits = NULL;
        HDC mem = CreateCompatibleDC(NULL);
        HBITMAP dib = CreateDIBSection(mem, &bi, DIB_RGB_COLORS, &bits, NULL, 0);
        if (!mem || !dib) {
            if (dib)
                DeleteObject(dib);
            if (mem)
                DeleteDC(mem);
            return 0;
        }
        HGDIOBJ old = SelectObject(mem, dib);
        memset(bits, 0, ICON * ICON * 4);
        DrawIconEx(mem, 0, 0, ci.hCursor, w, h, 0, NULL, DI_NORMAL);
        GdiFlush();
        ID3D11DeviceContext_UpdateSubresource(dc, (ID3D11Resource *)tex, 0, NULL, bits, ICON * 4,
                                              0);
        SelectObject(mem, old);
        DeleteObject(dib);
        DeleteDC(mem);
        last = ci.hCursor;
    }
    int x = ci.ptScreenPos.x - hot.x, y = ci.ptScreenPos.y - hot.y;
    *dst = (RECT){x, y, x + ICON, y + ICON};
    return 1;
}
// Some video processors treat the second BGRA stream as opaque. Composite
// premultiplied cursor pixels on the GPU before the single-stream NV12 blit.
typedef struct {
    ID3D11RenderTargetView *target;
    ID3D11ShaderResourceView *icon;
    ID3D11VertexShader *vertex;
    ID3D11PixelShader *pixel;
    ID3D11BlendState *blend;
    ID3D11Texture2D *under;
} CursorDraw;

static int init_cursor(CursorDraw *draw, ID3D11Device *dev, ID3D11Texture2D **source) {
    HMODULE dll = LoadLibraryExW(L"d3dcompiler_47.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!dll)
        return 1;
    pD3DCompile compile = (pD3DCompile)GetProcAddress(dll, "D3DCompile");
    if (!compile)
        return 1;
    const char code[] = "struct V {float4 pos:SV_Position;float2 uv:TEXCOORD0;};"
                        "V vs(uint id:SV_VertexID){V v;v.uv=float2((id<<1)&2,id&2);"
                        "v.pos=float4(v.uv*float2(2,-2)+float2(-1,1),0,1);return v;}"
                        "Texture2D sprite:register(t0);"
                        "float4 ps(V v):SV_Target{return sprite.Load(int3(v.uv*128,0));}";
    ID3DBlob *bytes = NULL;
    CHECK(compile(code, sizeof(code) - 1, NULL, NULL, NULL, "vs", "vs_4_0", 0, 0, &bytes, NULL));
    CHECK(ID3D11Device_CreateVertexShader(dev, ID3D10Blob_GetBufferPointer(bytes),
                                          ID3D10Blob_GetBufferSize(bytes), NULL, &draw->vertex));
    ID3D10Blob_Release(bytes);
    CHECK(compile(code, sizeof(code) - 1, NULL, NULL, NULL, "ps", "ps_4_0", 0, 0, &bytes, NULL));
    CHECK(ID3D11Device_CreatePixelShader(dev, ID3D10Blob_GetBufferPointer(bytes),
                                         ID3D10Blob_GetBufferSize(bytes), NULL, &draw->pixel));
    ID3D10Blob_Release(bytes);
    CHECK(
        ID3D11Device_CreateRenderTargetView(dev, (ID3D11Resource *)source[0], NULL, &draw->target));
    CHECK(
        ID3D11Device_CreateShaderResourceView(dev, (ID3D11Resource *)source[1], NULL, &draw->icon));
    D3D11_TEXTURE2D_DESC desc;
    ID3D11Texture2D_GetDesc(source[1], &desc);
    desc.BindFlags = 0;
    CHECK(ID3D11Device_CreateTexture2D(dev, &desc, NULL, &draw->under));
    D3D11_BLEND_DESC blend = {0};
    blend.RenderTarget[0] = (D3D11_RENDER_TARGET_BLEND_DESC){TRUE,
                                                             D3D11_BLEND_ONE,
                                                             D3D11_BLEND_INV_SRC_ALPHA,
                                                             D3D11_BLEND_OP_ADD,
                                                             D3D11_BLEND_ONE,
                                                             D3D11_BLEND_INV_SRC_ALPHA,
                                                             D3D11_BLEND_OP_ADD,
                                                             D3D11_COLOR_WRITE_ENABLE_ALL};
    CHECK(ID3D11Device_CreateBlendState(dev, &blend, &draw->blend));
    return 0;
}
static void draw_cursor(CursorDraw *draw, ID3D11DeviceContext *dc, ID3D11Texture2D *desktop,
                        RECT rect, D3D11_BOX *box) {
    ID3D11DeviceContext_CopySubresourceRegion(dc, (ID3D11Resource *)draw->under, 0, 0, 0, 0,
                                              (ID3D11Resource *)desktop, 0, box);
    D3D11_VIEWPORT viewport = {rect.left, rect.top, ICON, ICON, 0, 1};
    ID3D11DeviceContext_RSSetViewports(dc, 1, &viewport);
    ID3D11DeviceContext_IASetPrimitiveTopology(dc, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ID3D11DeviceContext_VSSetShader(dc, draw->vertex, NULL, 0);
    ID3D11DeviceContext_PSSetShader(dc, draw->pixel, NULL, 0);
    ID3D11DeviceContext_PSSetShaderResources(dc, 0, 1, &draw->icon);
    ID3D11DeviceContext_OMSetRenderTargets(dc, 1, &draw->target, NULL);
    ID3D11DeviceContext_OMSetBlendState(dc, draw->blend, NULL, ~0u);
    ID3D11DeviceContext_Draw(dc, 3, 0);
    ID3D11DeviceContext_OMSetRenderTargets(dc, 0, NULL, NULL);
}

#include "dxgi_cpu.h"

static int fast_desktop(UINT vendor, UINT device, unsigned w, unsigned h) {
    DEVMODEW mode = {.dmSize = sizeof(mode)};
    return vendor == 0x1002 && device == 0x13c0 && w == 3840 && h == 2160 &&
           GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) >= 24 && use_vnni(w) &&
           EnumDisplaySettingsW(NULL, ENUM_CURRENT_SETTINGS, &mode) &&
           mode.dmPelsWidth == w && mode.dmPelsHeight == h &&
           mode.dmDisplayFrequency >= 59 && mode.dmDisplayFrequency <= 60;
}

// Select the multi-slice path before launching FFmpeg. Query the default
// DXGI adapter, since a virtual primary output may have a different name.
int dl_prefer_slices(void) {
    IDXGIFactory1 *factory = NULL;
    if (FAILED(CreateDXGIFactory1(&IID_IDXGIFactory1, (void **)&factory)))
        return 0;
    IDXGIAdapter1 *adapter = NULL;
    HRESULT hr = IDXGIFactory1_EnumAdapters1(factory, 0, &adapter);
    IDXGIFactory1_Release(factory);
    if (FAILED(hr))
        return 0;
    DXGI_ADAPTER_DESC1 desc;
    hr = IDXGIAdapter1_GetDesc1(adapter, &desc);
    IDXGIAdapter1_Release(adapter);
    return SUCCEEDED(hr) && fast_desktop(desc.VendorId, desc.DeviceId, 3840, 2160);
}

// WGC supplies a complete texture including the pointer. Feed the processor
// before releasing the frame, without staging a second full BGRA desktop.
static HRESULT process_texture(ID3D11VideoDevice *vd, ID3D11VideoProcessorEnumerator *enumerator,
                               ID3D11VideoContext *vc, ID3D11VideoProcessor *vp,
                               ID3D11VideoProcessorOutputView *out, ID3D11Texture2D *image,
                               UINT index) {
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC view = {.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D};
    ID3D11VideoProcessorInputView *input = NULL;
    HRESULT hr = ID3D11VideoDevice_CreateVideoProcessorInputView(
        vd, (ID3D11Resource *)image, enumerator, &view, &input);
    if (FAILED(hr))
        return hr;
    D3D11_VIDEO_PROCESSOR_STREAM stream = {.Enable = TRUE, .pInputSurface = input};
    hr = ID3D11VideoContext_VideoProcessorBlt(vc, vp, out, index, 1, &stream);
    ID3D11VideoProcessorInputView_Release(input);
    return hr;
}

int dl_amf_capture(unsigned w, unsigned h, unsigned rate, int cpu, int reader_paces) {
    SetProcessDPIAware();
    // 请求仅持续到采集子进程退出，不改全局电源方案，也不阻止正常锁屏。
    SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
    AMFFactory *factory = NULL;
    if (!cpu) {
        HMODULE dll = LoadLibraryExW(L"amfrt64.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
        if (!dll) {
            diagnostic("amf load=%lu\n", GetLastError());
            return 1;
        }
        AMFInit_Fn init = (AMFInit_Fn)GetProcAddress(dll, "AMFInit");
        if (!init)
            return 1;
        CHECK(init(AMF_FULL_VERSION, &factory));
    }
    ID3D11Device *dev = NULL;
    ID3D11DeviceContext *dc = NULL;
    CHECK(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL,
                            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                            NULL, 0, D3D11_SDK_VERSION, &dev, NULL, &dc));
    ID3D10Multithread *mt;
    CHECK(ID3D11DeviceContext_QueryInterface(dc, &IID_ID3D10Multithread, (void **)&mt));
    ID3D10Multithread_SetMultithreadProtected(mt, TRUE);
    IDXGIDevice *dx;
    IDXGIAdapter *adapter;
    DXGI_ADAPTER_DESC ad;
    CHECK(ID3D11Device_QueryInterface(dev, &IID_IDXGIDevice, (void **)&dx));
    CHECK(IDXGIDevice_GetAdapter(dx, &adapter));
    CHECK(IDXGIAdapter_GetDesc(adapter, &ad));
    if (ad.VendorId != 0x1002)
        return 1;
    IDXGIOutput *out = NULL;
    IDXGIOutput1 *out1;
    // 物理接口可能已断开，虚拟主屏也不一定排在输出 0。
    HMONITOR primary = MonitorFromPoint((POINT){0, 0}, MONITOR_DEFAULTTOPRIMARY);
    for (UINT index = 0; index < 64; index++) {
        IDXGIOutput *candidate = NULL;
        HRESULT enum_status = IDXGIAdapter_EnumOutputs(adapter, index, &candidate);
        if (enum_status == DXGI_ERROR_NOT_FOUND)
            break;
        CHECK(enum_status);
        DXGI_OUTPUT_DESC description;
        CHECK(IDXGIOutput_GetDesc(candidate, &description));
        if (description.AttachedToDesktop && description.Monitor == primary) {
            out = candidate;
            break;
        }
        IDXGIOutput_Release(candidate);
    }
    if (!out) {
        diagnostic("amf no_primary_output device=%x\n", ad.DeviceId);
        return 1;
    }
    CHECK(IDXGIOutput_QueryInterface(out, &IID_IDXGIOutput1, (void **)&out1));
    DesktopSource desktop = {.dev = dev, .out = out1, .monitor = primary, .w = w, .h = h,
                             .prefer_wgc = fast_desktop(ad.VendorId, ad.DeviceId, w, h)};
    // 仅提升高负载 4K 路径的采集子进程，避免并行编码线程被普通后台任务长时间抢占。
    // 保留启动者显式设置的优先级，不使用会挤占桌面合成与输入的实时优先级。
    if (desktop.prefer_wgc && GetPriorityClass(GetCurrentProcess()) == NORMAL_PRIORITY_CLASS) {
        if (!SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS))
            diagnostic("amf priority_failed=%lu\n", (unsigned long)GetLastError());
    }
    if (cpu)
        return run_cpu(dev, dc, desktop, w, h, rate, ad.DeviceId, reader_paces);
    CHECK(source_open(&desktop));
    ID3D11VideoDevice *vd;
    ID3D11VideoContext *vc;
    ID3D11VideoProcessorEnumerator *enumerator;
    ID3D11VideoProcessor *vp;
    CHECK(ID3D11Device_QueryInterface(dev, &IID_ID3D11VideoDevice, (void **)&vd));
    CHECK(ID3D11DeviceContext_QueryInterface(dc, &IID_ID3D11VideoContext, (void **)&vc));
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC content = {
        D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, {60, 1}, w, h, {60, 1}, w, h,
        desktop.wgc.pool ? D3D11_VIDEO_USAGE_OPTIMAL_SPEED : D3D11_VIDEO_USAGE_PLAYBACK_NORMAL};
    CHECK(ID3D11VideoDevice_CreateVideoProcessorEnumerator(vd, &content, &enumerator));
    CHECK(ID3D11VideoDevice_CreateVideoProcessor(vd, enumerator, 0, &vp));
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE color = {
        .YCbCr_Matrix = 1, .Nominal_Range = D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_16_235};
    ID3D11VideoContext_VideoProcessorSetOutputColorSpace(vc, vp, &color);
    ID3D11Texture2D *source[2], *dest[SLOTS];
    ID3D11VideoProcessorInputView *in;
    CursorDraw draw = {0};
    ID3D11VideoProcessorOutputView *output[SLOTS];
    D3D11_TEXTURE2D_DESC desc = {w,
                                 h,
                                 1,
                                 1,
                                 DXGI_FORMAT_B8G8R8A8_UNORM,
                                 {1, 0},
                                 D3D11_USAGE_DEFAULT,
                                 D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET,
                                 0,
                                 0};
    for (int i = 0; i < 2; i++) {
        if (i)
            desc.Width = desc.Height = ICON;
        CHECK(ID3D11Device_CreateTexture2D(dev, &desc, NULL, &source[i]));
        if (i)
            break;
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC view = {.ViewDimension =
                                                          D3D11_VPIV_DIMENSION_TEXTURE2D};
        CHECK(ID3D11VideoDevice_CreateVideoProcessorInputView(vd, (ID3D11Resource *)source[i],
                                                              enumerator, &view, &in));
        ID3D11VideoContext_VideoProcessorSetStreamAutoProcessingMode(vc, vp, i, FALSE);
        ID3D11VideoContext_VideoProcessorSetStreamFrameFormat(vc, vp, i,
                                                              D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
    }
    CHECK(init_cursor(&draw, dev, source));
    desc.Width = w;
    desc.Height = h;
    desc.Format = DXGI_FORMAT_NV12;
    desc.BindFlags = D3D11_BIND_RENDER_TARGET;
    for (int i = 0; i < SLOTS; i++) {
        CHECK(ID3D11Device_CreateTexture2D(dev, &desc, NULL, &dest[i]));
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC view = {.ViewDimension =
                                                           D3D11_VPOV_DIMENSION_TEXTURE2D};
        CHECK(ID3D11VideoDevice_CreateVideoProcessorOutputView(vd, (ID3D11Resource *)dest[i],
                                                               enumerator, &view, &output[i]));
    }
    AMFContext *ctx;
    CHECK(factory->pVtbl->CreateContext(factory, &ctx));
    CHECK(ctx->pVtbl->InitDX11(ctx, dev, AMF_DX11_0));
    CHECK(factory->pVtbl->CreateComponent(factory, ctx, AMFVideoEncoder_HEVC, &encoder));
    SET(USAGE, AMF_VIDEO_ENCODER_HEVC_USAGE_ULTRA_LOW_LATENCY);
    SET(QUALITY_PRESET, AMF_VIDEO_ENCODER_HEVC_QUALITY_PRESET_SPEED);
    FLAG(LOWLATENCY_MODE, 1);
    SET(RATE_CONTROL_METHOD, AMF_VIDEO_ENCODER_HEVC_RATE_CONTROL_METHOD_CBR);
    SET(GOP_SIZE, desktop.wgc.pool ? 300 : 60);
    SET(NUM_GOPS_PER_IDR, 1);
    SET(HEADER_INSERTION_MODE, AMF_VIDEO_ENCODER_HEVC_HEADER_INSERTION_MODE_IDR_ALIGNED);
    FLAG(RATE_CONTROL_SKIP_FRAME_ENABLE, 0);
    FLAG(FILLER_DATA_ENABLE, 0);
    AMFRate fps = {60, 1};
    AMFSize sz = {w, h};
    AMF_RESULT status;
    AMF_ASSIGN_PROPERTY_SIZE(status, encoder, AMF_VIDEO_ENCODER_HEVC_FRAMESIZE, sz);
    CHECK(status);
    AMF_ASSIGN_PROPERTY_RATE(status, encoder, AMF_VIDEO_ENCODER_HEVC_FRAMERATE, fps);
    CHECK(status);
    SET(VBV_BUFFER_SIZE, rate * 40000);
    CHECK(change_rate(rate, 0));
    CHECK(encoder->pVtbl->Init(encoder, AMF_SURFACE_NV12, w, h));
    diagnostic("amf ready device=%x %ux%u rate=%u\n", ad.DeviceId, w, h, rate);
    int have = 0, force = 1, pointer = 0, changed = 1;
    int direct = !!desktop.wgc.pool, prepared = 0;
    unsigned slot = SLOTS - 1;
    LARGE_INTEGER frequency;
    QueryPerformanceFrequency(&frequency);
    int64_t freq = frequency.QuadPart, start = ticks(), last_sent = 0;
    PacketStamp pending = {0};
    // 所有资源属于单代采集子进程，取包线程的状态需存活到进程退出。
    static Output flow;
    flow.freq = freq;
    flow.pace = !!desktop.wgc.pool;
    flow.trace = GetEnvironmentVariableW(L"DESKLINK_TRACE_PRESENT", NULL, 0) > 0;
    flow.eligible = ad.DeviceId == 0x13c0 && w * h >= 3840 * 2160 &&
                   GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) >= 24 &&
                   __builtin_cpu_supports("avx2");
    AMF_ASSIGN_PROPERTY_INT64(status, encoder, AMF_VIDEO_ENCODER_HEVC_QUERY_TIMEOUT, 0);
    diagnostic("amf async query_timeout_status=%d\n", status);
    flow.submitted = CreateEventW(NULL, FALSE, FALSE, NULL);
    flow.released = CreateEventW(NULL, FALSE, FALSE, NULL);
    if (!flow.submitted || !flow.released)
        return 1;
    HANDLE worker = CreateThread(NULL, 0, drain_output, &flow, 0, NULL);
    if (!worker)
        return 1;
    HANDLE control = GetStdHandle(STD_INPUT_HANDLE);
    timeBeginPeriod(1);
    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    while (1) {
        if (WaitForSingleObject(worker, 0) != WAIT_TIMEOUT)
            return 1;
        uint64_t sent = (uint64_t)committed(&flow.sent);
        uint64_t received = (uint64_t)committed(&flow.received);
        if (sent - received >= (desktop.wgc.pool ? 2 : 3)) {
            WaitForSingleObject(flow.released, 2);
            continue;
        }
        DWORD n = 0;
        if (!PeekNamedPipe(control, NULL, 0, NULL, &n, NULL))
            return 0;
        if (n) {
            BYTE buf[64];
            if (!ReadFile(control, buf, n > 64 ? 64 : n, &n, NULL))
                return 0;
            unsigned target = rate;
            for (DWORD j = 0; j < n; j++) {
                if (!buf[j])
                    force = 1;
                else
                    target = buf[j];
            }
            if (target != rate) {
                CHECK(change_rate(target, rate));
                rate = target;
                diagnostic("amf rate=%u frame=%llu\n", rate, (unsigned long long)sent);
            }
        }
        DXGI_OUTDUPL_FRAME_INFO info;
        ID3D11Texture2D *image = NULL;
        // 跟随 DWM 的真实更新，不用另一只 60Hz 时钟重复编码旧画面。
        // 等待桌面期间，独立输出线程仍可立即发送已完成的编码帧。
        UINT timeout = !have ? 100 : (sent > received ? 1 : 20);
        // 关键帧请求只等到当前刷新周期的期限。静止画面仍先无阻塞取一次新纹理，
        // 避免等完默认的 20 ms 后才重发上一张图。
        if (have && force && desktop.wgc.pool) {
            UINT wait = refresh_wait_ms(ticks(), last_sent, freq);
            timeout = min(timeout, wait);
        }
        HRESULT hr = source_acquire(&desktop, timeout, &info, &image);
        if (hr == S_OK) {
            int fresh = !!(info.LastPresentTime.QuadPart || info.LastMouseUpdateTime.QuadPart);
            changed |= fresh;
            // 队列满后重试时，独立的指针事件不能重置待提交桌面的呈现时间。
            if (fresh && (!pending.present || info.LastPresentTime.QuadPart)) {
                int64_t acquired = ticks(), source_time = info.LastPresentTime.QuadPart;
                pending.captured = source_time > 0 && source_time <= acquired ? source_time : acquired;
                pending.fresh = 1;
            }
            if (info.LastPresentTime.QuadPart) {
                if (pending.present)
                    pending.accumulated++;
                pending.present = 1;
                if (info.AccumulatedFrames > 1)
                    pending.accumulated += info.AccumulatedFrames - 1;
            }
            prepared = 0;
            if (direct && desktop.wgc.pool) {
                HRESULT converted = process_texture(vd, enumerator, vc, vp,
                                                    output[(slot + 1) % SLOTS], image, (UINT)sent);
                if (SUCCEEDED(converted)) {
                    prepared = 1;
                    if (!have)
                        diagnostic("amf direct=1\n");
                } else {
                    diagnostic("amf direct=0 status=%lx\n", converted);
                    direct = 0;
                }
            }
            if (!prepared && (!have || info.LastPresentTime.QuadPart)) {
                RECT full = {0, 0, w, h};
                copy_region(dc, source[0], image, have && desktop.dup ? desktop_damage(desktop.dup, full) : full, full);
            }
            if (info.LastMouseUpdateTime.QuadPart)
                pointer = info.PointerPosition.Visible;
            CHECK(source_release(&desktop, image));
            have = 1;
        } else if (hr != DXGI_ERROR_WAIT_TIMEOUT)
            CHECK(hr);
        if (!have)
            continue;
        if (!changed && force && desktop.wgc.pool && refresh_wait_ms(ticks(), last_sent, freq))
            continue;
        if (!force && changed && !pending.present && ticks() - last_sent < freq / 60)
            continue;
        if (!changed && !force && ticks() - last_sent < freq / 2)
            continue;
        // Rotate on writes, not on reads. At most three submissions are
        // outstanding, so four textures keep every queued input immutable.
        const unsigned candidate = changed ? (slot + 1) % SLOTS : slot;
        // An unsubmitted direct conversion stays in the candidate slot on
        // AMF_INPUT_FULL. Never rebuild it from an old DXGI staging image.
        if (changed && !prepared) {
            D3D11_VIDEO_PROCESSOR_STREAM stream = {.Enable = TRUE, .pInputSurface = in};
            RECT rect;
            RECT clipped;
            RECT bounds = {0, 0, w, h};
            int overlay =
                pointer && cursor(dc, source[1], &rect) && IntersectRect(&clipped, &rect, &bounds);
            if (overlay) {
                D3D11_BOX box = {clipped.left, clipped.top, 0, clipped.right, clipped.bottom, 1};
                draw_cursor(&draw, dc, source[0], rect, &box);
            }
            CHECK(ID3D11VideoContext_VideoProcessorBlt(vc, vp, output[candidate], (UINT)sent, 1,
                                                       &stream));
            if (overlay) {
                D3D11_BOX box = {
                    0, 0, 0, clipped.right - clipped.left, clipped.bottom - clipped.top, 1};
                ID3D11DeviceContext_CopySubresourceRegion(dc, (ID3D11Resource *)source[0], 0,
                                                          clipped.left, clipped.top, 0,
                                                          (ID3D11Resource *)draw.under, 0, &box);
            }
        }
        // 将颜色转换和光标恢复一起提交，编码器不必等下一次桌面获取才看到 GPU 写入。
        if (changed)
            ID3D11DeviceContext_Flush(dc);
        AMFSurface *surface;
        CHECK(ctx->pVtbl->CreateSurfaceFromDX11Native(ctx, dest[candidate], &surface, NULL));
        // Avoid overflowing QPC arithmetic on multi-day sessions.
        int64_t elapsed = ticks() - start;
        surface->pVtbl->SetPts(surface,
                               elapsed / freq * 10000000 + (elapsed % freq) * 10000000 / freq);
        if (force) {
            AMF_ASSIGN_PROPERTY_INT64(status, surface, AMF_VIDEO_ENCODER_HEVC_FORCE_PICTURE_TYPE,
                                      AMF_VIDEO_ENCODER_HEVC_PICTURE_TYPE_IDR);
            CHECK(status);
            AMF_ASSIGN_PROPERTY_BOOL(status, surface, AMF_VIDEO_ENCODER_HEVC_INSERT_HEADER, 1);
            CHECK(status);
        }
        if (flow.trace)
            pending.submitting = ticks();
        status = encoder->pVtbl->SubmitInput(encoder, (AMFData *)surface);
        surface->pVtbl->Release(surface);
        if (status == AMF_INPUT_FULL) {
            Sleep(1);
            continue;
        }
        CHECK(status);
        force = 0;
        // On AMF_INPUT_FULL reuse the unsubmitted candidate on retry.
        // Only committed inputs can advance the ring.
        slot = candidate;
        changed = 0;
        prepared = 0;
        last_sent = ticks();
        pending.submitted = last_sent;
        flow.stamp[sent % SLOTS] = pending;
        pending = (PacketStamp){0};
        InterlockedIncrement64(&flow.sent);
        SetEvent(flow.submitted);
    }
}
