#pragma once
#include <cstdio>
#include <dlfcn.h>
#include <va/va.h>

// 本机 FFmpeg 的 hevc_vaapi 在打开会话时固定码控，修改 AVCodecContext
// 不会更新正在运行的编码器。仅在 desklink-grab 进程内给当前提交补交 VA 参数。
// 无需重建上下文、清空参考帧或修改系统 libva。采集进程只有一个编码提交线程。
static thread_local int pendingRate;
static thread_local bool steadyRate;
static constexpr int steadyWindowMs = 30;
extern "C" VAStatus vaEndPicture(VADisplay d, VAContextID id) {
  static auto finish = reinterpret_cast<decltype(&vaEndPicture)>(
      dlsym(RTLD_NEXT, "vaEndPicture"));
  if (!finish)
    return VA_STATUS_ERROR_UNIMPLEMENTED;
  if (!pendingRate)
    return finish(d, id);

  struct {
    VAEncMiscParameterType type;
    VAEncMiscParameterRateControl rc;
  } data{};
  static_assert(offsetof(decltype(data), rc) == sizeof(VAEncMiscParameterBuffer));
  data.type = VAEncMiscParameterTypeRateControl;
  // 热调码率和强制关键帧需与启动时采用同一种码控及 VBV。
  data.rc.bits_per_second = pendingRate * (steadyRate ? 1000000 : 1200000);
  data.rc.target_percentage = steadyRate ? 100 : 83;
  data.rc.window_size = steadyRate ? steadyWindowMs : 50;
  data.rc.rc_flags.bits.disable_bit_stuffing = steadyRate;
  data.rc.rc_flags.bits.reset = 1;
  VABufferID buf = VA_INVALID_ID;
  VAStatus status = vaCreateBuffer(d, id, VAEncMiscParameterBufferType,
                                   sizeof(data), 1, &data, &buf);
  if (status == VA_STATUS_SUCCESS)
    status = vaRenderPicture(d, id, &buf, 1);
  auto result = finish(d, id);
  if (buf != VA_INVALID_ID)
    vaDestroyBuffer(d, buf);
  if (status != VA_STATUS_SUCCESS)
    fprintf(stderr, "hevc_rc target=%d error=%d\n", pendingRate, status);
  pendingRate = 0;
  return status == VA_STATUS_SUCCESS ? result : status;
}
