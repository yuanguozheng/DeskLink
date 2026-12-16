#pragma once

// VA-API 表面由 FFmpeg 的帧池持有。只在转换线程写，解除映射后才交给
// 编码线程。缓存单独持有引用，重用时仅复制元数据，不覆盖编码中的像素。
class CaptureSurface {
  AVBufferRef *pool;
  AVFrame *mapped = av_frame_alloc();
  AVFrame *cached = av_frame_alloc();
  bool cache;

public:
  CaptureSurface(AVBufferRef *frames, bool reuse) : pool(frames), cache(reuse) {
    if (!mapped || !cached) exit(2);
  }

  AVFrame *begin(AVFrame *f, int width, int height, bool planar=false) {
    if (pool) {
      av_frame_unref(f);
      int rc = av_hwframe_get_buffer(pool, f, 0);
      if (rc >= 0) {
        mapped->format = AV_PIX_FMT_NV12;
        rc = av_hwframe_map(mapped, f, AV_HWFRAME_MAP_WRITE |
                            AV_HWFRAME_MAP_OVERWRITE | AV_HWFRAME_MAP_DIRECT);
        if (rc >= 0 && mapped->format == AV_PIX_FMT_NV12 &&
            mapped->data[0] && mapped->data[1] &&
            mapped->linesize[0] >= width && mapped->linesize[1] >= width)
          return mapped;
      }
      av_frame_unref(mapped);
      av_frame_unref(f);
      pool = nullptr;
      fprintf(stderr, "capture_surface fallback=upload code=%d\n", rc);
    }
    const auto format = planar ? AV_PIX_FMT_YUV420P : AV_PIX_FMT_NV12;
    if (f->format != format) {
      av_frame_unref(f);
      f->format = format;
      f->width = width;
      f->height = height;
      check(av_frame_get_buffer(f, 64), "frame");
    }
    check(av_frame_make_writable(f), "writable");
    return f;
  }

  void complete(AVFrame *f) {
    av_frame_unref(mapped);
    if (!cache) return;
    av_frame_unref(cached);
    check(av_frame_ref(cached, f), "retain_surface");
  }

  void repeat(AVFrame *f) {
    av_frame_unref(f);
    check(av_frame_ref(f, cached), "repeat_surface");
  }
};
