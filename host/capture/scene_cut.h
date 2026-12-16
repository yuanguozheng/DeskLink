#pragma once
#include <array>
#include <cstdint>
#include <cstdlib>

// 只看即将编码的亮度平面。置换滚动行、丢弃过期采样后，比较对象仍然
// 是上一张已提交的画面。采样和直方图均为定长，跨帧不借用输入表面。
class SceneCut {
  static constexpr int columns = 64, rows = 36, points = columns * rows;
  std::array<uint8_t, points> previous{};
  std::array<int, 16> histogram{};
  bool ready = false;
  int cooldown = 0;

public:
  bool update(const uint8_t *luma, int stride, int width, int height,
              bool refresh) {
    int delta = 0, distance = 0;
    std::array<int, 16> bins{};
    for (int y = 0; y < rows; y++) {
      const auto row = luma + stride * ((2 * y + 1) * height / (2 * rows));
      for (int x = 0; x < columns; x++) {
        const uint8_t value = row[(2 * x + 1) * width / (2 * columns)];
        auto &last = previous[y * columns + x];
        delta += std::abs(value - last);
        last = value;
        bins[value >> 4]++;
      }
    }
    for (int i = 0; i < 16; i++)
      distance += std::abs(bins[i] - histogram[i]);
    histogram = bins;

    // 快速滚动也会大幅改变同一位置的像素。还要求至少四分之一的
    // 采样点落入另一亮度区间，直方图差的绝对值之和计入了出、入两侧。
    const bool different = delta >= 42 * points && distance >= points / 2;
    const bool cut = ready && !refresh && !cooldown && different;
    // 连续闪烁时延长冷却期。外部请求的恢复帧始终交给调用方处理。
    if (!ready || refresh || different)
      cooldown = 24;
    else if (cooldown)
      --cooldown;
    ready = true;
    return cut;
  }
};
