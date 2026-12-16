#include "hevc_payload.h"
#include <cassert>
#include <vector>

int main() {
  // 覆盖三、四字节起始码，保留图像单元、SEI、截断和非填充负载。
  std::vector<uint8_t> unit{0, 0, 0, 1, 2, 1, 0x36, 0x80};
  auto check = [&](std::vector<uint8_t> tail, bool filler) {
    auto b = unit;
    b.insert(b.end(), tail.begin(), tail.end());
    assert(hevcPayloadSize(b.data(), b.size()) == int(filler ? unit.size() : b.size()));
  };
  check({}, false);
  check({0, 0, 1, 0x4c, 1}, true);
  check({0, 0, 0, 1, 0x4c, 1}, true);
  check({0, 0, 1, 0x02, 1}, false);
  check({0, 0, 1, 0x4c, 2}, false);
  check({0, 0, 1, 0x4c, 1, 0xff, 0xff, 0x80}, true);
  check({0, 0, 0, 1, 0x4c, 1, 0x80}, true);
  check({0, 0, 1, 0x4e, 1, 0xff, 0x80}, false);
  check({0, 0, 1, 0x4c, 1, 0xfe, 0x80}, false);
  check({0, 0, 1, 0x4c, 1, 0xff}, false);
  check({0, 0, 3, 1, 0x4c, 1, 0xff, 0x80}, false);
  for (int n = 0; n <= int(unit.size()); n++)
    assert(hevcPayloadSize(unit.data(), n) == n);
  std::vector<uint8_t> large(300000, 0xff);
  large.back() = 0x80;
  assert(hevcPayloadSize(large.data(), large.size()) == int(large.size()));

  PayloadBudget limiter;
  limiter.reset(45);
  auto second = [&](int bytes, int expected) {
    for (int i = 0; i < 59; ++i) assert(!limiter.sample(bytes, 60, 45));
    assert(limiter.sample(bytes, 60, 45) == expected);
  };
  second(115000, 0);
  second(120000, 44);
  second(115000, 0);
  second(93000, 0);
  second(60000, 45);
  limiter.reset(5);
  for (int i = 0; i < 60; ++i) assert(!limiter.sample(15000, 60, 5));
}
