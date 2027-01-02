// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once

// The capture process owns these objects for one DXGI generation. Reuse a
// single UAV on the immediate context and keep one CPU readback per slot.
typedef struct {
    ID3D11ComputeShader *shader;
    ID3D11Buffer *layout, *packed, *readback[3];
    ID3D11UnorderedAccessView *target;
    UINT params[4];
    int enabled;
} GpuConvert;

static int init_gpu_convert(GpuConvert *g, ID3D11Device *dev, UINT w, UINT h) {
    if (ID3D11Device_GetFeatureLevel(dev) < D3D_FEATURE_LEVEL_11_0 || w % 4 || h % 2 ||
        w < ICON * 4 || h < ICON * 2)
        return 1;
    HMODULE dll = LoadLibraryExW(L"d3dcompiler_47.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    pD3DCompile compile = dll ? (pD3DCompile)GetProcAddress(dll, "D3DCompile") : NULL;
    if (!compile)
        return 1;
    static const char code[] =
#include "nv12_shader.inc"
        ;
    ID3DBlob *bytes = NULL;
    CHECK(compile(code, sizeof(code) - 1, NULL, NULL, NULL, "main", "cs_5_0",
                  D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, &bytes, NULL));
    HRESULT hr = ID3D11Device_CreateComputeShader(dev, ID3D10Blob_GetBufferPointer(bytes),
                                                  ID3D10Blob_GetBufferSize(bytes), NULL, &g->shader);
    ID3D10Blob_Release(bytes);
    CHECK(hr);
    D3D11_BUFFER_DESC layout = {.ByteWidth = sizeof(g->params),
                                 .Usage = D3D11_USAGE_DEFAULT,
                                 .BindFlags = D3D11_BIND_CONSTANT_BUFFER};
    CHECK(ID3D11Device_CreateBuffer(dev, &layout, NULL, &g->layout));
    D3D11_BUFFER_DESC desc = {.ByteWidth = w * h * 3 / 2 + ICON * ICON * 4,
                               .Usage = D3D11_USAGE_DEFAULT,
                               .BindFlags = D3D11_BIND_UNORDERED_ACCESS,
                               .MiscFlags = D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS};
    CHECK(ID3D11Device_CreateBuffer(dev, &desc, NULL, &g->packed));
    D3D11_UNORDERED_ACCESS_VIEW_DESC view = {
        .Format = DXGI_FORMAT_R32_TYPELESS,
        .ViewDimension = D3D11_UAV_DIMENSION_BUFFER,
        .Buffer = {.NumElements = desc.ByteWidth / 4, .Flags = D3D11_BUFFER_UAV_FLAG_RAW}};
    CHECK(ID3D11Device_CreateUnorderedAccessView(dev, (ID3D11Resource *)g->packed, &view, &g->target));
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = desc.MiscFlags = 0;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    for (int i = 0; i < 3; ++i)
        CHECK(ID3D11Device_CreateBuffer(dev, &desc, NULL, &g->readback[i]));
    g->enabled = 1;
    return 0;
}

static int gpu_convert(GpuConvert *g, ID3D11Device *dev, ID3D11DeviceContext *dc,
                       ID3D11Texture2D *desktop, UINT w, UINT h, int dst, RECT clip) {
    ID3D11ShaderResourceView *input = NULL;
    HRESULT hr = ID3D11Device_CreateShaderResourceView(dev, (ID3D11Resource *)desktop, NULL, &input);
    if (FAILED(hr)) {
        g->enabled = 0;
        diagnostic("amf compute fallback srv=%lx\n", hr);
        return 0;
    }
    UINT params[] = {w, h, clip.right ? (UINT)clip.left : w, clip.bottom ? (UINT)clip.top : h};
    if (memcmp(g->params, params, sizeof(params))) {
        memcpy(g->params, params, sizeof(params));
        ID3D11DeviceContext_UpdateSubresource(dc, (ID3D11Resource *)g->layout, 0, NULL, params, 0, 0);
    }
    ID3D11DeviceContext_CSSetConstantBuffers(dc, 0, 1, &g->layout);
    ID3D11DeviceContext_CSSetShader(dc, g->shader, NULL, 0);
    ID3D11DeviceContext_CSSetShaderResources(dc, 0, 1, &input);
    ID3D11DeviceContext_CSSetUnorderedAccessViews(dc, 0, 1, &g->target, NULL);
    ID3D11DeviceContext_Dispatch(dc, (w + 63) / 64, (h + 15) / 16, 1);
    ID3D11ShaderResourceView *none = NULL;
    ID3D11DeviceContext_CSSetShaderResources(dc, 0, 1, &none);
    ID3D11ShaderResourceView_Release(input);
    ID3D11DeviceContext_CopyResource(dc, (ID3D11Resource *)g->readback[dst],
                                     (ID3D11Resource *)g->packed);
    return 1;
}
