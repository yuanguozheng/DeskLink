// SPDX-License-Identifier: GPL-3.0-or-later
// D3D11 在独立子窗口中显示视频，GDI 和输入继续由父窗口处理。
// 拖动或切入全屏时只调整子窗口，保持视频缓冲区尺寸不变。
#include "view.h"
#include <d3dcompiler.h>
#include <dwmapi.h>
#include <string.h>
#ifdef DL_VIEW_BENCH
#include "view-marker.h"
#endif

// 按原始像素中心读取亮度，色度在 GPU 上进行上采样。
// DXGI 将合成后的画面缩放到保持比例的子窗口中。
static const char shader[] =
#include "view_shader.inc"
;
typedef struct {
    float range[4]; // 亮度偏移、亮度增益、色度增益、分平面标志
    float coeff[4]; // Cr 到红、Cb 到绿、Cr 到绿、Cb 到蓝
} Conversion;
struct DLDraw {
    HWND hwnd;
    ID3D11Device *dev;              // 借用 DLView 的设备
    ID3D11DeviceContext *ctx;
    IDXGISwapChain1 *chain;
    HANDLE ready;
    ID3D11RenderTargetView *target;
    ID3D11VertexShader *vs;
    ID3D11PixelShader *ps;
    ID3D11SamplerState *sampler;
    ID3D11Buffer *constants;
    ID3D11Texture2D *planes[3];
    ID3D11ShaderResourceView *views[3];
    int w, h, format;
    Conversion conversion;
#ifdef DL_VIEW_BENCH
    MarkerProbe probe;
#endif
};

static void release_input(DLDraw *d) {
    for (int i=0; i<3; ++i) {
        RELEASE(d->views[i]);
        RELEASE(d->planes[i]);
    }
    d->format = AV_PIX_FMT_NONE;
}

void dl_draw_drop(DLDraw *d) {
    if (!d) return;
    ID3D11DeviceContext_ClearState(d->ctx);
#ifdef DL_VIEW_BENCH
    for (size_t i=0;i<MARKER_DEPTH;i++) RELEASE(d->probe.rows[i]);
#endif
    release_input(d);
    RELEASE(d->target);
    if (d->ready) CloseHandle(d->ready);
    RELEASE(d->chain);
    RELEASE(d->sampler);
    RELEASE(d->constants);
    RELEASE(d->vs);
    RELEASE(d->ps);
    // 同一个 HWND 绑定新交换链前，必须完全释放旧的交换链。
    ID3D11DeviceContext_Flush(d->ctx);
    free(d);
}

static HRESULT compile(DLDraw *d, int vertex) {
    ID3DBlob *code = NULL, *errors = NULL;
    HRESULT hr = D3DCompile(shader, sizeof(shader)-1, "desklink", NULL, NULL,
        vertex ? "screen" : "convert", vertex ? "vs_4_0" : "ps_4_0",
        D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, &code, &errors);
    if (errors) {
        fprintf(stderr, "video_shader %.*s\n", (int)ID3D10Blob_GetBufferSize(errors),
                (const char *)ID3D10Blob_GetBufferPointer(errors));
        RELEASE(errors);
    }
    if (SUCCEEDED(hr)) {
        const void *p = ID3D10Blob_GetBufferPointer(code);
        SIZE_T n = ID3D10Blob_GetBufferSize(code);
        hr = vertex ? ID3D11Device_CreateVertexShader(d->dev, p, n, NULL, &d->vs)
                    : ID3D11Device_CreatePixelShader(d->dev, p, n, NULL, &d->ps);
    }
    RELEASE(code);
    return hr;
}

DLDraw *dl_draw_new(HWND window, ID3D11Device *device, ID3D11DeviceContext *ctx) {
    DLDraw *d = calloc(1, sizeof(*d));
    if (!d) return NULL;
    d->hwnd = window;
    d->dev = device;
    d->ctx = ctx;
#ifdef DL_VIEW_BENCH
    const char *probe = getenv("DESKLINK_VIEW_MARKERS");
    d->probe.enabled = probe && !strcmp(probe,"1");
#endif
    d->format = AV_PIX_FMT_NONE;
    D3D11_BUFFER_DESC cb = {
        .ByteWidth = sizeof(Conversion), .Usage = D3D11_USAGE_DEFAULT,
        .BindFlags = D3D11_BIND_CONSTANT_BUFFER
    };
    D3D11_SAMPLER_DESC linear = {
        .Filter = D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT,
        .AddressU = D3D11_TEXTURE_ADDRESS_CLAMP, .AddressV = D3D11_TEXTURE_ADDRESS_CLAMP,
        .AddressW = D3D11_TEXTURE_ADDRESS_CLAMP, .MaxAnisotropy = 1,
        .ComparisonFunc = D3D11_COMPARISON_NEVER, .MaxLOD = D3D11_FLOAT32_MAX
    };
    if (FAILED(compile(d,1)) || FAILED(compile(d,0)) ||
        FAILED(ID3D11Device_CreateBuffer(device,&cb,NULL,&d->constants)) ||
        FAILED(ID3D11Device_CreateSamplerState(device,&linear,&d->sampler))) {
        dl_draw_drop(d);
        return NULL;
    }
    return d;
}

static HRESULT create_chain(DLDraw *d, UINT w, UINT h) {
    IDXGIDevice *device = NULL;
    IDXGIAdapter *adapter = NULL;
    IDXGIFactory2 *factory = NULL;
    IDXGISwapChain2 *chain = NULL;
    DXGI_SWAP_CHAIN_DESC1 desc = {
        .Width=w, .Height=h, .Format=DXGI_FORMAT_B8G8R8A8_UNORM,
        .SampleDesc = {1,0}, .BufferUsage=DXGI_USAGE_RENDER_TARGET_OUTPUT,
        .BufferCount=2, .Scaling=DXGI_SCALING_STRETCH,
        .SwapEffect=DXGI_SWAP_EFFECT_FLIP_DISCARD, .AlphaMode=DXGI_ALPHA_MODE_IGNORE,
        .Flags=DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT
    };
    HRESULT hr = ID3D11Device_QueryInterface(d->dev, &IID_IDXGIDevice, (void**)&device);
    if (SUCCEEDED(hr)) hr = IDXGIDevice_GetAdapter(device, &adapter);
    if (SUCCEEDED(hr)) hr = IDXGIAdapter_GetParent(adapter, &IID_IDXGIFactory2, (void**)&factory);
    if (SUCCEEDED(hr)) {
        hr = IDXGIFactory2_CreateSwapChainForHwnd(factory,(IUnknown*)d->dev,d->hwnd,
                                                  &desc,NULL,NULL,&d->chain);
        if (FAILED(hr)) {
            desc.Flags = 0;
            desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL;
            hr = IDXGIFactory2_CreateSwapChainForHwnd(factory,(IUnknown*)d->dev,d->hwnd,
                                                      &desc,NULL,NULL,&d->chain);
        }
    }
    if (SUCCEEDED(hr)) {
        IDXGIFactory2_MakeWindowAssociation(factory,d->hwnd,DXGI_MWA_NO_ALT_ENTER);
        if (desc.Flags && SUCCEEDED(IDXGISwapChain1_QueryInterface(d->chain,
                                                           &IID_IDXGISwapChain2,(void**)&chain))) {
            IDXGISwapChain2_SetMaximumFrameLatency(chain,1);
            d->ready = IDXGISwapChain2_GetFrameLatencyWaitableObject(chain);
        }
    }
    RELEASE(chain);
    RELEASE(factory);
    RELEASE(adapter);
    RELEASE(device);
    return hr;
}

static HRESULT resize(DLDraw *d, int w, int h) {
    release_input(d);
    ID3D11DeviceContext_OMSetRenderTargets(d->ctx,0,NULL,NULL);
    RELEASE(d->target);
    HRESULT hr;
    if (d->chain) {
        DXGI_SWAP_CHAIN_DESC1 desc;
        hr = IDXGISwapChain1_GetDesc1(d->chain,&desc);
        if (SUCCEEDED(hr)) hr = IDXGISwapChain1_ResizeBuffers(d->chain,0,w,h,
                                                              DXGI_FORMAT_UNKNOWN,desc.Flags);
    } else hr = create_chain(d,w,h);
    if (FAILED(hr)) return hr;
    ID3D11Texture2D *buffer = NULL;
    hr = IDXGISwapChain1_GetBuffer(d->chain,0,&IID_ID3D11Texture2D,(void**)&buffer);
    if (SUCCEEDED(hr)) hr = ID3D11Device_CreateRenderTargetView(d->dev,(ID3D11Resource*)buffer,
                                                                 NULL,&d->target);
    RELEASE(buffer);
    if (SUCCEEDED(hr)) { d->w=w; d->h=h; }
    return hr;
}

static HRESULT texture(DLDraw *d, int index, int w, int h, DXGI_FORMAT format) {
    D3D11_TEXTURE2D_DESC td = {
        .Width=w, .Height=h, .MipLevels=1, .ArraySize=1, .Format=format,
        .SampleDesc={1,0}, .Usage=D3D11_USAGE_DEFAULT, .BindFlags=D3D11_BIND_SHADER_RESOURCE
    };
    return ID3D11Device_CreateTexture2D(d->dev,&td,NULL,&d->planes[index]);
}
static HRESULT plane(DLDraw *d, int source, int dest, DXGI_FORMAT format) {
    D3D11_SHADER_RESOURCE_VIEW_DESC desc = {
        .Format=format, .ViewDimension=D3D11_SRV_DIMENSION_TEXTURE2D, .Texture2D={0,1}
    };
    return ID3D11Device_CreateShaderResourceView(d->dev,(ID3D11Resource*)d->planes[source],
                                                &desc,&d->views[dest]);
}

static HRESULT create_planes(DLDraw *d, int format) {
    release_input(d);
    HRESULT hr = S_OK;
    if (format == AV_PIX_FMT_D3D11) {
        hr = texture(d,0,d->w,d->h,DXGI_FORMAT_NV12);
        if (SUCCEEDED(hr)) hr = plane(d,0,0,DXGI_FORMAT_R8_UNORM);
        if (SUCCEEDED(hr)) hr = plane(d,0,1,DXGI_FORMAT_R8G8_UNORM);
    } else if (format == AV_PIX_FMT_YUV420P || format == AV_PIX_FMT_YUVJ420P) {
        for (int i=0; i<3 && SUCCEEDED(hr); ++i) {
            hr = texture(d,i,i?d->w/2:d->w,i?d->h/2:d->h,DXGI_FORMAT_R8_UNORM);
            if (SUCCEEDED(hr)) hr = plane(d,i,i,DXGI_FORMAT_R8_UNORM);
        }
    } else hr = E_INVALIDARG;
    if (SUCCEEDED(hr)) d->format = format;
    return hr;
}

static HRESULT upload(DLDraw *d, const AVFrame *frame) {
    if (frame->format != d->format) {
        HRESULT hr = create_planes(d,frame->format);
        if (FAILED(hr)) return hr;
    }
    if (d->format == AV_PIX_FMT_D3D11) {
        ID3D11Texture2D *src = (ID3D11Texture2D *)frame->data[0];
        UINT slice = (UINT)(uintptr_t)frame->data[1];
        D3D11_TEXTURE2D_DESC td;
        ID3D11Texture2D_GetDesc(src,&td);
        if (td.Format != DXGI_FORMAT_NV12 || td.Width < (UINT)d->w ||
            td.Height < (UINT)d->h || slice >= td.ArraySize) return E_INVALIDARG;
        // 硬解表面可能按行补齐。只在 GPU 上复制可见区域，
        // 随后立即归还解码器的纹理数组切片。
        D3D11_BOX area = {0,0,0,d->w,d->h,1};
        ID3D11DeviceContext_CopySubresourceRegion(d->ctx,(ID3D11Resource*)d->planes[0],0,
                          0,0,0,(ID3D11Resource*)src,slice*td.MipLevels,&area);
    } else {
        for (int i=0; i<3; ++i) {
            if (!frame->data[i] || frame->linesize[i] < (i?d->w/2:d->w)) return E_INVALIDARG;
            ID3D11DeviceContext_UpdateSubresource(d->ctx,(ID3D11Resource*)d->planes[i],0,
                NULL,frame->data[i],frame->linesize[i],0);
        }
    }
    int full = frame->color_range == AVCOL_RANGE_JPEG || frame->format == AV_PIX_FMT_YUVJ420P;
    float kr = 0.2126f, kb = 0.0722f;
    if (frame->colorspace == AVCOL_SPC_BT470BG || frame->colorspace == AVCOL_SPC_SMPTE170M) {
        kr = 0.299f; kb = 0.114f;
    } else if (frame->colorspace == AVCOL_SPC_BT2020_NCL) {
        kr = 0.2627f; kb = 0.0593f;
    }
    const float kg = 1 - kr - kb;
    Conversion c = {
        .range={full ? 0 : 16.f/255, full ? 1 : 255.f/219, full ? 1 : 255.f/224,
                d->format == AV_PIX_FMT_D3D11 ? 0 : 1},
        .coeff={2*(1-kr), -2*kb*(1-kb)/kg, -2*kr*(1-kr)/kg, 2*(1-kb)}
    };
    if (memcmp(&c,&d->conversion,sizeof(c))) {
        d->conversion = c;
        ID3D11DeviceContext_UpdateSubresource(d->ctx,(ID3D11Resource*)d->constants,0,NULL,&c,0,0);
    }
    return S_OK;
}

static void draw(DLDraw *d, ID3D11RenderTargetView *target) {
    ID3D11DeviceContext *ctx = d->ctx;
    D3D11_VIEWPORT vp = {0,0,(float)d->w,(float)d->h,0,1};
    ID3D11ShaderResourceView *empty[3] = {0};
    ID3D11DeviceContext_OMSetRenderTargets(ctx,1,&target,NULL);
    ID3D11DeviceContext_RSSetViewports(ctx,1,&vp);
    ID3D11DeviceContext_IASetPrimitiveTopology(ctx,D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ID3D11DeviceContext_VSSetShader(ctx,d->vs,NULL,0);
    ID3D11DeviceContext_PSSetShader(ctx,d->ps,NULL,0);
    ID3D11DeviceContext_PSSetSamplers(ctx,0,1,&d->sampler);
    ID3D11DeviceContext_PSSetConstantBuffers(ctx,0,1,&d->constants);
    ID3D11DeviceContext_PSSetShaderResources(ctx,0,3,d->views);
    ID3D11DeviceContext_Draw(ctx,3,0);
    ID3D11DeviceContext_PSSetShaderResources(ctx,0,3,empty);
    ID3D11DeviceContext_OMSetRenderTargets(ctx,0,NULL,NULL);
}

HRESULT dl_draw_frame(DLDraw *d, AVFrame *frame, DLPresent *result, int metrics) {
    if (d->w != frame->width || d->h != frame->height || !d->target) {
        HRESULT hr = resize(d,frame->width,frame->height);
        if (FAILED(hr)) return hr;
    }
    HRESULT hr = upload(d,frame);
    if (FAILED(hr)) return hr;
    if (d->ready) {
        DWORD rc = WaitForSingleObject(d->ready,18);
        if (rc == WAIT_FAILED) return HRESULT_FROM_WIN32(GetLastError());
    }
    draw(d,d->target);
#ifdef DL_VIEW_BENCH
    if (d->probe.enabled && d->w==3840 && d->h==2160)
        marker_probe(&d->probe,d->dev,d->ctx,d->target,frame->pts);
#endif
    hr = IDXGISwapChain1_Present(d->chain,0,DXGI_PRESENT_DO_NOT_WAIT);
    if (hr == DXGI_ERROR_WAS_STILL_DRAWING) return S_FALSE;
    if (result && SUCCEEDED(hr)) {
        LARGE_INTEGER flip = {0};
        if (metrics) QueryPerformanceCounter(&flip);
        DXGI_FRAME_STATISTICS stats = {0};
        if (metrics && SUCCEEDED(IDXGISwapChain1_GetFrameStatistics(d->chain,&stats))) {
            result->presented = stats.PresentCount;
            result->refreshed = stats.PresentRefreshCount;
            result->sync_qpc = stats.SyncQPCTime.QuadPart;
        }
        DWM_TIMING_INFO t = {.cbSize=sizeof(t)};
        LARGE_INTEGER now, frequency;
        if (SUCCEEDED(DwmGetCompositionTimingInfo(NULL,&t)) && t.qpcVBlank && t.qpcRefreshPeriod &&
            QueryPerformanceFrequency(&frequency) && QueryPerformanceCounter(&now)) {
            if (metrics)
                result->flip_us = flip.QuadPart / frequency.QuadPart * 1000000 +
                    (flip.QuadPart % frequency.QuadPart) * 1000000 / frequency.QuadPart;
            result->refresh_us = t.qpcRefreshPeriod * 1000000 / frequency.QuadPart;
            if (t.qpcVBlank)
                result->blank_us = ((int64_t)t.qpcVBlank - now.QuadPart) * 1000000 / frequency.QuadPart;
            if (t.qpcCompose)
                result->compose_us = ((int64_t)t.qpcCompose - now.QuadPart) * 1000000 / frequency.QuadPart;
        }
    }
    return hr;
}

// 只有显式请求观察画面才读回像素。用保留的 YUV 平面生成 RGBA，
// 限定在远端视频内，排除本地桌面和窗口控件。
int dl_draw_snapshot(DLDraw *d, uint8_t *rgba, size_t size) {
    if (!rgba || !d->target || d->format == AV_PIX_FMT_NONE ||
        size != (size_t)d->w*d->h*4) return 0;
    D3D11_TEXTURE2D_DESC td = {
        .Width=d->w, .Height=d->h, .MipLevels=1, .ArraySize=1,
        .Format=DXGI_FORMAT_R8G8B8A8_UNORM, .SampleDesc={1,0},
        .Usage=D3D11_USAGE_DEFAULT, .BindFlags=D3D11_BIND_RENDER_TARGET
    };
    ID3D11Texture2D *tex = NULL, *staging = NULL;
    ID3D11RenderTargetView *target = NULL;
    HRESULT hr = ID3D11Device_CreateTexture2D(d->dev,&td,NULL,&tex);
    if (SUCCEEDED(hr)) hr = ID3D11Device_CreateRenderTargetView(d->dev,
                                                         (ID3D11Resource*)tex,NULL,&target);
    td.Usage = D3D11_USAGE_STAGING;
    td.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    td.BindFlags = 0;
    if (SUCCEEDED(hr)) hr = ID3D11Device_CreateTexture2D(d->dev,&td,NULL,&staging);
    if (SUCCEEDED(hr)) {
        draw(d,target);
        ID3D11DeviceContext_CopyResource(d->ctx,(ID3D11Resource*)staging,(ID3D11Resource*)tex);
        D3D11_MAPPED_SUBRESOURCE map;
        hr = ID3D11DeviceContext_Map(d->ctx,(ID3D11Resource*)staging,0,D3D11_MAP_READ,0,&map);
        if (SUCCEEDED(hr)) {
            for (int y=0; y<d->h; ++y)
                memcpy(rgba+(size_t)y*d->w*4,(uint8_t*)map.pData+(size_t)y*map.RowPitch,d->w*4);
            ID3D11DeviceContext_Unmap(d->ctx,(ID3D11Resource*)staging,0);
        }
    }
    RELEASE(target);
    RELEASE(tex);
    RELEASE(staging);
    return SUCCEEDED(hr);
}
