// 单输出 X11 低延迟捕获器。共享内存采集和编码并行，过期的未编码帧直接替换。
#include <string>
extern "C" {
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/opt.h>
}
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/extensions/XShm.h>
#include <algorithm>
#include <arpa/inet.h>
#include <atomic>
#include <cerrno>
#include <chrono>
#include <climits>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <fcntl.h>
#include <libyuv/convert_from_argb.h>
#include <libyuv/cpu_id.h>
#include <mutex>
#include <sys/shm.h>
#include <thread>
#include <time.h>
#include <unistd.h>
#include <vector>
#include "va_rate.h"
#include "hevc_cpu.h"
#include "hevc_payload.h"
#include "vulkan_rate.h"
#include "amd_start.h"
using namespace std;
using Clock = chrono::steady_clock;
// 管道从进程创建起就可以排队，动态库装载期间的关键帧请求也不会终止进程。
static int failure(const char *reason) {
  fprintf(stderr, "grab_init: %s (errno=%d)\n", reason, errno);
  return 2;
}
static void check(int code, const char *what) {
  if (code >= 0)
    return;
  char buf[256];
  av_strerror(code, buf, sizeof(buf));
  fprintf(stderr, "%s: %s\n", what, buf);
  exit(2);
}
static int us(Clock::time_point start) {
  return chrono::duration_cast<chrono::microseconds>(Clock::now() - start)
      .count();
}
// 仅统计采集线程实际运行时间。与墙钟差值包括阻塞和被抢占，不能直接判定 GPU 忙。
static long long thread_us() {
  timespec ts{};
  clock_gettime(CLOCK_THREAD_CPUTIME_ID, &ts);
  return ts.tv_sec * 1000000LL + ts.tv_nsec / 1000;
}
#include "capture_clock.h"
#include "capture_surface.h"
#include "desktop_damage.h"
#include "scroll.h"
#include "scene_cut.h"
static DesktopDamage damage;
static atomic<int> reused{0};
static atomic<bool> disableScroll{false};
struct CaptureStats {
  int slot, xshm, cpu, late, lead;
  unsigned covered;
};
struct Slot {
  bool scrolling = false, plain = false;
  RowShift rows;
  CaptureStats stats;
  AVFrame *f = av_frame_alloc();
  int capture, convert;
  Clock::time_point start;
};
static Slot slots[3];
// 三组原始像素只在采集与转换之间传递，编码侧只访问独立的 I420 或 NV12 帧。
// 各阶段只保留一帧待处理数据。消费落后时用最新未编码帧替代。
struct RawFrame {
  XImage *image = nullptr;
  bool repeat = false;
  CaptureStats stats;
  Clock::time_point start, captured;
};
static RawFrame raw[3];
static int pending = -1, converting = -1, ready = -1, encoding = -1;
static condition_variable rawReady;
static atomic<int> rawSkipped{0};
static mutex guard;
static condition_variable cv;
static atomic<int> skipped{0};
static int w, h, fps;
static void capture(Display *d, bool follow) {
  CaptureClock clock(fps, follow, access("wide-event-clock", F_OK) != 0);
  for (;;) {
    const int late = clock.wait(ConnectionNumber(d), [d] { return damage.pending(d); });
    auto begin = Clock::now();
    clock.advance(begin);
    bool repeat = damage.unchanged(d, follow);
    int slot = 0;
    {
      lock_guard<mutex> lock(guard);
      // 已有待转换的新画面时，禁止静态复用请求将其覆盖。
      if (repeat && pending != -1) continue;
      while (slot == pending || slot == converting)
        ++slot;
    }
    auto &s = raw[slot];
    s.start = begin;
    const auto cpu = thread_us();
    const auto readStart = Clock::now();
    s.repeat = repeat;
    if (!repeat && !XShmGetImage(d, DefaultRootWindow(d), s.image, 0, 0, AllPlanes)) {
      fprintf(stderr, "grab_frame: XShmGetImage failed\n");
      exit(3);
    }
    const int readTime = us(readStart);
    s.stats = {int(chrono::duration_cast<chrono::microseconds>(readStart - begin).count()),
               readTime, int(thread_us() - cpu), late, clock.leadPercent(),
               damage.coveredCount()};
    s.captured = Clock::now();
    if (!repeat) clock.finish(readTime);
    {
      lock_guard<mutex> lock(guard);
      if (pending != -1)
        ++rawSkipped;
      pending = slot;
    }
    rawReady.notify_one();
  }
}

static void convertFrames(AVBufferRef *pool, bool reuse, bool scroll, bool planar, bool cpuDirect, bool bands) {
  I420Frames inputs;
  // 转换线程此时独占空槽。先同时持有两个输出缓冲再归还，避免
  // 第二帧在第一帧仍被编码器引用时，才同步申请整张 I420 图像。
  if (cpuDirect) {
    check(inputs.begin(slots[0].f, w, h), "first i420 frame");
    if (w * h <= 3840 * 2160)
      check(inputs.begin(slots[1].f, w, h), "second i420 frame");
    av_frame_unref(slots[0].f);
    av_frame_unref(slots[1].f);
  }
  // XShm 槽位的首次采样要为本进程建立页面映射。只在首次读该
  // 槽位时并行分担这些开销，后续帧沿用单线程检测。
  bool sampled[3]{};
  ScrollAlign align(w, scroll ? h : 0);
  RowShift rows;
  CaptureSurface surface(pool, reuse);
  for (;;) {
    int slot = 0;
    {
      unique_lock<mutex> lock(guard);
      rawReady.wait(lock, [] { return pending != -1; });
      converting = pending;
      pending = -1;
      while (slot == ready || slot == encoding)
        ++slot;
    }
    const auto &input = raw[converting];
    auto img = input.image;
    auto &s = slots[slot];
    s.start = input.start;
    s.stats = input.stats;
    s.capture = chrono::duration_cast<chrono::microseconds>(
                    input.captured - input.start).count();
    const auto begin = Clock::now();
    if (input.repeat) {
      surface.repeat(s.f);
      ++reused;
    } else {
      // 复用的表面仍含旧位移，必须等到读到新画面才能改动布局。
      if (scroll && disableScroll.load()) {
        scroll = false;
        rows = {};
      }
      if (scroll) {
        rows = align.update(reinterpret_cast<const uint8_t *>(img->data),
                            img->bytes_per_line, cpuDirect && !sampled[converting]);
        rows.bands = bands;
        sampled[converting] = true;
      }
      auto f = s.f;
      if (cpuDirect) check(inputs.begin(f, w, h), "i420 frame");
      else f = surface.begin(s.f, w, h, planar);
      // libyuv 按 CPU 特性分派 SIMD 内核，按偶数行划分，避免重复写色度行。
#pragma omp parallel for schedule(static) num_threads(8)
      for (int i = 0; i < 8; i++)
        rows.convert(w, h, i, reinterpret_cast<const uint8_t *>(img->data),
                     img->bytes_per_line, f->data[0], f->linesize[0],
                     f->data[1], f->linesize[1],
                     planar ? f->data[2] : nullptr, f->linesize[2]);
      surface.complete(s.f);
    }
    s.rows = rows;
    s.plain = !scroll;
    s.scrolling = scroll && !input.repeat && align.scrolling();
    s.convert = us(begin);
    {
      lock_guard<mutex> lock(guard);
      converting = -1;
      if (ready != -1)
        ++skipped;
      ready = slot;
    }
    cv.notify_one();
  }
}
int main(int argc, char **argv) {
  if (argc != 4)
    return 1;
  int mbps = atoi(argv[1]);
  fps = atoi(argv[2]);
  const string backend = argv[3];
  const bool vk = backend == "vulkan", software = backend == "hevc";
  const bool hevc = vk || software || backend == "hevc-vaapi";
  const bool gpu = (hevc && !software) || backend == "va";
  if (!hevc && !gpu && backend != "fast" && backend != "cpu")
    return failure("unknown backend");
  if (mbps < 4 || mbps > 180 || fps < 20 || (fps > 60 && fps != 120))
    return 1;
  const bool control = getenv("DESKLINK_KEYFRAME_PIPE") != nullptr;
  if (control && fcntl(STDIN_FILENO, F_SETFL, O_NONBLOCK) == -1)
    return failure("control pipe");
  Display *d = XOpenDisplay(nullptr);
  if (!d)
    return failure("XOpenDisplay");
  int screen = DefaultScreen(d);
  w = DisplayWidth(d, screen);
  h = DisplayHeight(d, screen);
  if (w % 2 || h % 2 || w * h > 9000000 || w < 320 || h < 200)
    return failure("screen dimensions");
  // 复用一个共享内存段，XShmGetImage 按 image->data 偏移写入对应槽位。
  XShmSegmentInfo shm{};
  for (auto &r : raw) {
    r.image = XShmCreateImage(d, DefaultVisual(d, screen), DefaultDepth(d, screen),
                      ZPixmap, nullptr, &shm, w, h);
    auto img = r.image;
    if (!img || img->bits_per_pixel != 32 || img->red_mask != 0xff0000 ||
        img->blue_mask != 255)
      return failure("XShmCreateImage / pixel format");
  }
  const size_t size = size_t(raw[0].image->bytes_per_line) * h;
  shm.shmid = shmget(IPC_PRIVATE, size * 3, IPC_CREAT | 0600);
  if (shm.shmid < 0)
    return failure("shmget");
  shm.shmaddr = (char *)shmat(shm.shmid, nullptr, 0);
  shmctl(shm.shmid, IPC_RMID, nullptr);
  if (shm.shmaddr == (char *)-1 || !XShmAttach(d, &shm))
    return failure("shmat / XShmAttach");
  for (int i = 0; i < 3; ++i)
    raw[i].image->data = shm.shmaddr + i * size;
  XSync(d, False);
  av_log_set_level(AV_LOG_ERROR);
  auto codec = software ? nullptr : avcodec_find_encoder_by_name(
      vk ? "hevc_vulkan" : hevc ? "hevc_vaapi" : gpu ? "h264_vaapi" : "libx264");
  if (!software && !codec)
    return failure("avcodec_find_encoder");
  auto c = avcodec_alloc_context3(codec);
  if (!c)
    return failure("avcodec_alloc_context3");
  c->width = w;
  c->height = h;
  c->time_base = {1, fps};
  c->framerate = {fps, 1};
  // 按需请求关键帧。RADV 返回的 SPS 在 INT_MAX 下会超出 POC 位宽上限。
  c->gop_size = vk ? 65535 : hevc ? INT_MAX : fps * (gpu ? 2 : 10);
  c->max_b_frames = 0;
  const bool steady = hevc && gpu && !vk && access("use-vbr", F_OK) != 0;
  steadyRate = steady;
  // 本机 CBR 在启动及热调时会短时间连续输出大帧，限制硬件缓冲。
  const int vbvMs = steady ? steadyWindowMs : 60;
  // HEVC 的目标已由服务端从链路预算折算。缩短 VBV，减少连续大帧。
  auto setRate = [&](int rate) {
    c->bit_rate = rate * (gpu ? 1000000LL : 920000LL);
    c->rc_max_rate = steady ? c->bit_rate : gpu ? c->bit_rate * 12 / 10 : rate * 1000000LL;
    c->rc_buffer_size = gpu ? c->bit_rate / 4 : c->rc_max_rate / 45;
    if (hevc) c->rc_buffer_size = c->bit_rate * vbvMs / 1000;
  };
  setRate(mbps);
  c->colorspace = AVCOL_SPC_SMPTE170M;
  c->color_range = AVCOL_RANGE_MPEG;
  c->flags |= AV_CODEC_FLAG_LOW_DELAY;
  AVBufferRef *dev = nullptr;
  AVDictionary *opts = nullptr;
  const bool direct = hevc && gpu && !vk && access("no-direct", F_OK) != 0;
  const bool reuse = (direct || software) && access("no-damage", F_OK) != 0 && damage.init(d);
  const bool adaptive = direct && reuse && access("short-hevc-boost", F_OK) != 0 &&
                        access("no-hevc-boost", F_OK) != 0;
  const bool lowDelay = adaptive && access("depth-two", F_OK) != 0;
  // 本机 VA-API 的单帧提示允许超调。按初始链路预算设置，弱网降码率时
  // 仍由实时码控调整，避免把低预算下的关键帧压得过小。
  const int frameHint = direct && mbps >= 45 && access("no-frame-hint", F_OK) != 0
                            ? mbps * 2100 : 0;
  const bool cpuDirect = software && access("copy-i420", F_OK) != 0;
  CpuHEVC cpu;
  if (gpu) {
    if (hevc) thread(startHEVCBoost, adaptive).detach();
    if (vk) {
      // 只在本机 AMD 硬件驱动上启用，避免选中软件 Vulkan 设备。
      check(av_hwdevice_ctx_create(&dev, AV_HWDEVICE_TYPE_VULKAN, "RADV",
                                   nullptr, 0), "vulkan");
      if (!videoRate::attach(dev, mbps)) return failure("Vulkan Video control");
      c->pix_fmt = AV_PIX_FMT_VULKAN;
    } else {
      check(av_hwdevice_ctx_create(&dev, AV_HWDEVICE_TYPE_VAAPI,
                                   "/dev/dri/renderD128", nullptr, 0), "vaapi");
      c->pix_fmt = AV_PIX_FMT_VAAPI;
    }
    c->hw_frames_ctx = av_hwframe_ctx_alloc(dev);
    auto pool = (AVHWFramesContext *)c->hw_frames_ctx->data;
    pool->format = c->pix_fmt;
    pool->sw_format = AV_PIX_FMT_NV12;
    pool->width = w;
    pool->height = h;
    pool->initial_pool_size = 6;
    check(av_hwframe_ctx_init(c->hw_frames_ctx), "pool");
    // 直写和动态性能档同时启用时减少一帧排队。其余 HEVC 路径保留双缓冲。
    av_dict_set(&opts, "async_depth", hevc && !lowDelay ? "2" : "1", 0);
    if (vk) {
      av_dict_set(&opts, "tune", "ull", 0);
      av_dict_set(&opts, "usage", "stream", 0);
      av_dict_set(&opts, "content", "desktop", 0);
      av_dict_set(&opts, "quality", "1", 0);
    } else {
      av_dict_set(&opts, "aud", "1", 0);
      if (hevc) c->compression_level = 1;
      if (frameHint) av_dict_set_int(&opts, "max_frame_size", frameHint, 0);
    }
    if (hevc) {
      av_dict_set(&opts, "rc_mode", vk ? "vbr" : steady ? "CBR" : "VBR", 0);
      av_dict_set(&opts, "tier", "high", 0);
    }
    av_dict_set(&opts, "profile", hevc ? "main" : "constrained_baseline", 0);
    av_dict_set(&opts, "level", "5.2", 0);
  } else if (!software) {
    c->pix_fmt = AV_PIX_FMT_NV12;
    c->thread_count = 16;
    av_dict_set(&opts, "preset",
                string(argv[3]) == "fast" ? "superfast" : "ultrafast", 0);
    av_dict_set(&opts, "tune", "zerolatency", 0);
    av_dict_set(&opts, "profile", "baseline", 0);
    av_dict_set(&opts, "level", "5.2", 0);
    av_dict_set(&opts, "forced-idr", "1", 0);
    av_dict_set(&opts, "x264-params", "repeat-headers=1:scenecut=0:aud=1:qpmin=10", 0);
  }
  if (!software) check(avcodec_open2(c, codec, &opts), "open");
  fprintf(stderr, "capture %dx%d@%d %s %dM avx2=%d avx512bw=%d\n", w, h, fps,
          software ? "x265" : codec->name, mbps, !!libyuv::TestCpuFlag(libyuv::kCpuHasAVX2),
          !!libyuv::TestCpuFlag(libyuv::kCpuHasAVX512BW));
  fprintf(stderr, "capture_backend=xshm pipeline=parallel direct=%d damage=%d\n", direct, reuse);
  if (hevc && gpu)
    fprintf(stderr, "%s depth=%d %s rc=%s vbv_ms=%d gop=%d frame_hint=%d\n", codec->name, lowDelay ? 1 : 2,
            vk ? "quality=1 tune=ull" : "compression=1", steady ? "CBR" : "VBR", vbvMs, c->gop_size, frameHint);
  // Optional pipe extension. A standalone grab or a legacy parent gets the old header.
  const char *clockFlag = getenv("DESKLINK_CAPTURE_CLOCK");
  const bool stamp = clockFlag && !strcmp(clockFlag, "1");
  const char *shiftFlag = getenv("DESKLINK_ROW_SHIFT");
  const bool scroll = hevc && !vk && w < 16384 && h < 16384 &&
                      shiftFlag && strcmp(shiftFlag, "1") == 0;
  const char *bandFlag = getenv("DESKLINK_BANDS");
  const bool bands = scroll && software && w * h >= 3840 * 2160 &&
                     w % 10 == 0 && h % 10 == 0 && bandFlag && !strcmp(bandFlag, "1");
  if (bands) fprintf(stderr, "hevc_bands count=5\n");
  thread(convertFrames, direct ? c->hw_frames_ctx : nullptr, reuse, scroll, software, cpuDirect, bands).detach();
  const bool follow = software && reuse && access("no-event-clock", F_OK) != 0;
  fprintf(stderr, "capture_clock=%s\n", follow ? "damage" : "timer");
  thread(capture, d, follow).detach();
  // x265 只在主线程内使用。让首帧采集和转换覆盖编码器初始化，
  // 失败时直接结束采集进程，避免析构仍被后台线程使用的同步对象。
  if (software && !cpu.open(w, h, fps, mbps, cpuDirect))
    std::_Exit(failure("x265 open"));
  SceneCut scene;
  const bool cuts = software && access("no-scene-cut", F_OK) != 0;
  auto pkt = av_packet_alloc();
  auto hw = av_frame_alloc();
  int64_t seq = 0, bytes = 0;
  int count = 0;
  long cap = 0, conv = 0, enc = 0;
  auto report = Clock::now();
  vector<int> latency, readTimes;
  // 异步编码时当前拿到的是前一帧的包，按 PTS 找回采集时间。
  struct Timing {
    int64_t pts = -1;
    Clock::time_point start;
    CaptureStats stats;
    int capture, convert;
    RowShift rows;
  } history[8]{};
  int sceneRate = mbps;
  ScrollBudget scrollBudget;
  bool plain = !scroll;
  PayloadBudget payload;
  payload.reset(mbps);
  int maxBytes = 0, large = 0, padding = 0, shifted = 0;
  int submitMax = 0, gapMax = 0, slowSubmit = 0;
  int64_t output = 0;
  auto previous = Clock::time_point{};
  long readTotal = 0, cpuTotal = 0;
  int slotMax = 0, lateMax = 0, over = 0;
  latency.reserve(120);
  readTimes.reserve(120);
  for (;;) {
    {
      unique_lock<mutex> l(guard);
      cv.wait(l, [] { return ready != -1; });
      encoding = ready;
      ready = -1;
    }
    auto &s = slots[encoding];
    auto f = s.f;
    const bool directFrame = f->format == AV_PIX_FMT_VAAPI;
    auto t = Clock::now();
    if (gpu && f->format == AV_PIX_FMT_NV12) {
      av_frame_unref(hw);
      check(av_hwframe_get_buffer(c->hw_frames_ctx, hw, 0), "get_hw");
      check(av_hwframe_transfer_data(hw, f, 0), "upload");
      f = hw;
    }
    f->pts = seq++;
    history[f->pts % 8] = {f->pts, s.start, s.stats, s.capture, s.convert, s.rows};
    // 每条命令只有一字节，连续调码率只应用最后一次，关键帧请求单独合并。
    uint8_t commands[128];
    bool refresh = false;
    int rate = 0;
    int n = control ? read(STDIN_FILENO, commands, sizeof(commands)) : 0;
    for (int i = 0; i < n; ++i) {
      if (commands[i] == 1) refresh = true;
      if (commands[i] == 2 && scroll) disableScroll.store(true);
      if ((!gpu || hevc) && commands[i] >= (hevc ? 5 : 8) && commands[i] <= 160) rate = commands[i];
    }
    if (!plain && s.plain) {
      plain = refresh = true;
      scrollBudget = {};
      fprintf(stderr, "hevc_scroll disabled frame=%lld\n", (long long)seq);
    }
    if (rate && rate != mbps) {
      if (vk) {
        videoRate::requested = uint64_t(rate) * 1000000;
      } else {
        setRate(rate);
        if (hevc && gpu && !steady) pendingRate = rate;
      }
      mbps = rate;
      fprintf(stderr, "encoder_budget mbps=%d frame=%lld\n", mbps, (long long)seq);
    }
    if (steady || software) {
      const int desired = scroll ? scrollBudget.target(mbps,s.scrolling) : mbps;
      if (desired != sceneRate) {
        sceneRate = desired;
        if (steady) pendingRate = desired;
        payload.reset(desired);
        fprintf(stderr,"hevc_scene target=%d budget=%d scroll=%d frame=%lld\n",
                desired, mbps, scrollBudget.active, (long long)seq);
      }
    }
    // 强制关键帧会重新提交初始码控参数，必须在同一帧覆盖。
    if (hevc && gpu && !vk && refresh) pendingRate = steady ? payload.target : mbps;
    f->pict_type = refresh ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
    auto submitting = Clock::now();
    int ret = 0;
    // 按实际编码顺序更新历史。低预算不主动切换到关键帧，避免弱网峰值。
    const bool cut = cuts && scene.update(f->data[0], f->linesize[0], w, h, refresh) &&
                     mbps >= 35 && sceneRate >= 20;
    if (software)
      ret = cpu.send(f, pkt, sceneRate, refresh, s.scrolling || scrollBudget.active, cut);
    else check(avcodec_send_frame(c, f), "submit");
    if (hevc && pendingRate) return failure("VAAPI rate control not submitted");
    if (vk && seq > 1 && videoRate::requested != videoRate::applied)
      return failure("Vulkan rate control not submitted");
    int submit = us(submitting);
    if (cut && !ret)
      fprintf(stderr, "hevc_cut pts=%lld target=%d bytes=%d submit_ms=%.2f key=%d\n",
              (long long)f->pts, sceneRate, pkt->size, submit / 1000.,
              !!(pkt->flags & AV_PKT_FLAG_KEY));
    submitMax = max(submitMax, submit);
    slowSubmit += submit > 1000000 / fps;
    {
      lock_guard<mutex> l(guard);
      encoding = -1;
    }
    if (!software) ret = avcodec_receive_packet(c, pkt);
    if (ret == AVERROR(EAGAIN))
      continue;
    check(ret, "packet");
    enc += us(t);
    // 未提供 PTS 时按无 B 帧的输出顺序关联，统计异常不能中断桌面。
    bool valid = pkt->pts >= 0 && history[pkt->pts % 8].pts == pkt->pts;
    const auto &timing = history[(valid ? pkt->pts : output) % 8];
    ++output;
    const auto &stats = timing.stats;
    cap += timing.capture;
    conv += timing.convert;
    latency.push_back(us(timing.start));
    if (previous != Clock::time_point{}) gapMax = max(gapMax, us(previous));
    previous = Clock::now();
    readTimes.push_back(stats.xshm);
    readTotal += stats.xshm;
    cpuTotal += stats.cpu;
    lateMax = max(lateMax, stats.late);
    slotMax = max(slotMax, stats.slot);
    over += stats.xshm > 1000000 / fps;
    if (steady) {
      int useful = hevcPayloadSize(pkt->data, pkt->size);
      padding += pkt->size - useful;
      pkt->size = useful;
      if (int adjusted = payload.sample(useful, fps, sceneRate)) {
        pendingRate = adjusted;
        fprintf(stderr, "encoder_payload target=%d budget=%d frame=%lld\n",
                adjusted, sceneRate, (long long)seq);
      }
    }
    maxBytes = max(maxBytes, pkt->size);
    large += pkt->size > 200000;
    // 硬件异步出包时，位移必须与该包的 PTS 对应，不能取最新采集帧。
    uint8_t metadata[RowShift::seiSize];
    int extra = timing.rows.suffix(metadata);
    shifted += extra != 0;
    const uint64_t tick = chrono::duration_cast<chrono::microseconds>(
        timing.start.time_since_epoch()).count();
    uint32_t head[] = {htonl(pkt->size + extra),
                       htonl((pkt->flags & AV_PKT_FLAG_KEY) | (stamp ? 2 : 0)),
                       htonl(w), htonl(h), htonl(tick >> 32), htonl(uint32_t(tick))};
    const size_t header = stamp ? sizeof(head) : 16;
    if (fwrite(head, 1, header, stdout) != header ||
        fwrite(pkt->data, 1, pkt->size, stdout) != (size_t)pkt->size ||
        (extra && fwrite(metadata, 1, extra, stdout) != size_t(extra)) ||
        fflush(stdout))
      return 0;
    ++deliveredFrames;
    bytes += pkt->size + extra;
    av_packet_unref(pkt);
    if (++count == 120) {
      sort(latency.begin(), latency.end());
      sort(readTimes.begin(), readTimes.end());
      int dur = us(report);
      fprintf(stderr,
              "fps=%.2f Mbps=%.2f capture=%.2f convert=%.2f encode=%.2f "
              "p95=%.2f ms skipped=%d raw_skipped=%d\n",
              1e6 * count / dur, 8.0 * bytes / dur, cap / 120000.,
              conv / 120000., enc / 120000., latency[113] / 1000.,
              skipped.exchange(0), rawSkipped.exchange(0));
      if (hevc) {
        fprintf(stderr, "hevc_detail end_pts=%lld submit_max_ms=%.2f submit_over=%d/120 "
                        "packet_gap_max_ms=%.2f reused=%d surface=%s max_bytes=%d gt200k=%d "
                        "padding_removed=%d shifted=%d clock_lead_pct=%d damage_covered_total=%u\n", (long long)timing.pts,
                submitMax / 1000., slowSubmit, gapMax / 1000., reused.exchange(0),
                software ? "i420" : directFrame ? "direct" : "upload", maxBytes, large, padding, shifted, stats.lead, stats.covered);
        maxBytes = large = padding = shifted = 0;
      }
      submitMax = gapMax = slowSubmit = 0;
      // 每 120 帧至多一条慢采集诊断，不输出窗口名称或桌面内容。
      if (over || slotMax >= 1000 || lateMax >= 5000 || dur > 125000000 / fps) {
        fprintf(stderr, "capture_detail end_seq=%lld xshm_ms=%.2f xshm_p95_ms=%.2f "
                        "xshm_max_ms=%.2f xshm_cpu_ms=%.2f over_budget=%d/120 "
                        "slot_max_ms=%.2f start_late_max_ms=%.2f\n",
                (long long)seq, readTotal / 120000., readTimes[113] / 1000.,
                readTimes.back() / 1000., cpuTotal / 120000., over,
                slotMax / 1000., lateMax / 1000.);
      }
      readTimes.clear();
      readTotal = cpuTotal = 0;
      slotMax = lateMax = over = 0;
      latency.clear();
      count = 0;
      cap = conv = enc = bytes = 0;
      report = Clock::now();
    }
  }
}
