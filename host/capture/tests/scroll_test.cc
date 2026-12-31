#include "scroll.h"
#include <cassert>
#include <cstdio>

// 在带行尾填充的真实像素布局上，验证生产转换函数写入的每个 Y、UV
// 字节，包含横屏、竖屏、非整块边界、最后两行以及矩形外的像素。
static void pixels(int w, int h) {
  const int step = w * 4 + 32, stride = w + 64;
  std::vector<uint8_t> argb(step * h), ref(stride * h * 3 / 2), dst(ref.size());
  const int chroma = stride / 2 + 32;
  std::vector<uint8_t> luma(stride * h), u(chroma * h / 2), v(u.size());
  uint32_t seed = 45;
  for (auto &b : argb) {
    seed = 1664525 * seed + 1013904223;
    b = seed >> 24;
  }
  assert(!libyuv::ARGBToNV12(argb.data(), step, ref.data(), stride,
                             ref.data() + h * stride, stride, w, h));
  for (auto s :
       {RowShift{}, RowShift{0, 0, w, h, 2}, RowShift{0, 0, w, h, h - 2},
        RowShift{50, 62, w - 42, h - 36, 328},
        RowShift{0, 128, w - 200, h, 444}, RowShift{32, 62, w, 66, 2},
        RowShift{0, 0, 0, 0, 0, true}, RowShift{50, 62, w-42, h-36, 328, true}}) {
    if (s.bands && (w % 10 || h % 10)) continue;
    std::fill(dst.begin(), dst.end(), 0xdd);
    std::fill(luma.begin(), luma.end(), 0xdd);
    std::fill(u.begin(), u.end(), 0xdd);
    std::fill(v.begin(), v.end(), 0xdd);
#pragma omp parallel for num_threads(8)
    for (int i = 0; i < 8; i++) {
      s.convert(w, h, i, argb.data(), step, dst.data(), stride,
                dst.data() + h * stride, stride);
      s.convert(w, h, i, argb.data(), step, luma.data(), stride, u.data(),
                chroma, v.data(), chroma);
    }
    assert(!std::memcmp(luma.data(), dst.data(), luma.size()));
    for (int y = 0; y < h / 2; y++) {
      for (int x = 0; x < chroma; ++x) {
        const int pos = (h + y) * stride + 2 * x;
        assert(u[y * chroma + x] == (x < w / 2 ? dst[pos] : 0xdd));
        assert(v[y * chroma + x] == (x < w / 2 ? dst[pos + 1] : 0xdd));
      }
    }
    for (int plane = 0; plane < 2; plane++) {
      int offset = plane * h * stride;
      for (int y = 0; y < h >> plane; y++) {
        int z = y;
        if (s.shift && y >= s.top >> plane && y < s.bottom >> plane) {
          z += s.shift >> plane;
          if (z >= s.bottom >> plane)
            z -= (s.bottom - s.top) >> plane;
        }
        for (int x = 0; x < w; x++) {
          int t = x >= s.left && x < s.right ? z : y;
          if (s.bands) t = (t + (x/(w/5)) * ((h >> plane) / 5)) % (h >> plane);
          assert(dst[offset + t * stride + x] == ref[offset + y * stride + x]);
        }
        for (int x = w; x < stride; x++)
          assert(dst[offset + y * stride + x] == 0xdd);
      }
    }
  }
}
static void detector() {
  constexpr int w = 960, h = 640;
  std::vector<uint32_t> pixels(w * h);
  ScrollAlign align(w, h), workers(w, h), mixed(w, h);
  int samples = 0;
  auto update = [&](int scroll, int left, int right) {
    for (int y = 0; y < h; y++) {
      for (int x = 0; x < w; x++) {
        uint32_t row = y + (x >= left && x < right ? scroll : 0);
        pixels[y * w + x] = (row * 675317u + x * 975671u) ^ (row * row * 559u);
      }
    }
    auto *data = reinterpret_cast<const uint8_t *>(pixels.data());
    auto ref = align.update(data, w * 4);
    auto compare = [&](ScrollAlign &other, bool parallel) {
      auto r = other.update(data, w * 4, parallel);
      assert(r.left == ref.left && r.top == ref.top && r.right == ref.right &&
             r.bottom == ref.bottom && r.shift == ref.shift &&
             align.scrolling() == other.scrolling());
    };
    compare(workers, true);
    compare(mixed, samples++ < 3);
    return ref;
  };
  assert(!update(0, 0, w).shift);
  assert(!update(65, 0, w).shift);
  auto a = update(130, 0, w);
  assert(a.left == 0 && a.right == w && a.top == 0 && a.bottom == h &&
         a.shift == 64);
  assert(update(130, 0, w).shift == 64);
  assert(update(65, 0, w).shift == 0);
  for (int i = 0; i < 6; i++)
    a = update(75 + i * 23, 240, 720);
  assert(a.left >= 200 && a.right <= 760 && a.shift && !(a.shift & 1));
  auto b = update(75 + 5 * 23, 240, 720);
  assert(a.shift == b.shift);
}
// 正文从两列采样点之间开始，边界内有细字，固定栏内容不能跟随滚动。
static void edges(int dy, bool pause) {
  const int w = 1920, h = 960, left = 146, right = w - 146, top = 88,
            bottom = h - 48;
  ScrollAlign align(w, h);
  std::vector<uint32_t> frame(w * h);
  auto step = [&](int offset) {
    for (int y = 0; y < h; y++)
      for (int x = 0; x < w; x++) {
        bool moving = x >= left && x < right && y >= top && y < bottom;
        uint32_t row = y + (moving ? offset : 0);
        frame[y * w + x] = (row * 91763u + x * 217987u) ^ (row * row * 1587u);
      }
    return align.update(reinterpret_cast<const uint8_t *>(frame.data()), 4 * w);
  };
  assert(!step(0).shift);
  assert(!step(dy).shift);
  if (pause)
    assert(!step(dy).shift);
  auto r = step(dy * 2);
  assert(r.shift && !(r.shift & 1));
  assert(r.top == top && r.bottom == bottom);
  if (!pause) {
    assert(r.left <= left && r.right >= right);
    assert(left - r.left < 16 && r.right - right < 16);
  } else {
    // 位移不对应上次候选帧时，使用逐帧识别出的安全范围。
    assert(r.left == 160 && r.right == w - 160);
  }
  for (int i = 3; i <= 8; ++i) {
    auto next = step(i * dy);
    assert(next.left == r.left && next.right == r.right);
  }
}

// 横向拖动时大块底纹仍可纵向对齐，文字边缘却已经错位。
// 验证拒绝误判，以及由拖动切回正常滚动、再开始拖动的状态流转。
static void mixedMotion() {
  constexpr int w = 1920, h = 960;
  ScrollAlign align(w, h);
  std::vector<uint32_t> image(w * h);
  auto frame = [&](int n, int dx) {
    for (int y = 0; y < h; y++) {
      int z = y + n * 32;
      for (int x = 0; x < w; ++x) {
        unsigned v = z % 96 < 14 ? 0xcccccc : 0xffffff;
        // 每四个采样列中有一列包含随横向位置变化的文字纹理。
        if ((x / 80) % 4 == 1 && z % 96 >= 20 && z % 96 < 76)
          v = (z * 733u + x * 721u + dx * 59723u) & 0xffffff;
        image[y * w + x] = v;
      }
    }
    return align.update(reinterpret_cast<const uint8_t *>(image.data()), w * 4);
  };
  for (int i = 0; i < 20; i++)
    assert(!frame(i, i / 2).shift);
  RowShift r;
  for (int i = 20; i < 29; i++)
    r = frame(i, 10);
  assert(r.shift && align.scrolling());
  for (int i = 29; i < 40; i++)
    r = frame(i, i);
  assert(!r.shift && !align.scrolling());
}

int main() {
  mixedMotion();
  uint8_t meta[RowShift::seiSize]{};
  assert(RowShift{}.suffix(meta) == 0);
  RowShift s{160, 64, 3680, 2048, 320};
  const uint8_t coords[] = {0x81, 0xa0, 0x80, 0xc0, 0x9c, 0xe0,
                            0x90, 0x80, 0x82, 0xc0, 0x80};
  assert(s.suffix(meta) == 35);
  assert(std::memcmp(meta, "\0\0\0\1\x50\1\5\x1ax870-row-shift01", 24) == 0);
  assert(std::memcmp(meta + 24, coords, 11) == 0);
  s.bands = true;
  assert(s.suffix(meta) == 35 && meta[23] == '2');
  assert(std::memcmp(meta + 24, coords, 11) == 0);
  s.shift = 0;
  assert(s.suffix(meta) == 35);
  for (int i = 24; i < 35; ++i) assert(meta[i] == 128);
  pixels(3840, 2160);
  pixels(2160, 3840);
  pixels(1298, 766);
  detector();
  for (int dy : {48, -44, 65, -53}) {
    edges(dy, false);
    edges(dy, true);
  }
  ScrollBudget control;
  for (int n = 0; n < 3; n++)
    assert(control.target(45, true) == 45);
  for (int expected : {43, 41, 39, 37, 35, 35})
    assert(control.target(45, true) == expected);
  for (int n = 0; n < 14; n++)
    assert(control.target(45, false) == 35);
  for (int expected : {37, 39, 41, 43, 45})
    assert(control.target(45, false) == expected);
  assert(control.target(16, true) == 16);
  for (int budget = 5; budget < 100; budget++) {
    for (int n = 0; n < 7; n++) {
      auto r = control.target(budget, true);
      assert(r <= budget && r >= 5);
    }
  }
  puts("scroll I420, NV12, detection, SEI ok");
}
