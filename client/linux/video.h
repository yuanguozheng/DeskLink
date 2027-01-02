#pragma once
#include <array>
#include <cstdint>
#include <memory>
extern "C" {
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
}

struct FrameDelete {
  void operator()(AVFrame *p) const { av_frame_free(&p); }
};
using Frame = std::unique_ptr<AVFrame, FrameDelete>;
struct Picture {
  Frame frame;
  int bytes = 0;
  bool hevc = false;
  int64_t received = 0;
  std::array<int, 6> rows{}; // left, top, right, bottom, vertical offset, split
                             // into five bands
};
class Decoder {
  AVCodecContext *ctx = nullptr;
  AVBufferRef *device = nullptr;
  bool software = false, logged = false;
  bool open(bool hevc, bool hw);
  Frame submit(const uint8_t *data, int len);

public:
  ~Decoder();
  Frame decode(const uint8_t *data, int len, int w, int h, bool hevc, bool key,
               bool reset, bool preferSlices = false);
};

// Lives on the UI thread. Texture imports must outlive the GPU draw reading
// them.
class Renderer {
  unsigned program = 0, vao = 0, tex[3] = {}, imported[2] = {};
  int width = 0, height = 0, format = -1;
  bool direct = false, logged = false, modifiers = false;
  // Keep VA surfaces out of the decoder pool until GPU sampling is complete.
  struct Use {
    Frame frame;
    struct __GLsync *fence = nullptr;
  };
  std::array<Use, 3> uses;
  unsigned slot = 0;
  struct Probe {
    unsigned buffer = 0;
    struct __GLsync *fence = nullptr;
    uint64_t serial = 0;
    int width = 0;
    int64_t at = 0, wall = 0, received = 0;
  };
  std::array<Probe, 4> probes;
  unsigned probeSlot = 0, probeMissed = 0;
  uint64_t probeSerial = 0;
  int drawnProbe = -1, lastMarker = -1;
  void pollProbes();
  void probeDraw(int, int, int, int, int, int);
  void retire(Use &);
  bool import(AVFrame *);
  bool upload(AVFrame *);

public:
  // Call on the GL thread, before starting a new decode session.
  static bool preferSlices();
  void swapped(int64_t received);
  bool init();
  bool draw(const Picture &, int x, int y, int w, int h);
  void release();
};
