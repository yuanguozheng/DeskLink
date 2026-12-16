#include "desktop_damage.h"
#include <X11/Xutil.h>
#include <cassert>
#include <cstdio>

// 只在 test_damage.sh 启动的独立软件显示上运行。读写连接分开，
// 用应答强制服务器按明确顺序处理请求，不依赖 sleep 或墙上时间。
int main(int argc, char **argv) {
  if (argc != 2 || std::strcmp(argv[1], "--isolated-xvfb"))
    return 2;
  Display *capture = XOpenDisplay(nullptr), *writer = XOpenDisplay(nullptr);
  if (!capture || !writer || DisplayWidth(writer, 0) != 317 ||
      DisplayHeight(writer, 0) != 181 || DefaultDepth(writer, 0) != 24)
    return 2;

  auto paint = [writer](unsigned long color) {
    auto gc = DefaultGC(writer, 0);
    XSetForeground(writer, gc, color);
    XFillRectangle(writer, DefaultRootWindow(writer), gc, 0, 0, 8, 8);
    XSync(writer, False);
  };
  auto readPixel = [capture]() {
    XImage *img = XGetImage(capture, DefaultRootWindow(capture), 0, 0, 1, 1,
                            AllPlanes, ZPixmap);
    assert(img);
    auto result = XGetPixel(img, 0, 0);
    XDestroyImage(img);
    return result;
  };
  DesktopDamage damage;
  assert(damage.init(capture));
  XSync(capture, False);
  assert(!damage.unchanged(capture, true));
  XSync(capture, False);
  assert(!damage.pending(capture));

  unsigned seen = 0;
  for (unsigned i = 1; i <= 120; ++i) {
    paint(4 * i);
    XSync(capture, False);
    assert(damage.pending(capture));
    XEvent event;
    XPeekEvent(capture, &event);
    // 先让上一次损伤归零，才能再次生成 NonEmpty 通知。
    assert(!damage.unchanged(capture, true));
    XSync(capture, False);
    assert(!damage.pending(capture));
    auto clear = XNextRequest(capture);
    assert(!damage.unchanged(capture, true));
    assert(XNextRequest(capture) == clear + 1);
    // 清除请求尚在采集连接的本地发送缓冲内。写入的更新先于清除，
    // 它的通知和像素由同一次同步读屏带回。
    paint(4 * i + 1);
    assert(readPixel() == 4 * i + 1);
    assert(XEventsQueued(capture, QueuedAlready));
    if (i % 2) {
      // 队首是已覆盖的旧事件，后面跟着读屏之后的更新。
      paint(4 * i + 2);
      XSync(capture, False);
      assert(damage.pending(capture));
    } else {
      assert(!damage.pending(capture));
      // 精确构造序号相等的边界，避免依赖两个客户端的调度时机。
      event.xany.serial = clear;
      XPutBackEvent(capture, &event);
      assert(damage.pending(capture));
      XNextEvent(capture, &event);
      assert(event.xany.serial == clear);
      // 旧序号本身不足以过滤事件。合成事件与其他损伤对象须保留。
      event.xany.serial = clear - 1;
      event.xany.send_event = True;
      XPutBackEvent(capture, &event);
      assert(damage.pending(capture));
      XNextEvent(capture, &event);
      XDamageNotifyEvent other{};
      std::memcpy(&other, &event, sizeof(other));
      other.send_event = False;
      other.damage = None;
      std::memcpy(&event, &other, sizeof(other));
      XPutBackEvent(capture, &event);
      assert(damage.pending(capture));
      XNextEvent(capture, &event);
    }
    ++seen;
    assert(damage.coveredCount() == seen);
    assert(!damage.unchanged(capture, true));
    // 清除后、取像前的实际更新也必须保留。
    XSync(capture, False);
    paint(4 * i + 3);
    assert(readPixel() == 4 * i + 3);
    assert(damage.pending(capture));
    assert(!damage.unchanged(capture, true));
    XSync(capture, False);
    assert(damage.coveredCount() == seen && !damage.pending(capture));
  }
  // 连续安静时最多复用五次，然后主动采样。新通知必须立即退出复用。
  assert(!damage.unchanged(capture, true));
  XSync(capture, False);
  for (int i = 0; i < 5; ++i)
    assert(damage.unchanged(capture, true));
  assert(!damage.unchanged(capture, true));
  XSync(capture, False);
  assert(damage.unchanged(capture, true));
  paint(0x8899);
  XSync(capture, False);
  assert(damage.pending(capture));
  assert(!damage.unchanged(capture, true));
  assert(readPixel() == 0x8899);
  XCloseDisplay(writer);
  XCloseDisplay(capture);
  std::printf("desktop_damage ok covered=%u\n", seen);
}
