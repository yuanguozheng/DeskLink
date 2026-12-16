#include <array>
#include <cassert>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <vector>
extern "C" {
#include <libavcodec/avcodec.h>
}
#include "hevc_cpu.h"
#include "scene_cut.h"

// 只使用内存图样和 CPU 的 HEVC 解码器。帧号、关键帧、动态码率和
// 横竖屏尺寸均从实际码流验证，避免只测 API 的返回值。
static void check(int w, int h, int total, bool direct) {
  CpuHEVC enc;
  I420Frames frames;
  auto f = av_frame_alloc(), decoded = av_frame_alloc();
  auto pkt = av_packet_alloc();
  auto codec = avcodec_find_decoder_by_name("hevc");
  assert(codec && f && decoded && pkt);
  auto dec = avcodec_alloc_context3(codec);
  assert(dec);
  dec->thread_count = 4;
  dec->thread_type = FF_THREAD_SLICE;
  assert(!avcodec_open2(dec, codec, nullptr));
  assert(enc.open(w, h, 60, 45, direct));
  // 高档、低档以及跨越 5.2 Main 的上限，要求在同一次会话内生效。
  constexpr int rates[] = {45, 15, 30, 96, 8, 45};
  constexpr int n = sizeof(rates) / sizeof(rates[0]);
  std::array<long long, n> bytes{};
  std::array<int, n> counts{};
  uint64_t diff = 0, samples = 0;
  int seen = 0;
  for (int i = 0; i < total; i++) {
    int index = i * n / total;
    if (direct) {
      assert(!frames.begin(f, w, h));
      if (!i) {
        f->linesize[1]--;
        assert(enc.send(f, pkt, 45, false) == AVERROR(EINVAL));
        f->linesize[1]++;
      }
    } else if (!i) {
      f->width = w;
      f->height = h;
      f->format = AV_PIX_FMT_YUV420P;
      assert(!av_frame_get_buffer(f, 64));
    }
    f->pts = i;
    for (int y = 0; y < h; y++) {
      auto row = f->data[0] + y * f->linesize[0];
      for (int x = 0; x < w; x++) {
        const unsigned t =
            (x * 13u + y * 7u + i * 5u) ^ (x * y + (i & 63) * 11u);
        row[x] = uint8_t(40 + ((x + y * 3 + i * 5) & 127) + ((t >> 4) & 31));
      }
    }
    for (int p = 1; p <= 2; p++)
      for (int y = 0; y < h / 2; y++)
        memset(f->data[p] + y * f->linesize[p], p == 1 ? 112 : 150, w / 2);
    const bool request = i == total / 2;
    // 每个预算内交替改变滚动状态，覆盖标记清除、强制 IDR 和参考帧。
    const bool scrolling = (i / 9) % 2 != 0;
    // 覆盖 4K 横竖屏和非整块边界，在切换预算的前一帧收紧 VBV。
    const bool change = i == total / n - 1 || i == total * 2 / n - 1 ||
                        i == total / 2 - 1 || i == total - 2 || request;
    const bool key = !i || request || (change && rates[index] >= 20);
    assert(!enc.send(f, pkt, rates[index], request, scrolling, change));
    assert(pkt->pts == i && pkt->size > 0);
    assert(!!(pkt->flags & AV_PKT_FLAG_KEY) == key);
    if (i % (total / n) >= 8) {
      bytes[index] += pkt->size;
      counts[index]++;
    }
    assert(!avcodec_send_packet(dec, pkt));
    av_packet_unref(pkt);
    assert(!avcodec_receive_frame(dec, decoded));
    assert(decoded->pts == i && decoded->width == w && decoded->height == h);
    assert(decoded->format == AV_PIX_FMT_YUV420P &&
           !decoded->decode_error_flags);
    for (int y = 1; y < h; y += 29)
      for (int x = 1; x < w; x += 37) {
        diff += std::abs(int(f->data[0][y * f->linesize[0] + x]) -
                         int(decoded->data[0][y * decoded->linesize[0] + x]));
        samples++;
      }
    av_frame_unref(decoded);
    seen++;
  }
  assert(seen == total && diff < samples * 35);
  std::array<double, n> mbps{};
  printf("cpu_test %dx%d direct=%d frames=%d mae=%.2f rates=", w, h, direct,
         total, double(diff) / samples);
  for (int i = 0; i < n; i++) {
    mbps[i] = double(bytes[i]) * 8 * 60 / 1.e6 / counts[i];
    printf(" %d/%.2f", rates[i], mbps[i]);
  }
  puts("");
  fflush(stdout);
  if (total >= 240) {
    assert(mbps[0] > mbps[1] * 1.4 && mbps[2] > mbps[1] * 1.15);
    assert(mbps[3] > mbps[4] * 2 && mbps[5] > mbps[4] * 1.5);
  }
  avcodec_free_context(&dec);
  av_frame_free(&f);
  av_frame_free(&decoded);
  av_packet_free(&pkt);
}
// 二值图两侧交换会改变所有像素，却不构成亮度分布的突变；
// 同时用非紧凑布局覆盖切页后的冷却、外部关键帧和连续闪烁。
static void checkCuts() {
  SceneCut cuts;
  constexpr int width = 320, height = 180, stride = 352;
  std::vector<uint8_t> luma(height * stride, 0);
  auto sample = [&](uint8_t left, uint8_t right, bool refresh = false) {
    for (int i = 0; i < height; i++) {
      memset(luma.data() + stride * i, left, width / 2);
      memset(luma.data() + stride * i + width / 2, right, width / 2);
    }
    return cuts.update(luma.data(), stride, width, height, refresh);
  };
  for (int i = 0; i < 26; i++)
    assert(!sample(18, 225));
  assert(!sample(225, 18));
  assert(sample(225, 225));
  for (int i = 0; i < 50; i++)
    assert(!sample(i & 1 ? 225 : 18, i & 1 ? 225 : 18));
  for (int i = 0; i < 24; i++)
    assert(!sample(225, 225));
  assert(!sample(16, 16, true));
  assert(!sample(225, 225));
  for (int i = 0; i < 24; i++)
    assert(!sample(213, 213));
  assert(sample(16, 16));
}

int main() {
  checkCuts();
  check(1298, 766, 72, true);
  check(766, 1298, 72, false);
  check(3840, 2160, 360, true);
  check(2160, 3840, 240, true);
  puts("hevc_cpu ok");
}
