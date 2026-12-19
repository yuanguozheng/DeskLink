package org.desklink;

import android.media.*;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.PowerManager;
import android.os.SystemClock;
import android.util.Log;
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
    private DecodePolicy policy = new DecodePolicy(DecodePolicy.AUTO);
    private boolean switching, previewFailed;

    Decoder(Session session) {
        owner = session;
    }

    // 每代解码器独占索引队列。切换横竖屏或编码后，旧回调不能向新实例提交索引。
    private final class Pipeline extends MediaCodec.Callback {
        final MediaCodec codec;
        final Surface output;
        final LinkedBlockingQueue<Integer> inputs = new LinkedBlockingQueue<>();
        final AtomicInteger shown = new AtomicInteger();
        volatile RuntimeException error;
        volatile boolean closed;
        volatile long lastOutput = SystemClock.elapsedRealtime();
        long start = lastOutput;
        boolean hardware, software, alternative;
        Preview preview;
        final DecodePolicy.Window window = new DecodePolicy.Window();
        int queued, timeouts, total, keys, superseded;
        long waitUs, maxWaitUs;
        private long decodeUs, maxDecodeUs, heldUs, releaseUs, pendingUs;
        private int outputCount, releaseCount;

        // 同一单调时钟，区分等输入、硬解队列、应用等待送显和 release 调用耗时。
        private synchronized void decoded(long pts) {
            window.output(pts);
            notifyAll();
            outputCount++;
            long duration = System.nanoTime() / 1000 - pts;
            decodeUs += duration;
            maxDecodeUs = Math.max(maxDecodeUs, duration);
        }

        private synchronized void released(long before) {
            releaseCount++;
            heldUs += before - pendingUs;
            releaseUs += System.nanoTime() / 1000 - before;
        }

        private synchronized String timings(int fps, boolean restricted) {
            long wait = waitUs / Math.max(1, queued), decode = decodeUs / Math.max(1, outputCount);
            String msg =
                    " superseded="
                            + superseded
                            + " keys="
                            + keys
                            + " waitUs="
                            + wait
                            + " decodeUs="
                            + decode
                            + " maxWaitUs="
                            + maxWaitUs
                            + " maxDecodeUs="
                            + maxDecodeUs
                            + " holdUs="
                            + heldUs / Math.max(1, releaseCount)
                            + " releaseUs="
                            + releaseUs / Math.max(1, releaseCount);
            waitUs = decodeUs = heldUs = releaseUs = 0;
            maxWaitUs = maxDecodeUs = 0;
            outputCount = releaseCount = keys = superseded = 0;
            if (!switching && (hardware && alternative || software && policy.software())) {
                if (policy.sample(fps, wait, decode, restricted)) requestSwitch();
            }
            return msg;
        }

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

        public void onOutputFormatChanged(MediaCodec c, MediaFormat f) {
            if (preview != null) preview.format(f);
        }

        public void onError(MediaCodec c, MediaCodec.CodecException e) {
            error = e;
        }

        public void onOutputBufferAvailable(MediaCodec c, int index, MediaCodec.BufferInfo info) {
            if (closed) return;
            try {
                // 正常到达的帧立即送显。突发时只保留一次待提交输出，避免排队多帧。
                lastOutput = SystemClock.elapsedRealtime();
                decoded(info.presentationTimeUs);
                pendingUs = System.nanoTime() / 1000;
                if (pending >= 0) {
                    c.releaseOutputBuffer(pending, false);
                    coalesced.incrementAndGet();
                    pending = index;
                    return;
                }
                pending = index;
                // 预览图层由合成器归还缓冲区控制节奏，避免再等一次定时器。系统直出仍合并突发帧。
                long due = lastRelease + 14;
                if (preview != null || lastOutput >= due) present();
                else handler.postAtTime(present, SystemClock.uptimeMillis() + due - lastOutput);
            } catch (RuntimeException e) {
                if (!closed) error = e;
            }
        }

        private final Runnable present = this::present;

        private void present() {
            if (closed || pending < 0) return;
            int index = pending;
            pending = -1;
            try {
                // 起点到起点限速，缩放和入队本身的耗时已经包含在帧预算里。
                lastRelease = SystemClock.elapsedRealtime();
                long before = System.nanoTime() / 1000;
                if (preview == null) codec.releaseOutputBuffer(index, true);
                else
                    synchronized (preview) {
                        if (closed) return;
                        // getOutputImage 的直接内存归 MediaCodec 所有，提交完成前禁止会话线程释放它。
                        try (Image image = codec.getOutputImage(index)) {
                            if (preview.present(owner.previewTarget, image))
                                shown.incrementAndGet();
                            else coalesced.incrementAndGet();
                        } finally {
                            codec.releaseOutputBuffer(index, false);
                        }
                    }
                released(before);
            } catch (RuntimeException e) {
                if (!closed) error = e;
            }
        }

        void report() {
            long now = SystemClock.elapsedRealtime();
            if (now - start < 3000) return;
            // 查询电源和温控会跨进程，不能持有解码回调的统计锁。
            PowerManager power = owner.power;
            boolean restricted =
                    power.isPowerSaveMode()
                            || power.getCurrentThermalStatus()
                                    >= PowerManager.THERMAL_STATUS_MODERATE;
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
                            + coalesced.getAndSet(0)
                            + timings(fps, restricted));
            owner.performance(hardware, fps);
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
        boolean low = false, hardware = false, sixty = false, software = false, hasSoftware = false;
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
                hasSoftware |= c.isSoftwareOnly();
                int score = (c.isHardwareAccelerated() ? 8 : 0) + (fast ? 4 : 0) + (ll ? 2 : 0);
                if (policy.software() && c.isSoftwareOnly()) score += 16;
                if (score <= best) continue;
                best = score;
                name = c.getName();
                hardware = c.isHardwareAccelerated();
                software = c.isSoftwareOnly();
                sixty = fast;
                low = ll;
            } catch (IllegalArgumentException ignored) {
            }
        }
        if (name == null) throw new IOException("设备不支持 " + mime + " " + width + "×" + height);
        if (policy.software() && !software) {
            policy.reject();
            owner.status("当前分辨率无系统软件解码器，使用首选解码器");
        }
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
        p.hardware = hardware;
        p.software = software;
        p.alternative = hasSoftware;
        c.setCallback(p, handler);
        if (software && !previewFailed) {
            p.preview = new Preview();
            f.setInteger(
                    MediaFormat.KEY_COLOR_FORMAT,
                    MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible);
        }
        c.configure(f, p.preview == null ? surface : null, null, 0);
        if (p.preview == null)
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
                        + " preview="
                        + (p.preview != null)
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
            if (p.preview != null)
                synchronized (p.preview) {
                    p.preview.close();
                }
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

    // 先请求关键帧，等到可以独立解码的画面到达再释放旧实例。
    private void requestSwitch() {
        switching = true;
        Log.i("DeskLink", "decoder switch software=" + policy.software());
        refresh();
    }

    private void failed(Exception e, Surface s) throws IOException {
        boolean retryDirect = active != null && active.preview != null;
        release();
        if (retryDirect && s != null && s == owner.surface && s.isValid()) {
            previewFailed = true;
            Log.w(
                    "DeskLink",
                    "preview fallback " + e.getClass().getSimpleName() + " " + e.getMessage());
            refresh();
            return;
        }
        if (s != owner.surface || s == null || !s.isValid()) return;
        Log.w("DeskLink", "decoder failed " + e.getClass().getSimpleName());
        if (policy.software()) {
            policy.reject();
            switching = false;
            owner.status("备选解码器不可用，恢复首选解码器");
            refresh();
            return;
        }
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
    void frame(long handle, ByteBuffer data, int w, int h, boolean h265, boolean key, int ageUs)
            throws IOException, InterruptedException {
        long readyUs = System.nanoTime() / 1000 - ageUs;
        Surface s = owner.surface;
        if (s == null || !s.isValid() || (fallback && h265)) return;
        if (!h265) fallback = false;
        boolean formatChanged = width != w || height != h || hevc != h265;
        if (formatChanged || owner.decodePreference != policy.preference) {
            policy = new DecodePolicy(owner.decodePreference);
            if (!formatChanged && active != null) requestSwitch();
        }
        if (formatChanged || (switching && key) || (active != null && active.output != s)) {
            switching = false;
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
            long start = SystemClock.elapsedRealtime();
            while (true) {
                synchronized (p) {
                    if (!p.window.waitForOutput(SystemClock.elapsedRealtime() - start)) break;
                    p.wait(4);
                }
                owner.pump(handle);
                if (p.error != null) throw p.error;
            }
            long deadline = start + 120;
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
            // Rust 出队之后仍可能阻塞。仅当队首已是完整关键帧时才可越过手里的帧。
            if (Session.keyPending(handle)) {
                p.inputs.offer(id);
                p.superseded++;
                return;
            }
            waitingForKey = false;
            ByteBuffer input = p.codec.getInputBuffer(id);
            int size = data.remaining();
            if (input == null || input.capacity() < size) throw new IOException("视频帧过大");
            input.clear().put(data);
            long pts = System.nanoTime() / 1000;
            synchronized (p) {
                p.window.submitted(pts);
            }
            p.waitUs += pts - readyUs;
            p.maxWaitUs = Math.max(p.maxWaitUs, pts - readyUs);
            if (key) p.keys++;
            p.codec.queueInputBuffer(id, 0, size, pts, key ? MediaCodec.BUFFER_FLAG_KEY_FRAME : 0);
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
        if (switching) refresh();
        p.report();
        if (SystemClock.elapsedRealtime() - p.lastOutput > 2500) {
            if (policy.software()) policy.reject();
            release();
            refresh();
        }
    }
}
