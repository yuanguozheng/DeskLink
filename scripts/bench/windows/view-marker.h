// SPDX-License-Identifier: GPL-3.0-or-later
// 仅用于带编号的 4K 桌面测试。在 Present 前异步提取中心的一行，
// 区分渲染前已经重复的源画面和合成时跳过的源画面。不保留像素。
#pragma once
#include <stdio.h>
#include <stdlib.h>
enum { MARKER_DEPTH=4 };
typedef struct {
    int enabled;
    unsigned next;
    ID3D11Texture2D *rows[MARKER_DEPTH];
    int64_t pts[MARKER_DEPTH];
} MarkerProbe;

static void marker_probe(MarkerProbe *p, ID3D11Device *dev, ID3D11DeviceContext *ctx,
                         ID3D11RenderTargetView *target, int64_t pts) {
    unsigned slot = p->next++ % MARKER_DEPTH;
    if (!p->rows[slot]) {
        D3D11_TEXTURE2D_DESC td = {
            .Width=768,.Height=1,.MipLevels=1,.ArraySize=1,.Format=DXGI_FORMAT_B8G8R8A8_UNORM,
            .SampleDesc={1,0},.Usage=D3D11_USAGE_STAGING,.CPUAccessFlags=D3D11_CPU_ACCESS_READ
        };
        if (FAILED(ID3D11Device_CreateTexture2D(dev,&td,NULL,&p->rows[slot]))) {
            fprintf(stdout,"marker_unavailable\n");
            p->enabled = 0;
            return;
        }
    } else {
        // 有意延后四帧并禁止等待，不能让测量本身阻塞渲染线程。
        D3D11_MAPPED_SUBRESOURCE map;
        HRESULT hr = ID3D11DeviceContext_Map(ctx,(ID3D11Resource*)p->rows[slot],0,
                                             D3D11_MAP_READ,D3D11_MAP_FLAG_DO_NOT_WAIT,&map);
        if (SUCCEEDED(hr)) {
            uint64_t bits = 0;
            for (int i=0; i<48; ++i)
                bits |= (uint64_t)(((uint8_t*)map.pData)[4*(16*i+8)+1]>128)<<i;
            ID3D11DeviceContext_Unmap(ctx,(ID3D11Resource*)p->rows[slot],0);
            unsigned id = (bits>>16)&0xffffff;
            if ((bits&0xffff)==0xd35a && ((id^(id>>8)^(id>>16)^0xa5)&255)==(bits>>40))
                // 与窗口采样共用同一个 C 输出流的锁，避免和 Rust 的网络日志交错。
                fprintf(stdout,"render_marker wire=%lld scene=%u id=%u\n",
                        (long long)p->pts[slot],id>>20,id&0xfffff);
        } else {
            fprintf(stdout,"marker_busy wire=%lld\n",(long long)p->pts[slot]);
        }
    }
    ID3D11Resource *image = NULL;
    ID3D11RenderTargetView_GetResource(target,&image);
    D3D11_BOX center = {1536,1080,0,2304,1081,1};
    ID3D11DeviceContext_CopySubresourceRegion(ctx,(ID3D11Resource*)p->rows[slot],0,
                                             0,0,0,image,0,&center);
    RELEASE(image);
    p->pts[slot] = pts;
}
