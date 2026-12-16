#pragma once

// 当前固定的 x265 4.1 / 8 位 / 32 像素 CTU。关闭内部复制时库会
// 直接按 PicYuv::create 的步幅寻址，并补写右、下边界，不能套用普通
// AVFrame 的对齐规则。亮度和色度横向各留 64 字节，纵向为 48/24 行。
struct I420Layout {
  int width, height;
  static constexpr int ctu = 32;
  static constexpr int mx = ctu + 32, my = ctu + 16;
  static int roundUp(int n) { return (n + ctu - 1) & ~(ctu - 1); }
  int pitch(int plane) const { return (roundUp(width) >> !!plane) + 2 * mx; }
  int bytes(int plane) const {
    return pitch(plane) * ((roundUp(height) + 2 * my) >> !!plane);
  }
  int offset(int plane) const {
    const int start = plane ? bytes(0) + (plane - 1) * bytes(1) : 0;
    return start + (my >> !!plane) * pitch(plane) + mx;
  }
  int size() const { return bytes(0) + 2 * bytes(1); }
  bool valid(const AVFrame *f) const {
    if (f->format != AV_PIX_FMT_YUV420P || f->width != width ||
        f->height != height || !f->buf[0] || f->buf[0]->size < size_t(size()))
      return false;
    for (int p = 0; p < 3; p++)
      if (f->linesize[p] != pitch(p) ||
          f->data[p] != f->buf[0]->data + offset(p))
        return false;
    return true;
  }
};

// 由 AVBufferRef 管理映射与复用，缓存、排队和编码期间的引用全部
// 释放后才可将缓冲区交回转换线程。每个采集进程只有一种分辨率。
class I420Frames {
  AVBufferPool *pool = nullptr;

public:
  I420Frames() = default;
  I420Frames(const I420Frames &) = delete;
  I420Frames &operator=(const I420Frames &) = delete;
  ~I420Frames() { av_buffer_pool_uninit(&pool); }
  int begin(AVFrame *f, int w, int h) {
    const I420Layout layout{w, h};
    if (!pool)
      pool = av_buffer_pool_init(layout.size(), av_buffer_allocz);
    if (!pool)
      return AVERROR(ENOMEM);
    av_frame_unref(f);
    f->buf[0] = av_buffer_pool_get(pool);
    if (!f->buf[0])
      return AVERROR(ENOMEM);
    if (f->buf[0]->size < size_t(layout.size()))
      return AVERROR(EINVAL);
    f->width = w;
    f->height = h;
    f->format = AV_PIX_FMT_YUV420P;
    for (int p = 0; p < 3; p++) {
      f->linesize[p] = layout.pitch(p);
      f->data[p] = f->buf[0]->data + layout.offset(p);
    }
    return 0;
  }
};
