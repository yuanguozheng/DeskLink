// SPDX-License-Identifier: GPL-3.0-or-later
// 每条视频记录都包含一个完整的 Annex B 访问单元，
// 可直接交给解码器，无需等待下一条记录来识别边界。
#include "view.h"
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_d3d11va.h>
#include <libavutil/pixdesc.h>
#include <string.h>

struct DLView {
    AVBufferRef *hw;
    AVCodecContext *codec;
    AVFrame *frame;
    AVPacket *packet;
    ID3D11Device *device;
    ID3D11DeviceContext *ctx;
    DLDraw *draw;
    int w, h;
};

static enum AVPixelFormat select_format(AVCodecContext *ctx, const enum AVPixelFormat *formats) {
    enum AVPixelFormat soft = AV_PIX_FMT_NONE;
    for (; *formats != AV_PIX_FMT_NONE; ++formats) {
        if (*formats == AV_PIX_FMT_D3D11 && ctx->hw_device_ctx) return *formats;
        if (*formats == AV_PIX_FMT_YUV420P || *formats == AV_PIX_FMT_YUVJ420P)
            soft = *formats;
    }
    return soft;
}

void dl_view_drop(DLView *v) {
    if (!v) return;
    av_packet_free(&v->packet);
    av_frame_free(&v->frame);
    avcodec_free_context(&v->codec);
    dl_draw_drop(v->draw);
    av_buffer_unref(&v->hw);
    RELEASE(v->ctx);
    RELEASE(v->device);
    free(v);
}

DLView *dl_view_new(HWND window, int software) {
    DLView *v = calloc(1, sizeof(*v));
    if (!v) return NULL;
    // FFmpeg 管理启用多线程保护的 D3D11 设备和即时上下文。
    // 解码、GPU 复制和绘制始终共用这台设备。
    if (!software && av_hwdevice_ctx_create(&v->hw, AV_HWDEVICE_TYPE_D3D11VA, NULL, NULL, 0) >= 0) {
        AVD3D11VADeviceContext *dx = ((AVHWDeviceContext *)v->hw->data)->hwctx;
        v->device = dx->device;
        v->ctx = dx->device_context;
        ID3D11Device_AddRef(v->device);
        ID3D11DeviceContext_AddRef(v->ctx);
    } else if (FAILED(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT, NULL, 0, D3D11_SDK_VERSION,
                    &v->device, NULL, &v->ctx))) {
        goto fail;
    }
    v->draw = dl_draw_new(window, v->device, v->ctx);
    v->frame = av_frame_alloc();
    v->packet = av_packet_alloc();
    if (!v->draw || !v->frame || !v->packet) goto fail;
    return v;
fail:
    dl_view_drop(v);
    return NULL;
}

int dl_view_reset(DLView *v, int width, int height, int hevc) {
    if (width < 2 || height < 2 || width > 16384 || height > 16384 ||
        (width|height) & 1 || (int64_t)width * height > 33554432) return AVERROR(EINVAL);
    av_frame_unref(v->frame);
    avcodec_free_context(&v->codec);
    const AVCodec *decoder = avcodec_find_decoder(hevc ? AV_CODEC_ID_HEVC : AV_CODEC_ID_H264);
    if (!decoder) return AVERROR_DECODER_NOT_FOUND;
    AVCodecContext *ctx = v->codec = avcodec_alloc_context3(decoder);
    if (!ctx) return AVERROR(ENOMEM);
    ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
    ctx->thread_type = FF_THREAD_SLICE;
    ctx->thread_count = v->hw ? 1 : 8;
    ctx->max_pixels = (int64_t)((width+127)&~127) * ((height+127)&~127);
    ctx->get_format = select_format;
    if (v->hw) {
        ctx->hw_device_ctx = av_buffer_ref(v->hw);
        if (!ctx->hw_device_ctx) return AVERROR(ENOMEM);
    }
    v->w = width;
    v->h = height;
    return avcodec_open2(ctx, decoder, NULL);
}

int dl_view_decode(DLView *v, const uint8_t *bytes, int size, uint32_t id) {
    if (!v->codec || !bytes || size < 1 || size > 16777216) return AVERROR(EINVAL);
    av_frame_unref(v->frame);
    AVPacket *packet = v->packet;
    int rc = av_new_packet(packet, size); // 已包含 AV_INPUT_BUFFER_PADDING_SIZE 个填充字节
    if (rc < 0) return rc;
    memcpy(packet->data, bytes, size);
    packet->pts = packet->dts = id;
    rc = avcodec_send_packet(v->codec, packet);
    av_packet_unref(packet);
    if (rc < 0) return rc;
    rc = avcodec_receive_frame(v->codec, v->frame);
    if (rc == AVERROR(EAGAIN)) return 0;
    if (rc < 0) return rc;
    if (v->frame->width != v->w || v->frame->height != v->h ||
        v->frame->flags & AV_FRAME_FLAG_CORRUPT) return AVERROR_INVALIDDATA;
    return 1;
}

int dl_view_present(DLView *v, DLPresent *result, int stats) {
    if (!v->frame->data[0]) return AVERROR(EINVAL);
    *result = (DLPresent){.hardware = v->frame->format == AV_PIX_FMT_D3D11};
    // 硬解 HEVC 复用显示计数判断是否需要额外的合成时间。
    // 窗口不支持统计时保留零值，沿用原来的调度。
    int track = stats || (result->hardware && v->codec->codec_id == AV_CODEC_ID_HEVC);
    HRESULT hr = dl_draw_frame(v->draw, v->frame, result, track);
    av_frame_unref(v->frame);
    result->status = hr;
    return FAILED(hr) ? (int)hr : (hr == S_OK);
}

int dl_view_snapshot(DLView *v, uint8_t *rgba, size_t size) {
    return dl_draw_snapshot(v->draw, rgba, size);
}
