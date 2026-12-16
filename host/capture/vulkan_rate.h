#pragma once
extern "C" {
#include <libavutil/hwcontext_vulkan.h>
}
#include <cstring>

// 每个采集进程只有一个 Vulkan 设备和编码会话。本机 FFmpeg 8 在启动时
// 设置一次 VBR，后续仅更新 Begin 的参数。通过本设备的公开函数加载入口，
// 在原命令缓冲区中明确提交码控变化，不重建编码器，不更改全局加载器。
namespace videoRate {
static PFN_vkGetInstanceProcAddr instanceProc;
static PFN_vkGetDeviceProcAddr deviceProc;
static PFN_vkCmdBeginVideoCodingKHR begin;
static PFN_vkCmdControlVideoCodingKHR control;
static uint64_t applied, requested;

// Begin 描述当前会话已生效的码率。新目标必须在 Begin 之后提交。
// 输入为无 B 帧、单层 VBR，保留原始的 HEVC 编码参数链和 60 ms VBV。
static VKAPI_ATTR void VKAPI_CALL beginFrame(VkCommandBuffer cmd,
                                              const VkVideoBeginCodingInfoKHR *info) {
  auto source = static_cast<const VkVideoEncodeRateControlInfoKHR *>(info->pNext);
  if (!source || source->sType != VK_STRUCTURE_TYPE_VIDEO_ENCODE_RATE_CONTROL_INFO_KHR ||
      source->rateControlMode != VK_VIDEO_ENCODE_RATE_CONTROL_MODE_VBR_BIT_KHR ||
      source->layerCount != 1 || !source->pLayers) {
    // 首帧在 Begin 后由 FFmpeg 初始化。
    begin(cmd, info);
    return;
  }
  auto params = *source;
  auto layer = source->pLayers[0];
  params.pLayers = &layer;
  auto frame = *info;
  frame.pNext = &params;
  layer.averageBitrate = applied;
  layer.maxBitrate = applied * 12 / 10;
  begin(cmd, &frame);
  if (requested == applied) return;

  layer.averageBitrate = requested;
  layer.maxBitrate = requested * 12 / 10;
  VkVideoCodingControlInfoKHR update{
      VK_STRUCTURE_TYPE_VIDEO_CODING_CONTROL_INFO_KHR, &params,
      VK_VIDEO_CODING_CONTROL_ENCODE_RATE_CONTROL_BIT_KHR};
  control(cmd, &update);
  applied = requested;
}

static PFN_vkVoidFunction selectProc(PFN_vkVoidFunction proc, const char *name) {
  if (proc && !std::strcmp(name, "vkCmdBeginVideoCodingKHR"))
    return reinterpret_cast<PFN_vkVoidFunction>(beginFrame);
  return proc;
}
static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL fromDevice(VkDevice d, const char *name) {
  return selectProc(deviceProc(d, name), name);
}
static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL fromInstance(VkInstance i, const char *name) {
  if (!std::strcmp(name, "vkGetDeviceProcAddr"))
    return reinterpret_cast<PFN_vkVoidFunction>(fromDevice);
  return selectProc(instanceProc(i, name), name);
}
static bool attach(AVBufferRef *dev, int mbps) {
  auto hw = reinterpret_cast<AVHWDeviceContext *>(dev->data);
  auto vk = static_cast<AVVulkanDeviceContext *>(hw->hwctx);
  instanceProc = vk->get_proc_addr;
  if (!instanceProc) return false;
  deviceProc = reinterpret_cast<PFN_vkGetDeviceProcAddr>(
      instanceProc(vk->inst, "vkGetDeviceProcAddr"));
  if (!deviceProc) return false;
  begin = reinterpret_cast<PFN_vkCmdBeginVideoCodingKHR>(
      deviceProc(vk->act_dev, "vkCmdBeginVideoCodingKHR"));
  control = reinterpret_cast<PFN_vkCmdControlVideoCodingKHR>(
      deviceProc(vk->act_dev, "vkCmdControlVideoCodingKHR"));
  if (!begin || !control) return false;
  applied = requested = uint64_t(mbps) * 1000000;
  vk->get_proc_addr = fromInstance;
  return true;
}
}
