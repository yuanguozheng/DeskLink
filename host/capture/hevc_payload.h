#pragma once
#include <cstdint>

// Radeon 的 CBR 输出可能在最后一个图像单元之后追加 HEVC filler_data。
// 只识别末尾的 Annex B 单层填充单元，保留参数集、SEI 和所有图像数据。
// 仅检查尾部，普通帧无须扫描整段码流。
static int hevcPayloadSize(const uint8_t *data, int size) {
  if (size < 11) return size;
  int i = size;
  // 本机 CBR 在剩余额度刚好够头部时会输出仅有 4c 01 的空填充。
  // 若保留它，RTP 会将其作为两字节末包，接收端将整帧视为损坏。
  if (data[i - 1] == 0x80) {
    --i;
    while (i > 0 && data[i - 1] == 0xff) --i;
  }
  if (i < 6 || data[i - 2] != 0x4c || data[i - 1] != 1 ||
      data[i - 3] != 1 || data[i - 4] != 0 || data[i - 5] != 0)
    return size;
  int end = i - 5;
  if (data[end - 1] == 0) --end;
  return end >= 6 ? end : size;
}

// 本机高运动素材在 CBR 下有持续超调。统计去除填充后的完整一秒，
// 略收紧目标并保留画质余量，避免用单个大帧反复重置硬件码控。
struct PayloadBudget {
  int target = 0;
  int frames = 0;
  int64_t bytes = 0;

  void reset(int rate) {
    target = rate;
    frames = 0;
    bytes = 0;
  }
  int sample(int size, int fps, int budget) {
    bytes += size;
    if (++frames < fps) return 0;
    const int64_t bits = bytes * 8;
    frames = 0;
    bytes = 0;
    int next = target;
    if (bits > budget * 1250000LL)
      next = (budget * 97 + 99) / 100;
    else if (bits < budget * 850000LL)
      next = budget;
    if (target == next) return 0;
    target = next;
    return next;
  }
};
