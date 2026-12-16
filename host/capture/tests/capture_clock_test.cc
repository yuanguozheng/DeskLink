#include "capture_clock.h"
#include <cassert>
#include <cstdio>

using namespace std::chrono;
using Time = CaptureClock::Time;

static void simulate(int fps, int updateUs, bool busy, bool narrow) {
  const auto tick = nanoseconds(1000000000 / fps);
  const auto update = microseconds(updateUs);
  const auto zero = Time{} + seconds(1);
  CaptureClock c(fps, true, narrow);
  auto first = c.window(zero);
  assert(first.early == zero && first.due == zero);
  c.advance(zero);
  Time last = zero, event = zero;
  for (int i = 1; i <= fps * 120; ++i) {
    const auto w = c.window(last);
    assert(w.early <= w.due);
    assert(w.early - last >= tick * 55 / 100);
    assert(w.due - last <= tick * 120 / 100);
    // 0 表示没收到任何通知。事件可能积压、缺失或快于目标帧率。
    auto begin = updateUs ? std::clamp(event, w.early, w.due) : w.due;
    if (updateUs)
      while (event <= begin)
        event += update;
    auto ideal = zero + i * tick;
    assert(begin >= ideal - 2 * tick && begin <= ideal + tick);
    if (narrow && !busy) assert(begin >= ideal - tick / 5);
    if (!updateUs)
      assert(begin == ideal);
    c.advance(begin);
    c.finish(busy && i % 3 == 0 ? 60000 : 4000);
    last = begin;
  }
  const auto after = last + milliseconds(350);
  c.advance(after);
  assert(c.window(after).early >= after + tick * 55 / 100);
}
int main() {
  const auto t0 = Time{} + seconds(1);
  CaptureClock c(60, false);
  assert(c.leadPercent() == 0);
  CaptureClock narrow(60, true, true);
  assert(narrow.leadPercent() == 20);
  for (int i = 0; i < 18; ++i)
    narrow.finish(20000);
  assert(narrow.leadPercent() == 122);
  CaptureClock active(60, true);
  assert(active.leadPercent() == 135);
  for (int i = 0; i < 18; ++i)
    active.finish(20000);
  assert(active.leadPercent() == 122);
  c.advance(t0);
  auto w = c.window(t0);
  assert(w.early == t0 + nanoseconds(1000000000 / 60) && w.early == w.due);
  for (int fps : {20, 30, 60})
    for (int period :
         {0, 4000, 8333, 11111, 16666, 16667, 16900, 33333, 2000000})
      for (bool busy : {false, true})
        for (bool narrow : {false, true})
          simulate(fps, period, busy, narrow);
  puts("capture_clock ok");
}
