// Offscreen test. No X server, user session, SSH or capture permissions.
#include "video.h"
#include "slices.h"
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GL/gl.h>
#include <algorithm>
#include <cassert>
#include <chrono>
#include <fstream>
#include <vector>
using Clock = std::chrono::steady_clock;

static std::vector<uint32_t> pixels() {
  std::vector<uint32_t> p(3840 * 2160);
  glReadPixels(0, 0, 3840, 2160, GL_RGBA, GL_UNSIGNED_BYTE, p.data());
  assert(glGetError() == GL_NO_ERROR);
  return p;
}
static void check(Renderer &r, Picture &f) {
  auto original = pixels();
  assert(*std::min_element(original.begin(), original.end()) !=
         *std::max_element(original.begin(), original.end()));
  f.rows = {40, 120, 3800, 2000, 316, 1};
  assert(r.draw(f, 0, 0, 3840, 2160));
  auto restored = pixels();
  int maxError = 0;
  for (int y = 0; y < 2160; y++) {
    for (int x = 0; x < 3840; x++) {
      int row = x >= 40 && x < 3800 && y >= 120 && y < 2000
                    ? 120 + (y - 120 + 316) % 1880
                    : y;
      row = (row + (x / 768) * 432) % 2160;
      auto a = original[(2159 - row) * 3840 + x],
           b = restored[(2159 - y) * 3840 + x];
      for (int i = 0; i < 24; i += 8)
        maxError = std::max(
            maxError, std::abs(int((a >> i) & 255) - int((b >> i) & 255)));
    }
  }
  std::fprintf(stderr, "scroll restore max_channel_error=%d\n", maxError);
  assert(maxError <= 2);
}
int main(int argc, char **argv) {
  assert(argc == 2);
  std::vector<uint8_t> idr = {0, 0, 1, 0x67, 0, 0, 1, 0x41,
                              0, 0, 3, 1, 0x65};
  for (unsigned i = 0; i < 8; ++i) {
    assert(!parallelIdr(idr.data(), idr.size()));
    if (i % 2)
      idr.push_back(0);
    idr.insert(idr.end(), {0, 0, 1, 0x65, 0x80});
  }
  assert(parallelIdr(idr.data(), idr.size()));
  assert(!parallelIdr(idr.data(), idr.size() - 2));
  auto d = eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA,
                                 EGL_DEFAULT_DISPLAY, nullptr);
  assert(eglInitialize(d, nullptr, nullptr));
  assert(eglBindAPI(EGL_OPENGL_API));
  EGLint a[] = {EGL_SURFACE_TYPE,
                EGL_PBUFFER_BIT,
                EGL_RENDERABLE_TYPE,
                EGL_OPENGL_BIT,
                EGL_RED_SIZE,
                8,
                EGL_GREEN_SIZE,
                8,
                EGL_BLUE_SIZE,
                8,
                EGL_NONE};
  EGLConfig cfg;
  int n;
  assert(eglChooseConfig(d, a, &cfg, 1, &n) && n);
  EGLint b[] = {EGL_WIDTH, 3840, EGL_HEIGHT, 2160, EGL_NONE};
  auto p = eglCreatePbufferSurface(d, cfg, b);
  auto ctx = eglCreateContext(d, cfg, EGL_NO_CONTEXT, nullptr);
  assert(eglMakeCurrent(d, p, p, ctx));
  Renderer r;
  assert(r.init());
  Decoder dec;
  std::ifstream src(argv[1], std::ios::binary);
  std::vector<uint8_t> data((std::istreambuf_iterator<char>(src)), {});
  std::vector<size_t> starts;
  for (size_t i = 0; i + 5 < data.size(); i++)
    if (!data[i] && !data[i + 1] && !data[i + 2] && data[i + 3] == 1 &&
        data[i + 4] == 70)
      starts.push_back(i);
  assert(starts.size() == 120);
  starts.push_back(data.size());
  std::vector<double> times;
  double total = 0;
  for (size_t i = 0; i + 1 < starts.size(); i++) {
    std::vector<uint8_t> s(data.begin() + starts[i],
                           data.begin() + starts[i + 1]);
    int len = s.size();
    s.resize(len + 64);
    auto t = Clock::now();
    Picture f{dec.decode(s.data(), len, 3840, 2160, true, i % 30 == 0, i == 0,
                         Renderer::preferSlices())};
    assert(f.frame);
    assert(r.draw(f, 0, 0, 3840, 2160));
    // Fence each sample only for this benchmark. The live viewer stays
    // asynchronous.
    glFinish();
    double ms =
        std::chrono::duration<double, std::milli>(Clock::now() - t).count();
    if (i == 0)
      check(r, f);
    else {
      times.push_back(ms);
      total += ms;
    }
  }
  std::sort(times.begin(), times.end());
  std::fprintf(
      stderr,
      "4K HEVC n=%zu mean=%.2f p50=%.2f p99=%.2f max=%.2f ms over_16.67=%zu\n",
      times.size(), total / times.size(), times[59], times[117], times.back(),
      size_t(std::count_if(times.begin(), times.end(),
                           [](double ms) { return ms > 1000. / 60; })));
  r.release();
}
