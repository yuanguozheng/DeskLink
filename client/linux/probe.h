// 场景诊断也不能同步等待 GPU。只回读已完成的 PBO，并使用原始交换时刻统计，
// 避免把后续取回标记的时间误当作该帧呈现时间。普通使用不创建这些资源。
#include <chrono>
void Renderer::pollProbes() {
  for (size_t i = 0; i < probes.size(); ++i) {
    Probe *oldest = nullptr;
    for (auto &p : probes)
      if (p.fence && (!oldest || p.serial < oldest->serial)) oldest = &p;
    if (!oldest) break;
    auto &p = *oldest;
    auto state = glClientWaitSync(p.fence, 0, 0);
    if (state != GL_ALREADY_SIGNALED && state != GL_CONDITION_SATISFIED) break;
    glBindBuffer(GL_PIXEL_PACK_BUFFER, p.buffer);
    auto pixels = static_cast<const unsigned char *>(glMapBufferRange(
        GL_PIXEL_PACK_BUFFER, 0, 3072, GL_MAP_READ_BIT));
    if (pixels && p.at) {
      uint64_t bits = 0;
      for (int b = 0; b < 48; ++b)
        if (pixels[((b*16+8)*p.width/3840)*4] > 128) bits |= uint64_t(1) << b;
      unsigned id = (bits >> 16) & 0xffffff;
      unsigned sum = (id ^ (id >> 8) ^ (id >> 16) ^ 0xa5) & 0xff;
      if ((bits & 0xffff) == 0xd35a && (bits >> 40) == sum && int(id) != lastMarker) {
        lastMarker = int(id);
        std::fprintf(stderr, "scene_swap id=%u us=%lld wall_ms=%lld display_us=%lld\n",
                     id, (long long)p.at, (long long)p.wall, (long long)(p.at-p.received));
      }
    }
    if (pixels) glUnmapBuffer(GL_PIXEL_PACK_BUFFER);
    glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
    glDeleteSync(p.fence);
    p.fence = nullptr;
  }
}
void Renderer::probeDraw(int x, int y, int w, int h, int sw, int sh) {
  drawnProbe = -1;
  static const bool enabled = std::getenv("DESKLINK_SCENE_TRACE") != nullptr;
  if (!enabled) return;
  pollProbes();
  if (sw != 3840 || sh != 2160 || w < 768 || w > 3840) return;
  auto &p = probes[probeSlot];
  if (p.fence) { ++probeMissed; return; }
  if (!p.buffer) {
    glGenBuffers(1, &p.buffer);
    glBindBuffer(GL_PIXEL_PACK_BUFFER, p.buffer);
    glBufferData(GL_PIXEL_PACK_BUFFER, 3072, nullptr, GL_STREAM_READ);
  } else glBindBuffer(GL_PIXEL_PACK_BUFFER, p.buffer);
  glPixelStorei(GL_PACK_ALIGNMENT, 1);
  glReadPixels(x, y+h-std::max(1,16*h/2160), (768*w+3839)/3840, 1,
               GL_RGBA, GL_UNSIGNED_BYTE, nullptr);
  glPixelStorei(GL_PACK_ALIGNMENT, 4);
  glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
  p.fence = glFenceSync(GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
  p.serial = ++probeSerial;
  p.width = w;
  p.at = 0;
  drawnProbe = int(probeSlot);
  probeSlot = (probeSlot+1) % probes.size();
}
// frameSwapped 回调没有当前 GL 上下文，因此这里只关联时间，不做任何 GL 操作。
void Renderer::swapped(int64_t received) {
  if (drawnProbe < 0) return;
  using namespace std::chrono;
  auto &p = probes[drawnProbe];
  p.at = duration_cast<microseconds>(steady_clock::now().time_since_epoch()).count();
  p.wall = duration_cast<milliseconds>(system_clock::now().time_since_epoch()).count();
  p.received = received;
  drawnProbe = -1;
}
