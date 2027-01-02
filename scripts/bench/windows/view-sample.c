// SPDX-License-Identifier: GPL-3.0-or-later
// 仅用于测试程序，采样对象限定为自身的测试窗口。
// 只读回一行编号像素，不输出截图。
#define COBJMACROS
#define DL_VIEW_BENCH
#include <windows.h>
#include <d3d11_4.h>
#include <dxgi1_2.h>
#include <stdint.h>
#include <stdio.h>
static int64_t ticks(void) {
    LARGE_INTEGER now;
    QueryPerformanceCounter(&now);
    return now.QuadPart;
}
#define diagnostic(...) fprintf(stderr,__VA_ARGS__)
#include "wgc.h"

static void marker(Wgc *g, ID3D11DeviceContext *ctx, ID3D11Texture2D *image,
                   ID3D11Texture2D *row, DXGI_OUTDUPL_FRAME_INFO *info, const D3D11_BOX *box) {
    WgcTime source = {0};
    IDirect3D11CaptureFrame_get_SystemRelativeTime(g->frame,&source);
    unsigned span=box->right-box->left;
    D3D11_TEXTURE2D_DESC texture;
    ID3D11Texture2D_GetDesc(image,&texture);
    if (box->right>texture.Width || box->bottom>texture.Height) return;
    ID3D11DeviceContext_CopySubresourceRegion(ctx,(ID3D11Resource*)row,0,0,0,0,
                                             (ID3D11Resource*)image,0,box);
    D3D11_MAPPED_SUBRESOURCE m;
    if (FAILED(ID3D11DeviceContext_Map(ctx,(ID3D11Resource*)row,0,D3D11_MAP_READ,0,&m))) return;
    uint64_t bits=0;
    for (int i=0; i<48; ++i) {
        uint8_t v=((uint8_t *)m.pData)[4*((2*i+1)*span/96)+1];
        bits |= (uint64_t)(v>128)<<i;
    }
    ID3D11DeviceContext_Unmap(ctx,(ID3D11Resource*)row,0);
    unsigned id=(bits>>16)&0xffffff;
    int ok=(bits&0xffff)==0xd35a && ((id^(id>>8)^(id>>16)^0xa5)&255)==(bits>>40);
    fprintf(stdout,"window valid=%d scene=%u id=%u source_us=%lld got=%lld sampled=%lld textures=%u\n",
            ok,id>>20,id&0xfffff,source.Duration/10,info->LastPresentTime.QuadPart,ticks(),
            info->AccumulatedFrames);
}

int64_t dl_test_us(void) {
    LARGE_INTEGER f;
    QueryPerformanceFrequency(&f);
    int64_t t=ticks();
    return (t / f.QuadPart)*1000000 + (t % f.QuadPart)*1000000 / f.QuadPart;
}

static int sample(HWND window, HANDLE finished, HANDLE ready, unsigned w, unsigned h, int live) {
    // 实际客户端保持宽高比。中心编号宽度为源图的 1/5，可在带黑边的窗口采样。
    unsigned width = w*9 <= h*16 ? w : h*16/9;
    unsigned span = width/5;
    unsigned left = live ? (w-span)/2 : (w-width)/2;
    unsigned y = live ? h/2 : (h-width*9/16)/2+width/240;
    D3D11_BOX box = {left,y,0,left+span,y+1,1};
    Wgc g={0};
    ID3D11Device *dev=NULL;
    ID3D11DeviceContext *ctx=NULL;
    ID3D11Texture2D *row=NULL;
    D3D11_TEXTURE2D_DESC desc={
        .Width=span,.Height=1,.MipLevels=1,.ArraySize=1,.Format=DXGI_FORMAT_B8G8R8A8_UNORM,
        .SampleDesc={1,0},.Usage=D3D11_USAGE_STAGING,.CPUAccessFlags=D3D11_CPU_ACCESS_READ
    };
    LARGE_INTEGER freq;
    QueryPerformanceFrequency(&freq);
    HRESULT init=RoInitialize(RO_INIT_MULTITHREADED),hr=init;
    if (SUCCEEDED(hr)) hr=D3D11CreateDevice(NULL,D3D_DRIVER_TYPE_HARDWARE,NULL,
        D3D11_CREATE_DEVICE_BGRA_SUPPORT,NULL,0,D3D11_SDK_VERSION,&dev,NULL,&ctx);
    if (SUCCEEDED(hr)) hr=ID3D11Device_CreateTexture2D(dev,&desc,NULL,&row);
    if (SUCCEEDED(hr)) hr=wgc_start(&g,dev,window,w,h);
    fprintf(stdout,"\nwindow start=%#x freq=%lld\n",(unsigned)hr,freq.QuadPart);
    SetEvent(ready);
    while (SUCCEEDED(hr) && WaitForSingleObject(finished,0)==WAIT_TIMEOUT) {
        DXGI_OUTDUPL_FRAME_INFO info={0};
        ID3D11Texture2D *image=NULL;
        hr=wgc_acquire(&g,30,&info,&image);
        if (hr==DXGI_ERROR_WAIT_TIMEOUT) {hr=S_OK;continue;}
        if (SUCCEEDED(hr)) marker(&g,ctx,image,row,&info,&box);
        if (image) ID3D11Texture2D_Release(image);
        wgc_close(g.frame);
        g.frame=NULL;
    }
    wgc_end(&g);
    fflush(stdout);
    if (row) ID3D11Texture2D_Release(row);
    if (ctx) ID3D11DeviceContext_Release(ctx);
    if (dev) ID3D11Device_Release(dev);
    if (SUCCEEDED(init)) RoUninitialize();
    return hr;
}


int dl_sample_window(HWND window, HANDLE finished, HANDLE ready, unsigned w, unsigned h) {
    return sample(window,finished,ready,w,h,0);
}
int dl_sample_live(HWND window, HANDLE finished, HANDLE ready, unsigned w, unsigned h) {
    return sample(window,finished,ready,w,h,1);
}
