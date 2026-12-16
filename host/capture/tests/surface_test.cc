// 仅使用生成图案检查两个方向的 NV12 映射与帧复用，不读取桌面。
#include <algorithm>
#include <cassert>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>
extern "C" {
#include <libavutil/hwcontext.h>
}
#include <libyuv/convert_from_argb.h>
static void check(int status, const char *stage) {
  if (status < 0) {
    fprintf(stderr, "%s failed: %d\n", stage, status);
    exit(1);
  }
}
#include "capture_surface.h"
using namespace std;
int main() {
  AVBufferRef *dev = nullptr;
  check(av_hwdevice_ctx_create(&dev, AV_HWDEVICE_TYPE_VAAPI,
                               "/dev/dri/renderD128", nullptr, 0),
        "vaapi");
  for (int w : {3840, 2160}) {
    int h = w == 3840 ? 2160 : 3840;
    auto ref = av_hwframe_ctx_alloc(dev);
    auto pool = (AVHWFramesContext *)ref->data;
    pool->format = AV_PIX_FMT_VAAPI;
    pool->sw_format = AV_PIX_FMT_NV12;
    pool->width = w;
    pool->height = h;
    pool->initial_pool_size = 6;
    check(av_hwframe_ctx_init(ref), "init");
    CaptureSurface surface(ref, true);
    auto frame = av_frame_alloc(), copy = av_frame_alloc(),
         host = av_frame_alloc();
    vector<uint32_t> input(w * h);
    vector<uint8_t> cpu(w * h * 3 / 2);
    size_t matched = 0;
    for (int i = 0; i < 12; i++) {
      for (int p = 0; p < w * h; p++)
        input[p] = p * 31337u + i * 1234567u;
      auto map = surface.begin(frame, w, h);
      assert(frame->format == AV_PIX_FMT_VAAPI);
      auto src = reinterpret_cast<const uint8_t *>(input.data());
      assert(!libyuv::ARGBToNV12(src, w * 4, cpu.data(), w, cpu.data() + w * h,
                                 w, w, h));
      for (int k = 0; k < 8; k++) {
        int y = h / 2 * k / 8 * 2, end = h / 2 * (k + 1) / 8 * 2;
        assert(!libyuv::ARGBToNV12(
            src + y * w * 4, w * 4, map->data[0] + y * map->linesize[0],
            map->linesize[0], map->data[1] + y / 2 * map->linesize[1],
            map->linesize[1], w, end - y));
      }
      surface.complete(frame);
      surface.repeat(copy);
      av_frame_unref(frame);
      host->format = AV_PIX_FMT_NV12;
      check(av_hwframe_transfer_data(host, copy, 0), "readback");
      for (int k = 0; k < 2; k++)
        for (int y = 0; y < h / (k + 1); y++) {
          assert(!memcmp(host->data[k] + y * host->linesize[k],
                         cpu.data() + k * w * h + y * w, w));
          matched += w;
        }
      av_frame_unref(host);
    }
    printf("NV12 direct=%dx%d frames=12 matched=%zu\n", w, h, matched);
    av_frame_free(&frame);
    av_frame_free(&copy);
    av_frame_free(&host);
    av_buffer_unref(&ref);
  }
  av_buffer_unref(&dev);
}
