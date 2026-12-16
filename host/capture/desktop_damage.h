#pragma once
#include <X11/Xlib.h>
#include <X11/extensions/Xdamage.h>
#include <algorithm>
#include <cstring>

// 只在采集线程访问该 X 连接。连续静止才复用，运动期间仍每帧采集。
// 每隔 6 帧主动重新读屏，限制合成器漏报更新时旧画面的最长复用时间。
class DesktopDamage {
  Damage id = None;
  unsigned long clearRequest = 0;
  unsigned covered = 0;
  int eventBase = 0, quiet = 0, reused = 0;

public:
  bool init(Display *d) {
    int error, major, minor;
    if (!XDamageQueryExtension(d, &eventBase, &error) ||
        !XDamageQueryVersion(d, &major, &minor))
      return false;
    id = XDamageCreate(d, DefaultRootWindow(d), XDamageReportNonEmpty);
    return id != None;
  }

  unsigned coveredCount() const { return covered; }

  // 等待超时后，XDamageNotify 可能与 XShmGetImage 的回复一起到达。
  // 只消费本连接中早于上一次清除请求的通知，对应的像素已读入。
  // 等于或晚于清除请求的更新仍交由 unchanged 处理。单线程独占连接，
  // 所以查看队首和取出它之间不会有其他消费者，也不需要额外往返。
  bool pending(Display *d) {
    while (XPending(d)) {
      XEvent e;
      XPeekEvent(d, &e);
      if (e.type != eventBase + XDamageNotify || e.xany.send_event ||
          e.xany.serial >= clearRequest)
        return true;
      XDamageNotifyEvent update{};
      std::memcpy(&update, &e, sizeof(update));
      if (update.damage != id)
        return true;
      XNextEvent(d, &e);
      // 上一帧实际有变化，不能把它计入连续静止。
      quiet = 0;
      ++covered;
    }
    return false;
  }

  bool unchanged(Display *d, bool waited = false) {
    if (!id) return false;
    bool changed = false;
    while (XPending(d)) {
      XEvent e;
      XNextEvent(d, &e);
      if (e.type == eventBase + XDamageNotify) changed = true;
    }
    quiet = changed ? 0 : std::min(quiet + 1, 3);
    // 已等待更新的路径连续两次无变化才复用。首帧始终实际采集。
    if (quiet >= (waited ? 2 : 3) && reused < 5) {
      ++reused;
      return true;
    }
    reused = 0;
    // 先清除已观测区域，再与后续 XShmGetImage 一次发出，期间的新变化
    // 会产生新的事件。首帧与连续运动均不会复用旧画面。
    if (waited)
      clearRequest = XNextRequest(d);
    XDamageSubtract(d, id, None, None);
    return false;
  }
};
