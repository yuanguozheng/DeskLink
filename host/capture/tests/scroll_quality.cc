// Reproducible post-alignment I420 scroll. Compare decoded pixels (including
// the newly exposed band) to the source, not to another compressed stream.
#include <cassert>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <random>
#include <vector>
extern "C" {
#include <libavcodec/avcodec.h>
}
#include "hevc_cpu.h"

struct Quality {
  uint64_t diff = 0, count = 0;
  void add(const uint8_t *a, const uint8_t *b, int w) {
    for (int x = 0; x < w; x++) {
      int delta = int(a[x]) - int(b[x]);
      diff += delta * delta;
    }
    count += w;
  }
  double psnr() const { return 10 * log10(255. * 255. * count / diff); }
};

static void bench(int step, int bands) {
  constexpr int w = 3840, h = 2160, n = 150;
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
  assert(enc.open(w, h, 60, 45, true));
  std::mt19937 random(6);
  const int length = h + n * step;
  std::vector<uint8_t> page(w * length, 235);
  for (int y = 0; y < length - 24; y += 26)
    for (int x = 0; x < w - 200; x += 24) {
      const int c = random() % 100 + 20;
      const int height = 3 + random() % 17, width = 4 + random() % 16;
      for (int i = 0; i < height; ++i)
        memset(page.data() + (y + i) * w + x, c, width);
    }
  Quality full, fresh, chroma;
  double ms = 0;
  long long bytes = 0;
  for (int i = 0; i < n; ++i) {
    assert(!frames.begin(f, w, h));
    f->pts = i;
    for (int y = 0; y < h; ++y) {
      int row = i * step + y;
      for (int t = 0; t < bands; t++) {
        int dx = t * w / bands, ww = w / bands;
        int yy = (row + t * h / bands) % h;
        memcpy(f->data[0] + yy * f->linesize[0] + dx,
               page.data() + row * w + dx, ww);
        if (row % 2 == 0)
          for (int p = 1; p < 3; p++) {
            auto dst = f->data[p] + yy / 2 * f->linesize[p];
            for (int x = dx / 2; x < (dx + ww) / 2; x++)
              dst[x] =
                  128 + (p == 1 ? 1 : -1) * (235 - page[row * w + 2 * x]) / 5;
          }
      }
    }
    auto start = std::chrono::steady_clock::now();
    assert(!enc.send(f, pkt, i < 5 ? 45 : 26, false, i > 1));
    if (i >= 10) {
      ms += std::chrono::duration<double, std::milli>(
                std::chrono::steady_clock::now() - start)
                .count();
      bytes += pkt->size;
    }
    assert(!avcodec_send_packet(dec, pkt));
    av_packet_unref(pkt);
    assert(!avcodec_receive_frame(dec, decoded));
    assert(decoded->pts == i && !decoded->decode_error_flags);
    if (i >= 10)
      for (int y = 0; y < h; ++y) {
        const int row = (i * step + y) % h;
        auto a = f->data[0] + row * f->linesize[0];
        auto b = decoded->data[0] + row * decoded->linesize[0];
        full.add(a, b, w);
        if (y >= h - step)
          for (int t = 0; t < bands; t++) {
            int off = (row + t * h / bands) % h;
            fresh.add(f->data[0] + off * f->linesize[0] + t * w / bands,
                      decoded->data[0] + off * decoded->linesize[0] +
                          t * w / bands,
                      w / bands);
          }
        if (row % 2 == 0)
          for (int p = 1; p < 3; ++p)
            chroma.add(f->data[p] + row / 2 * f->linesize[p],
                       decoded->data[p] + row / 2 * decoded->linesize[p],
                       w / 2);
      }
    av_frame_unref(decoded);
  }
  printf("bands=%d step=%d ms=%.2f mbps=%.2f Y=%.2f newY=%.2f UV=%.2f\n", bands,
         step, ms / (n - 10), bytes * 8. * 60 / 1e6 / (n - 10), full.psnr(),
         fresh.psnr(), chroma.psnr());
  avcodec_free_context(&dec);
  av_frame_free(&f);
  av_frame_free(&decoded);
  av_packet_free(&pkt);
}
int main() {
  for (int bands : {1, 5}) {
    bench(24, bands);
    bench(96, bands);
  }
}
