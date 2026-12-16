#pragma once
#include <algorithm>
#include <chrono>
#include <poll.h>
#include <thread>

// 时钟只决定读屏时刻，事件的消费和清除仍由采集线程的 DesktopDamage 完成。
// 不依赖显示器刷新率，缺失通知、连续静止时也会按固定时间轴唤醒。
class CaptureClock {
public:
  using Timer = std::chrono::steady_clock;
  using Time = Timer::time_point;
  using Duration = Timer::duration;
  struct Window {
    Time early, due;
  };

private:
  const Duration tick;
  const bool follow;
  Time next{}, last{};
  int lead, samples = 0, slow = 0;
  int64_t total = 0;

public:
  CaptureClock(int fps, bool events, bool narrow = false)
      : tick(std::chrono::nanoseconds(1000000000 / fps)), follow(events),
        lead(narrow ? 20 : 135) {}

  int leadPercent() const { return follow ? lead : 0; }

  // 仅允许在受限的提前量内跟随 XDamage，避免高刷新率或事件堆积引发挤帧。
  Window window(Time now) const {
    if (last == Time{})
      return {now, now};
    if (!follow)
      return {next, next};
    const auto early =
        std::max(next - tick * lead / 100, last + tick * 55 / 100);
    const auto due = std::min(next, last + tick * 120 / 100);
    return {early, std::max(early, due)};
  }

  void advance(Time begin) {
    if (last == Time{})
      next = begin;
    last = begin;
    next += tick;
    // 不把每次唤醒的误差加到下一帧。超过一帧的阻塞后重新锚定。
    if (next < begin)
      next = begin + tick;
  }

  // XShm 反复撞上合成器繁忙时段时，每 18 次实际读屏移动约 1/8 帧，
  // 只改变提前开始等通知的时刻。截止时刻保持不变，连续静止时不会降帧。
  void finish(int readUs) {
    if (!follow || readUs <= 50)
      return;
    const int interval =
        std::chrono::duration_cast<std::chrono::microseconds>(tick).count();
    total += std::min(readUs, 2 * interval);
    if (readUs > interval)
      ++slow;
    if (++samples < 18)
      return;
    if (slow >= 3 || total > samples * interval * 67 / 100) {
      // A slow XShm path still needs room to move around compositor stalls.
      if (lead == 20) lead = 135;
      lead -= 13;
      if (lead < 82)
        lead += 100;
    }
    samples = slow = 0;
    total = 0;
  }

  template <typename Pending> int wait(int fd, Pending pending) {
    const auto w = window(Timer::now());
    std::this_thread::sleep_until(w.early);
    if (w.early != w.due && !pending()) {
      const auto rest = w.due - Timer::now();
      if (rest > Duration::zero()) {
        pollfd p{fd, POLLIN, 0};
        timespec ts{
            0,
            std::chrono::duration_cast<std::chrono::nanoseconds>(rest).count()};
        ppoll(&p, 1, &ts, nullptr);
      }
    }
    // 统计超过截止时间的部分，主动等通知和调度迟到不混计。
    return int(std::max<int64_t>(
        0, std::chrono::duration_cast<std::chrono::microseconds>(Timer::now() -
                                                                 w.due)
               .count()));
  }
};
