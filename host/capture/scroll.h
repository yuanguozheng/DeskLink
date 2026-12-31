#pragma once

#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <libyuv/convert.h>
#include <libyuv/convert_from_argb.h>
#include <vector>

// 对矩形内的行做循环置换。已有行在编码器参考帧上的位置尽可能保持
// 不变。每一帧仍包含全部像素，估计错误只会影响压缩率，不依赖前帧还原。
struct RowShift {
  int left = 0, top = 0, right = 0, bottom = 0, shift = 0;
  bool bands = false;

  // 以不重叠的矩形描述源到编码面的映射。所有坐标为偶数，UV 同步移动。
  template <class Copy> void pieces(int w, int h, Copy copy) const {
    if (!shift) {
      copy(0, 0, w, h, 0);
      return;
    }
    if (top)
      copy(0, 0, w, top, 0);
    if (bottom < h)
      copy(0, bottom, w, h, bottom);
    if (left)
      copy(0, top, left, bottom, top);
    if (right < w)
      copy(right, top, w, bottom, top);
    copy(left, top, right, bottom - shift, top + shift);
    copy(left, bottom - shift, right, bottom, top);
  }

  // A newly exposed horizontal row otherwise serializes work on one slice.
  // Stagger five vertical bands by one fifth of the frame height. Compose
  // with the scroll mapping so every Y and UV pixel is still written once.
  template <class Copy> void encoded(int w, int h, Copy copy) const {
    if (!bands) {
      pieces(w, h, copy);
      return;
    }
    pieces(w, h, [&](int x, int y, int right, int end, int dest) {
      for (int i = 0; i < 5; ++i) {
        int l = std::max(x, i * w / 5), r = std::min(right, (i + 1) * w / 5);
        if (r <= l) continue;
        int to = (dest + i * h / 5) % h;
        int stop = std::min(end, y + h - to);
        copy(l, y, r, stop, to);
        if (stop < end) copy(l, stop, r, end, 0);
      }
    });
  }

  // 把置换合并到原本的颜色转换中，不临时复制整幅画面。
  void convert(int w, int h, int part, const uint8_t *rgb, int step,
               uint8_t *yPlane, int yStep, uint8_t *uvPlane, int uvStep,
               uint8_t *vPlane = nullptr, int vStep = 0) const {
    const int y = (h / 2 * part / 8) * 2, end = (h / 2 * (part + 1) / 8) * 2;
    encoded(w, h, [&](int x, int from, int last, int limit, int dst) {
      int start = std::max(from, y), stop = std::min(limit, end);
      if (start >= stop)
        return;
      dst += start - from;
      if (vPlane) {
        libyuv::ARGBToI420(
            rgb + start * step + x * 4, step, yPlane + dst * yStep + x, yStep,
            uvPlane + dst / 2 * uvStep + x / 2, uvStep,
            vPlane + dst / 2 * vStep + x / 2, vStep, last - x, stop - start);
        return;
      }
      libyuv::ARGBToNV12(
          rgb + start * step + x * 4, step, yPlane + dst * yStep + x, yStep,
          uvPlane + dst / 2 * uvStep + x, uvStep, last - x, stop - start);
    });
  }

  // HEVC suffix SEI / user_data_unregistered。五个 14 位无符号数
  // 用高位置一的字节编码，不会产生 Annex B 起始码。绝对坐标不依赖前帧。
  static constexpr int seiSize = 35;
  int suffix(uint8_t (&out)[seiSize]) const {
    if (!shift && !bands)
      return 0;
    constexpr uint8_t header[] = {0, 0, 0, 1, 0x50, 1, 5, 26};
    constexpr char tag[] = "x870-row-shift01";
    static_assert(sizeof(tag) == 17);
    std::memcpy(out, header, 8);
    std::memcpy(out + 8, tag, 16);
    if (bands) out[23] = '2';
    int i = 24;
    for (int n : {left, top, right, bottom, shift}) {
      if (!shift) n = 0;
      out[i++] = 128 | (n >> 7);
      out[i++] = 128 | (n & 127);
    }
    out[i] = 0x80;
    return seiSize;
  }
};

class ScrollAlign {
  static constexpr int columns = 24, bucketCount = 4096, maxMove = 640;
  using Row = std::array<uint32_t, columns>;
  int w, h, phase = 0;
  bool have = false;
  std::vector<Row> prev, next;
  std::vector<int> links;
  RowShift rect, candidate;
  int recent = 0, unstable = 0;
  bool moving = false;

  // 同一行中等距采样的四个点，叠加相邻行信息以排除重复的纯色背景。
  static uint32_t hash(const Row &a, const Row &b, int x) {
    uint32_t v = 0;
    for (int k = 0; k < 4; k++)
      v = (v * 16777619u) ^ a[x + k];
    return (v * 16777619u) ^ b[x] ^ (b[x + 2] * 2654435761u);
  }

  // 第一次发现滚动区域时才保存稀疏横线，下一次命中后用来细化左右边界。
  // 原有 24 列用于逐帧投票，4K 横屏上每列相隔 160 像素，会漏掉行首文字。
  static constexpr int lineCount = 120, sampleStep = 4, candidateLife = 5;
  std::vector<uint32_t> lines;
  static uint32_t pixel(const uint8_t *row, int x) {
    uint32_t p;
    std::memcpy(&p, row + x * 4, sizeof(p));
    return p & 0xffffff;
  }
  void sampleEdges(const uint8_t *pixels, int stride) {
    const int n = w / sampleStep;
    lines.resize(n * lineCount);
    for (int k = 0; k < lineCount; k++) {
      const uint8_t *row = pixels + (k * h / lineCount) * stride;
      for (int x = 0; x < n; x++)
        lines[k * n + x] = pixel(row, x * sampleStep);
    }
  }
  void refineEdges(RowShift &area, int dy, const uint8_t *pixels,
                   int stride) const {
    // 位移由相邻两帧计算，中间有静止或未识别的帧时保留原估计。
    if (recent != candidateLife - 1 || lines.empty())
      return;
    struct Score {
      int hit = 0, miss = 0;
    };
    const int n = w / sampleStep;
    std::vector<Score> counts(n);
    for (int k = 0; k < lineCount; k++) {
      int y = k * h / lineCount;
      if (y < area.top || y >= area.bottom || y - dy < area.top ||
          y - dy >= area.bottom)
        continue;
      const auto *same = pixels + y * stride;
      const auto *moved = pixels + (y - dy) * stride;
      for (int x = 0; x < n; x++) {
        uint32_t before = lines[k * n + x];
        if (before != pixel(moved, x * sampleStep))
          ++counts[x].miss;
        else if (before != pixel(same, x * sampleStep))
          ++counts[x].hit;
      }
    }
    // 只在粗略边界附近向外补齐，限制独立面板、光标和工具栏的影响。
    int limit = (w + columns - 1) / columns;
    int left = area.left, right = area.right;
    for (int x = 0; x < n; x++) {
      auto s = counts[x];
      if (s.hit < 3 || s.hit < s.miss)
        continue;
      int col = x * sampleStep;
      if (col >= area.left - limit && col < area.right + limit) {
        left = std::min(left, col & ~15);
        right = std::max(right, std::min(w, (col + 16) & ~15));
      }
    }
    area.left = left;
    area.right = right;
  }

  int motion() {
    std::array<int, maxMove * 2 + 1> votes{};
    std::array<int, bucketCount> head;
    for (int x = 0; x < columns; x += 4) {
      head.fill(-1);
      for (int y = h - 4; y >= 0; y--) {
        if (!std::memcmp(&prev[y][x], &prev[y + 3][x], 16))
          continue;
        auto &slot = head[hash(prev[y], prev[y + 3], x) & (bucketCount - 1)];
        links[y] = slot;
        slot = y;
      }
      for (int y = 0; y < h - 3; y += 3) {
        if (!std::memcmp(&next[y][x], &prev[y][x], 16) ||
            !std::memcmp(&next[y][x], &next[y + 3][x], 16))
          continue;
        int z = head[hash(next[y], next[y + 3], x) & (bucketCount - 1)];
        for (int n = 0; z >= 0 && n < 24; n++, z = links[z]) {
          int dy = z - y;
          if (dy > maxMove)
            break;
          if (dy >= -maxMove && !std::memcmp(&prev[z][x], &next[y][x], 16) &&
              !std::memcmp(&prev[z + 3][x], &next[y + 3][x], 16))
            ++votes[dy + maxMove];
        }
      }
    }
    int best = 0;
    for (int i = 1; i <= maxMove; ++i)
      for (int dy : {i, -i})
        if (votes[dy + maxMove] > votes[best + maxMove])
          best = dy;
    return votes[best + maxMove] >= 12 ? best : 0;
  }

  bool region(int dy, RowShift &r) {
    std::array<int, columns> good{}, bad{};
    int start = std::max(0, -dy), end = h - std::max(0, dy);
    for (int y = start; y < end; y += 2) {
      for (int x = 0; x < columns; x++) {
        if (next[y][x] == prev[y + dy][x])
          good[x] += next[y][x] != prev[y][x];
        else
          ++bad[x];
      }
    }
    int l = columns, right = 0, count = 0;
    for (int x = 0; x < columns; x++) {
      if (good[x] < h / 70 || good[x] < bad[x] * 2)
        continue;
      l = std::min(l, x);
      right = x + 1;
      count++;
    }
    if (count < 5 || count * 2 < right - l)
      return false;
    int top = h, bottom = 0, total = 0;
    for (int y = start; y < end; y += 2) {
      int matches = 0, miss = 0;
      for (int x = l; x < right; x++) {
        if (next[y][x] == prev[y + dy][x])
          matches += next[y][x] != prev[y][x];
        else
          ++miss;
      }
      if (matches < 2 || miss > matches)
        continue;
      top = std::min(top, y);
      // bottom 是开区间端点。按检测到的最后一行加一，奇数位移时不会再多卷入一整块。
      bottom = y + 1;
      total += matches;
    }
    if (total < h / 4 || bottom - top < h / 4)
      return false;
    // 拖动并缩放窗口时，重复的卡片底色也会给出很强的垂直位移。
    // 只核对正文内部、相邻采样列颜色不同的位置，避免工具栏和纯色区域投票。
    // 错开的边缘很多时停止推进位移，二次确认再释放原区域，防止来回跳变。
    int alignedEdges = 0, missedEdges = 0;
    for (int y = top; y < bottom; y += 2) {
      const auto &before = prev[y + dy];
      for (int x = std::max(1, l); x < right; ++x) {
        if (before[x] == before[x - 1])
          continue;
        if (next[y][x] != before[x])
          ++missedEdges;
        else if (next[y][x] != prev[y][x])
          ++alignedEdges;
      }
    }
    if (missedEdges >= 64 && alignedEdges < 2 * missedEdges) {
      if (unstable > 0) {
        rect = candidate = {};
        phase = recent = 0;
      }
      unstable = 2;
      return false;
    }
    // 横向运动换向时可能恰好出现一两帧垂直对齐，不要立刻重新启用。
    if (unstable > 0) {
      --unstable;
      return false;
    }
    // 位置投票只包含新旧帧的重叠部分，补回本帧新出现的行。
    top = std::max(0, top + std::min(dy, 0));
    bottom = std::min(h, bottom + std::max(dy, 0));
    int left = (w * l / columns) & ~15;
    int last = std::min(w, ((w * right / columns) + 15) & ~15);
    // 只补齐到 8 行，避免将紧邻正文的固定工具栏反复卷入滚动区域。
    r = {left, top & ~7, last, std::min(h, (bottom + 7) & ~7), 0};
    return true;
  }

public:
  ScrollAlign(int width, int height)
      : w(width), h(height), prev(h), next(h), links(h) {}

  bool scrolling() const { return moving; }

  RowShift update(const uint8_t *data, int stride, bool parallel = false) {
    moving = false;
    int changed = 0;
    // 与颜色转换复用同一组工作线程。每行只由一个线程填入，计数按
    // 整数求和，后续位移和边界判定仍按原始行序执行。
#pragma omp parallel for if(parallel) schedule(static) reduction(+:changed) num_threads(8)
    for (int y = 0; y < h; y++) {
      auto row = data + y * stride;
      for (int x = 0; x < columns; x++) {
        int col = w * (2 * x + 1) / (2 * columns);
        next[y][x] = pixel(row, col);
        changed += next[y][x] != prev[y][x];
      }
    }
    if (recent > 0)
      --recent;
    if (have && changed >= h / 4) {
      int dy = motion();
      RowShift area;
      if (dy && region(dy, area)) {
        // 滚动时锁定区域，避免工具栏闪动、光标移动导致每帧更换边界。
        auto overlaps = [&](RowShift old) {
          int width =
              std::min(area.right, old.right) - std::max(area.left, old.left);
          int height =
              std::min(area.bottom, old.bottom) - std::max(area.top, old.top);
          // 全屏切换到窄面板时不能沿用原区域，否则静止侧栏也会参与置换。
          return 3 * width >= 2 * std::max(area.right - area.left,
                                           old.right - old.left) &&
                 3 * height >=
                     2 * std::max(area.bottom - area.top, old.bottom - old.top);
        };
        if (!overlaps(rect)) {
          // 连续两次看到一致的移动区域才启用，过滤视频与闪动的单次误判。
          if (!recent || !overlaps(candidate)) {
            sampleEdges(data, stride);
            candidate = area;
            recent = candidateLife;
            prev.swap(next);
            return rect;
          }
          refineEdges(area, dy, data, stride);
          recent = 0;
          rect = area;
          phase = 0;
        }
        const int rows = rect.bottom - rect.top;
        phase = ((phase + dy) % rows + rows) % rows;
        rect.shift = phase & ~1;
        // 只对大范围、持续的滚动收紧码控，避免小控件或光标改变整屏画质。
        moving =
            (std::abs(dy) >= 8 &&
             (area.right - area.left) * (area.bottom - area.top) >= w * h / 3);
      } else if (rect.shift && changed > columns * h / 2) {
        // 大面积换景时直接释放旧区域，播放视频时不持续占用还原资源。
        rect = candidate = {};
        unstable = recent = phase = 0;
      }
    }
    prev.swap(next);
    have = true;
    return rect;
  }
};

// 先确认有连续运动再利用重复内容收紧目标。浏览器插入的重复帧以及
// 滚动换向时的短暂停顿不应反复重置编码码率。静止或换景后恢复原预算。
class ScrollBudget {
  int confidence = 0, quiet = 0, previous = 0;

public:
  bool active = false;
  int target(int budget, bool moving) {
    if (moving) {
      quiet = 0;
      confidence = std::min(confidence + 2, 8);
      if (confidence == 8)
        active = true;
    } else {
      confidence = std::max(0, confidence - 1);
      if (++quiet >= 15) {
        active = false;
        quiet = 15;
      }
    }
    // Ease content-driven changes over several frames. A network cut
    // still takes effect immediately and always bounds the result.
    const int goal = active ? std::min(budget, std::max(24, (budget * 78 + 50) / 100)) : budget;
    const int step = std::max(1, budget / 16);
    if (!previous)
      previous = budget;
    previous = std::min(budget, std::clamp(goal, previous - step, previous + step));
    return previous;
  }
};
