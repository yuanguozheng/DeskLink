#pragma once
#include "i420.h"
#include <algorithm>
#include <cstdio>
#include <cstring>
#include <x265.h>

// 默认使用 x265 单帧低延迟模式。直接调用库以便同一会话中更新 VBV、
// 码率和按需 IDR。输入为 I420，禁用 B 帧和前瞻，保留 PTS 关联。
class CpuHEVC {
  x265_param *config = nullptr;
  x265_encoder *encoder = nullptr;
  x265_picture *input = nullptr, *output = nullptr;
  int rate = 0, window = 0;
  bool direct = false;
  I420Layout layout{};
  AVBufferRef *pin[4]{};
  unsigned pinIndex = 0;
  void budget(int mbps, int ms) {
    config->rc.bitrate = mbps * 1000;
    config->rc.vbvMaxBitrate = mbps * 1000;
    config->rc.vbvBufferSize = mbps * ms;
  }

public:
  CpuHEVC() = default;
  CpuHEVC(const CpuHEVC &) = delete;
  CpuHEVC &operator=(const CpuHEVC &) = delete;
  ~CpuHEVC() {
    if (encoder)
      x265_encoder_close(encoder);
    for (auto &buf : pin)
      av_buffer_unref(&buf);
    if (config)
      x265_param_free(config);
    if (input)
      x265_picture_free(input);
    if (output)
      x265_picture_free(output);
  }
  bool open(int w, int h, int fps, int mbps, bool directInput = false) {
    config = x265_param_alloc();
    input = x265_picture_alloc();
    output = x265_picture_alloc();
    if (!config || !input || !output ||
        x265_param_default_preset(config, "ultrafast", "zerolatency"))
      return false;
    direct = directInput;
    layout = {w, h};
    config->bCopyPicToFrame = !direct;
    config->bSourceReferenceEstimation = 0;
    config->maxCUSize = I420Layout::ctu;
    config->minCUSize = 8;
    config->sourceWidth = w;
    config->sourceHeight = h;
    config->internalCsp = X265_CSP_I420;
    config->fpsNum = fps;
    config->fpsDenom = 1;
    config->frameNumThreads = 1;
    // 在同一帧内分片并行，窄长的竖屏也要保证有足够的独立行。
    config->maxSlices = w * h >= 3840 * 2160 ? 5 : (h > w && h >= 1280 ? 3 : 1);
    config->levelIdc = 52;
    config->bHighTier = 1;
    config->bEnableLoopFilter = 0;
    config->subpelRefine = 1;
    // 保留色度参与模式选择。私有编码器限制 P 帧小块的额外帧内搜索。
    config->rdLevel = 3;
    config->tuQTMaxInterDepth = 2;
    config->psyRd = 0;
    config->bframes = 0;
    config->lookaheadDepth = 0;
    config->maxNumReferences = 1;
    config->bOpenGOP = 0;
    config->keyframeMax = 36000;
    config->bRepeatHeaders = 1;
    config->bEmitInfoSEI = 0;
    config->bEnableAccessUnitDelimiters = 1;
    config->bAnnexB = 1;
    config->bEnableSAO = 0;
    config->logLevel = X265_LOG_ERROR;
    config->rc.rateControlMode = X265_RC_ABR;
    config->rc.qpMin = 10;
    config->vui.bEnableVideoSignalTypePresentFlag = 1;
    config->vui.bEnableColorDescriptionPresentFlag = 1;
    config->vui.colorPrimaries = 6;
    config->vui.transferCharacteristics = 6;
    config->vui.matrixCoeffs = 6;
    window = mbps >= 35 ? 24 : 30;
    budget(mbps, window);
    rate = mbps;
    // 只在硬件和系统保存扩展寄存器的能力都满足时启用 AVX-512。
    if (__builtin_cpu_supports("avx512f") &&
        __builtin_cpu_supports("avx512bw") &&
        __builtin_cpu_supports("avx512cd") &&
        __builtin_cpu_supports("avx512dq") &&
        __builtin_cpu_supports("avx512vl"))
      x265_param_parse(config, "asm", "avx512");
    if (x265_param_parse(config, "pools", "16"))
      return false;
    encoder = x265_encoder_open(config);
    if (!encoder)
      return false;
    x265_encoder_parameters(encoder, config);
    if (direct &&
        (config->bCopyPicToFrame || config->bSourceReferenceEstimation ||
         config->maxCUSize != I420Layout::ctu || config->frameNumThreads != 1 ||
         config->bframes || config->lookaheadDepth ||
         config->maxNumReferences != 1))
      return false;
    x265_picture_init(config, input);
    x265_picture_init(config, output);
    fprintf(stderr,
            "hevc_cpu threads=%d wpp=%d avx512=%d vbv_kbit=%d target=%d "
            "slices=%u direct=%d\n",
            config->frameNumThreads, config->bEnableWavefront,
            !!(config->cpuid & X265_CPU_AVX512), config->rc.vbvBufferSize, rate,
            config->maxSlices, direct);
    return true;
  }
  int send(AVFrame *f, AVPacket *pkt, int mbps, bool refresh,
           bool scrolling = false, bool cut = false) {
    if (direct) {
      if (!layout.valid(f))
        return AVERROR(EINVAL);
      // 除当前帧外再持有三个已提交的表面，覆盖单参考帧模式的内部复用周期。
      auto &buffer = pin[pinIndex++ % 4];
      av_buffer_unref(&buffer);
      buffer = av_buffer_ref(f->buf[0]);
      if (!buffer)
        return AVERROR(ENOMEM);
    }
    // 恢复请求优先，保留完整搜索和普通预算。突变帧只短暂收紧 VBV，
    // 下一帧即使目标码率没变也要还原。重配置未生效时保留原记账状态。
    cut = cut && !refresh && f->pts > 0 && mbps >= 20;
    const int ms = (mbps >= 35 ? 24 : 30) - (cut ? 4 : 0);
    if (mbps != rate || ms != window) {
      budget(mbps, ms);
      int rc = x265_encoder_reconfig(encoder, config);
      if (rc < 0)
        return AVERROR(EINVAL);
      if (!rc) {
        rate = mbps;
        window = ms;
      }
    }
    for (int i = 0; i < 3; i++) {
      input->planes[i] = f->data[i];
      input->stride[i] = f->linesize[i];
    }
    input->pts = f->pts;
    // 标记逐帧覆盖，私有 x265 不解引用，也不写入码流。P 帧表示滚动，
    // I 帧表示快速帧内搜索。首帧仍保留小块搜索，外部恢复请求不受影响。
    const bool first = f->pts == 0 && mbps >= 35;
    input->userData = !refresh && (first || cut || scrolling) ? this : nullptr;
    input->sliceType = refresh || cut ? X265_TYPE_IDR : X265_TYPE_AUTO;
    x265_nal *nals = nullptr;
    uint32_t n = 0;
    int rc = x265_encoder_encode(encoder, &nals, &n, input, output);
    if (rc < 0)
      return AVERROR_EXTERNAL;
    // 这个路径必须一进一出。禁止静默引入跨帧排队。
    if (!rc || output->pts != f->pts)
      return AVERROR_INVALIDDATA;
    int size = 0;
    for (uint32_t i = 0; i < n; i++) {
      if (nals[i].sizeBytes > uint32_t((16 << 20) - size))
        return AVERROR_INVALIDDATA;
      size += nals[i].sizeBytes;
    }
    if (!size)
      return AVERROR_INVALIDDATA;
    if ((rc = av_new_packet(pkt, size)) < 0)
      return rc;
    auto p = pkt->data;
    for (uint32_t i = 0; i < n; i++) {
      std::memcpy(p, nals[i].payload, nals[i].sizeBytes);
      p += nals[i].sizeBytes;
    }
    pkt->pts = output->pts;
    if (IS_X265_TYPE_I(output->sliceType))
      pkt->flags |= AV_PKT_FLAG_KEY;
    return 0;
  }
};
