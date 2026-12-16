#pragma once
#include <amdgpu.h>
#include <amdgpu_drm.h>
#include <atomic>
#include <chrono>
#include <cstdio>
#include <fcntl.h>
#include <fstream>
#include <string>
#include <thread>
#include <unistd.h>

// 仅在视频流持续输出期间续期，避免退出性能档时出现连续的硬编阻塞。
// 性能档影响整块核显。尊重手动设置和其他进程的持有权，输出停滞时自动释放。
// 不写 sysfs。正常超时主动释放，进程被终止时内核回收 DRM 上下文。
static std::atomic<unsigned> deliveredFrames{};
static void startHEVCBoost(bool adaptive) {
  if (!access("no-hevc-boost", F_OK)) return;
  const std::string base = "/sys/class/drm/renderD128/device/";
  auto value = [&](const char *key) {
    std::string s;
    std::ifstream(base + key) >> s;
    return s;
  };
  if (value("vendor") != "0x1002" || value("device") != "0x13c0" ||
      value("power_dpm_force_performance_level") != "auto") return;

  int fd = open("/dev/dri/renderD128", O_RDWR | O_CLOEXEC);
  if (fd < 0) return;
  amdgpu_device_handle dev = nullptr;
  amdgpu_context_handle ctx = nullptr;
  uint32_t major, minor, state;
  int result = amdgpu_device_initialize(fd, &major, &minor, &dev);
  if (!result) result = amdgpu_cs_ctx_create(dev, &ctx);
  bool held = false;
  int remaining = 10;
  while (!result) {
    if (!held && remaining > 0) {
      if (value("power_dpm_force_performance_level") != "auto") break;
      result = amdgpu_cs_ctx_stable_pstate(ctx, AMDGPU_CTX_OP_GET_STABLE_PSTATE, 0, &state);
      if (result || state != AMDGPU_CTX_STABLE_PSTATE_NONE) break;
      result = amdgpu_cs_ctx_stable_pstate(ctx, AMDGPU_CTX_OP_SET_STABLE_PSTATE,
                                           AMDGPU_CTX_STABLE_PSTATE_PEAK, nullptr);
      if (result) break;
      held = true;
      fprintf(stderr, "hevc_boost profile=peak adaptive=%d idle_ms=5000\n", adaptive);
    }
    std::this_thread::sleep_for(std::chrono::milliseconds(500));
    auto sent = deliveredFrames.exchange(0);
    if (adaptive && sent >= 8)
      remaining = 10;
    else if (remaining > 0)
      --remaining;
    if (held && !remaining) {
      result = amdgpu_cs_ctx_stable_pstate(ctx, AMDGPU_CTX_OP_SET_STABLE_PSTATE,
                                           AMDGPU_CTX_STABLE_PSTATE_NONE, nullptr);
      held = false;
      fprintf(stderr, "hevc_boost release=%d\n", result);
      if (!adaptive) break;
    }
  }
  if (result) fprintf(stderr, "hevc_boost status=%d\n", result);
  if (ctx) amdgpu_cs_ctx_free(ctx);
  if (dev) amdgpu_device_deinitialize(dev);
  close(fd);
}
