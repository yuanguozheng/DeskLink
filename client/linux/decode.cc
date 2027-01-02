#include "video.h"
#include "slices.h"
#include <cstdio>
#include <cstdlib>
#include <cstring>

Decoder::~Decoder() {
  avcodec_free_context(&ctx);
  av_buffer_unref(&device);
}

static AVPixelFormat va_format(AVCodecContext *, const AVPixelFormat *fmts) {
  for (; *fmts != AV_PIX_FMT_NONE; ++fmts)
    if (*fmts == AV_PIX_FMT_VAAPI)
      return *fmts;
  return AV_PIX_FMT_NONE;
}
bool Decoder::open(bool hevc, bool hw) {
  avcodec_free_context(&ctx);
  const auto *codec =
      avcodec_find_decoder(hevc ? AV_CODEC_ID_HEVC : AV_CODEC_ID_H264);
  if (!codec || !(ctx = avcodec_alloc_context3(codec)))
    return false;
  ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
  ctx->max_pixels = 33554432;
  ctx->thread_count = hw ? 1 : 8;
  ctx->thread_type = FF_THREAD_SLICE;
  if (hw) {
    if (!device && av_hwdevice_ctx_create(&device, AV_HWDEVICE_TYPE_VAAPI,
                                          std::getenv("DESKLINK_VA_DEVICE"),
                                          nullptr, 0) < 0)
      return false;
    if (!(ctx->hw_device_ctx = av_buffer_ref(device)))
      return false;
    ctx->get_format = va_format;
    ctx->extra_hw_frames = 6;
  }
  logged = false;
  return avcodec_open2(ctx, codec, nullptr) >= 0;
}

Frame Decoder::submit(const uint8_t *data, int len) {
  // The Rust access unit owns AV_INPUT_BUFFER_PADDING_SIZE trailing zeroes.
  AVPacket pkt{};
  pkt.data = const_cast<uint8_t *>(data);
  pkt.size = len;
  pkt.pts = pkt.dts = AV_NOPTS_VALUE;
  Frame frame(av_frame_alloc());
  if (!frame || avcodec_send_packet(ctx, &pkt) < 0 ||
      avcodec_receive_frame(ctx, frame.get()) < 0)
    return {};
  return frame;
}
Frame Decoder::decode(const uint8_t *data, int len, int w, int h, bool hevc,
                      bool key, bool reset, bool preferSlices) {
  static_assert(AV_INPUT_BUFFER_PADDING_SIZE <= 64);
  if (reset) {
    const auto *mode = std::getenv("DESKLINK_HWDEC");
    bool sliced = !mode && !std::getenv("DESKLINK_VA_DEVICE") && preferSlices &&
                  !hevc && key && w == 3840 && h == 2160 && len > 0 &&
                  parallelIdr(data, static_cast<size_t>(len));
    software = sliced || (mode && !std::strcmp(mode, "0"));
    if (!open(hevc, !software)) {
      if (software)
        return {};
      software = true;
      if (!open(hevc, false))
        return {};
    }
  }
  if (!ctx || !ctx->codec)
    return {};
  auto frame = submit(data, len);
  if (!frame && !software && key) {
    software = true;
    std::fprintf(stderr,
                 "linux_decode VA-API refused frame, trying software\n");
    if (!open(hevc, false))
      return {};
    frame = submit(data, len);
  }
  if (!frame || frame->width != w || frame->height != h ||
      (frame->format != AV_PIX_FMT_VAAPI &&
       frame->format != AV_PIX_FMT_YUV420P &&
       frame->format != AV_PIX_FMT_NV12 &&
       frame->format != AV_PIX_FMT_YUVJ420P))
    return {};
  if (!logged) {
    std::fprintf(stderr, "linux_decode codec=%s size=%dx%d backend=%s\n",
                 hevc ? "hevc" : "h264", w, h,
                 frame->format == AV_PIX_FMT_VAAPI ? "vaapi" : "software");
    logged = true;
  }
  return frame;
}
