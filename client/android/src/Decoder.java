package org.desklink;

import android.media.*;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.SystemClock;
import android.util.Log;
import android.view.Choreographer;
import android.view.Surface;

import java.io.IOException;
import java.nio.ByteBuffer;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;

final class Decoder {
    private final Session owner;
    private final HandlerThread render =
            new HandlerThread("DeskLink-output", android.os.Process.THREAD_PRIORITY_DISPLAY);
    private Handler handler;
    private Pipeline active;
    private int width, height, failures;
    private boolean hevc, fallback, waitingForKey;
    private long refreshed;

    Decoder(Session session) {
        owner = session;
    }

    // 每代解码器独占索引队列。切换横竖屏或编码后，旧回调不能向新实例提交索引。
    private static final class Pipeline extends MediaCodec.Callback {
        final MediaCodec codec;
        final Surface output;
        final LinkedBlockingQueue<Integer> inputs = new LinkedBlockingQueue<>();
        final AtomicInteger shown = new AtomicInteger();
        volatile RuntimeException error;
        volatile boolean closed;
        volatile long lastOutput = SystemClock.elapsedRealtime();
        long start = lastOutput;
        int queued, timeouts, total;
        int pending = -1;
        long lastRelease;
        final Handler handler;
        final AtomicInteger coalesced = new AtomicInteger();

        Pipeline(MediaCodec c, Surface s, Handler handler) {
            codec = c;
            output = s;
            this.handler = handler;
        }

        public void onInputBufferAvailable(MediaCodec c, int index) {
            if (!closed) inputs.offer(index);
        }

        public void onOutputFormatChanged(MediaCodec c, MediaFormat f) {}

        public void onError(MediaCodec c, MediaCodec.CodecException e) {
            error = e;
        }

        public void onOutputBufferAvailable(MediaCodec c, int index, MediaCodec.BufferInfo info) {
            if (closed) return;
            try {
                // 正常到达的帧立即送显。突发时只保留一次待提交输出，避免排队多帧。
                lastOutput = SystemClock.elapsedRealtime();
                if (pending >= 0) {
                    c.releaseOutputBuffer(pending, false);
                    coalesced.incrementAndGet();
                    pending = index;
                    return;
                }
                pending = index;
                // 当提交至解码回调耗时已超过两帧时，按刷新信号限制积压，不追赶过期帧。
                if (System.nanoTime() / 1000 - info.presentationTimeUs > 33000) {
                    Choreographer.getInstance().postFrameCallback(vsync);
                } else {
                    long due = lastRelease + 12;
                    if (lastOutput >= due) present();
                    else handler.postAtTime(present, SystemClock.uptimeMillis() + due - lastOutput);
                }
            } catch (RuntimeException e) {
                if (!closed) error = e;
            }
        }

        private final Choreographer.FrameCallback vsync = time -> present();
        private final Runnable present = this::present;

        private void present() {
            if (closed || pending < 0) return;
            int index = pending;
            pending = -1;
            try {
                codec.releaseOutputBuffer(index, true);
                lastRelease = SystemClock.elapsedRealtime();
            } catch (RuntimeException e) {
                if (!closed) error = e;
            }
        }

        void report() {
            long now = SystemClock.elapsedRealtime();
            if (now - start < 3000) return;
            int count = shown.getAndSet(0);
            int fps = (int) Math.round(count * 1000.0 / (now - start));
            Log.i(
                    "DeskLink",
                    "video queued="
                            + queued
                            + " rendered="
                            + count
                            + " ms="
                            + (now - start)
                            + " fps="
                            + fps
                            + " inputTimeout="
                            + timeouts
                            + " coalesced="
                            + coalesced.getAndSet(0));
            queued = timeouts = 0;
            start = now;
        }
    }

    // Android AVC 需要独立的 SPS/PPS，HEVC 将三个参数集合并在 csd-0。
    private void parameters(MediaFormat f, ByteBuffer d) throws IOException {
        ByteBuffer[] sets = new ByteBuffer[3];
        int pos = -1, type = -1, limit = d.limit();
        for (int i = 0; i <= limit; i++) {
            if (i < limit
                    && (i + 3 >= limit || d.get(i) != 0 || d.get(i + 1) != 0 || d.get(i + 2) != 1))
                continue;
            int end = i;
            if (end < limit && end > 0 && d.get(end - 1) == 0) end--;
            if (type >= (hevc ? 0 : 1) && type < 3 && end > pos && end - pos < 65536) {
                ByteBuffer param = ByteBuffer.allocate(end - pos + 4);
                param.putInt(1).put(d.slice(pos, end - pos)).flip();
                sets[type] = param;
            }
            if (i == limit || (sets[1] != null && sets[2] != null && (!hevc || sets[0] != null)))
                break;
            pos = i + 3;
            type = hevc ? ((d.get(pos) >> 1) & 63) - 32 : (d.get(pos) & 31) - 6;
            i += 2;
        }
        if (sets[1] == null || sets[2] == null || (hevc && sets[0] == null))
            throw new IOException("关键帧缺少视频参数");
        if (hevc) {
            ByteBuffer csd =
                    ByteBuffer.allocate(
                            sets[0].remaining() + sets[1].remaining() + sets[2].remaining());
            for (ByteBuffer b : sets) csd.put(b);
            f.setByteBuffer("csd-0", csd.flip());
        } else {
            f.setByteBuffer("csd-0", sets[1]);
            f.setByteBuffer("csd-1", sets[2]);
        }
    }

    private void start(ByteBuffer frame, Surface surface) throws IOException {
        String mime = hevc ? "video/hevc" : "video/avc";
        MediaFormat f = MediaFormat.createVideoFormat(mime, width, height);
        String name = null;
        boolean low = false, hardware = false, sixty = false;
        int best = -1;
        for (MediaCodecInfo c : new MediaCodecList(MediaCodecList.REGULAR_CODECS).getCodecInfos()) {
            if (c.isEncoder() || c.isAlias()) continue;
            try {
                MediaCodecInfo.CodecCapabilities cap = c.getCapabilitiesForType(mime);
                if (!cap.isFormatSupported(f)) continue;
                boolean fast =
                        cap.getVideoCapabilities().areSizeAndRateSupported(width, height, 60);
                boolean ll =
                        cap.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency);
                int score = (c.isHardwareAccelerated() ? 8 : 0) + (fast ? 4 : 0) + (ll ? 2 : 0);
                if (score <= best) continue;
                best = score;
                name = c.getName();
                hardware = c.isHardwareAccelerated();
                sixty = fast;
                low = ll;
            } catch (IllegalArgumentException ignored) {
            }
        }
        if (name == null) throw new IOException("设备不支持 " + mime + " " + width + "×" + height);
        if (handler == null) {
            render.start();
            handler = new Handler(render.getLooper());
        }
        parameters(f, frame);
        if (failures == 0) {
            if (low) f.setInteger(MediaFormat.KEY_LOW_LATENCY, 1);
            f.setInteger(MediaFormat.KEY_OPERATING_RATE, 60);
            f.setInteger(MediaFormat.KEY_FRAME_RATE, 60);
            f.setInteger(MediaFormat.KEY_PRIORITY, 0);
        }
        f.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, Math.max(frame.remaining(), 2 << 20));
        MediaCodec c = MediaCodec.createByCodecName(name);
        Pipeline p = active = new Pipeline(c, surface, handler);
        c.setCallback(p, handler);
        c.configure(f, surface, null, 0);
        c.setOnFrameRenderedListener((codec, pts, nanos) -> p.shown.incrementAndGet(), handler);
        c.start();
        Log.i(
                "DeskLink",
                "decoder="
                        + name
                        + " size="
                        + width
                        + "x"
                        + height
                        + " hw="
                        + hardware
                        + " supports60="
                        + sixty
                        + " lowLatency="
                        + (low && failures == 0));
        owner.videoSize(width, height);
    }

    private void release() {
        Pipeline p = active;
        active = null;
        if (p != null) {
            p.closed = true;
            try {
                p.codec.release();
            } catch (RuntimeException ignored) {
            }
        }
        waitingForKey = false;
    }

    void close() {
        release();
        if (handler != null) render.quitSafely();
    }

    private void refresh() {
        long now = SystemClock.elapsedRealtime();
        if (now - refreshed >= 210) {
            owner.command("\"Refresh\"");
            refreshed = now;
        }
    }

    private void failed(Exception e, Surface s) throws IOException {
        release();
        if (s != owner.surface || s == null || !s.isValid()) return;
        Log.w("DeskLink", "decoder failed " + e.getClass().getSimpleName());
        if (++failures < 2) {
            refresh();
            return;
        }
        if (!hevc) throw new IOException("H.264 解码失败 · " + e.getMessage());
        fallback = true;
        failures = 0;
        owner.command("{\"Codec\":\"fast\"}");
        owner.status("H.265 解码不可用，切换到 H.264");
    }

    // ByteBuffer 引用 Rust 当前帧，仅在本方法内使用，绝不交给异步回调。
    void frame(long handle, ByteBuffer data, int w, int h, boolean h265, boolean key)
            throws IOException, InterruptedException {
        Surface s = owner.surface;
        if (s == null || !s.isValid() || (fallback && h265)) return;
        if (!h265) fallback = false;
        if (width != w || height != h || hevc != h265 || (active != null && active.output != s)) {
            release();
            failures = 0;
            width = w;
            height = h;
            hevc = h265;
        }
        try {
            if ((active == null || waitingForKey) && !key) {
                refresh();
                return;
            }
            if (active == null) start(data, s);
            Pipeline p = active;
            // 等候空闲输入时仍然及时发出触控命令。瞬间超载由 Rust 的有界帧队列处理。
            long deadline = SystemClock.elapsedRealtime() + 120;
            Integer id;
            while ((id = p.inputs.poll(4, TimeUnit.MILLISECONDS)) == null) {
                owner.pump(handle);
                if (p.error != null) throw p.error;
                if (SystemClock.elapsedRealtime() >= deadline) {
                    p.timeouts++;
                    waitingForKey = true;
                    refresh();
                    return;
                }
            }
            waitingForKey = false;
            ByteBuffer input = p.codec.getInputBuffer(id);
            int size = data.remaining();
            if (input == null || input.capacity() < size) throw new IOException("视频帧过大");
            input.clear().put(data);
            p.codec.queueInputBuffer(
                    id,
                    0,
                    size,
                    System.nanoTime() / 1000,
                    key ? MediaCodec.BUFFER_FLAG_KEY_FRAME : 0);
            p.queued++;
            if (++p.total >= 30) failures = 0;
        } catch (IOException | RuntimeException e) {
            failed(e, s);
        }
    }

    void check() throws IOException {
        Pipeline p = active;
        if (p == null) return;
        if (p.output != owner.surface || !p.output.isValid()) {
            release();
            return;
        }
        if (p.error != null) {
            failed(p.error, p.output);
            return;
        }
        p.report();
        if (SystemClock.elapsedRealtime() - p.lastOutput > 2500) {
            release();
            refresh();
        }
    }
}
