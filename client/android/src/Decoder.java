package org.desklink;

import android.media.*;
import android.os.Build;
import android.os.SystemClock;
import android.util.Log;
import android.view.Surface;

import java.io.IOException;
import java.nio.ByteBuffer;

final class Decoder {
    private final Session owner;
    private final MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
    private MediaCodec codec;
    private Surface output;
    private int width, height, failures;
    private boolean hevc, fallback, waitingForKey;
    private long refreshed, lastOutput;
    private int rendered;

    Decoder(Session session) {
        owner = session;
    }

    // 由首个关键帧提取带起始码的 VPS/SPS/PPS，兼容要求显式 csd 的设备。
    static void parameters(MediaFormat format, byte[] d, boolean hevc) throws IOException {
        byte[][] sets = new byte[3][];
        int pos = -1, type = -1;
        for (int i = 0; i <= d.length; i++) {
            if (i < d.length && (i + 3 >= d.length || d[i] != 0 || d[i + 1] != 0 || d[i + 2] != 1))
                continue;
            int end = i;
            if (end < d.length && end > 0 && d[end - 1] == 0) end--;
            if (type >= 0 && type < 3 && end > pos && end - pos < 65536) {
                byte[] param = new byte[end - pos + 4];
                param[3] = 1;
                System.arraycopy(d, pos, param, 4, end - pos);
                sets[type] = param;
            }
            if (i == d.length || sets[2] != null) break;
            pos = i + 3;
            type = hevc ? ((d[pos] >> 1) & 63) - 32 : (d[pos] & 31) - 6;
            i += 2;
        }
        if (sets[1] == null || sets[2] == null || (hevc && sets[0] == null))
            throw new IOException("关键帧缺少视频参数");
        if (hevc) {
            ByteBuffer csd = ByteBuffer.allocate(sets[0].length + sets[1].length + sets[2].length);
            for (byte[] set : sets) csd.put(set);
            csd.flip();
            format.setByteBuffer("csd-0", csd);
        } else {
            format.setByteBuffer("csd-0", ByteBuffer.wrap(sets[1]));
            format.setByteBuffer("csd-1", ByteBuffer.wrap(sets[2]));
        }
    }

    private void start(byte[] frame) throws IOException {
        String mime = hevc ? "video/hevc" : "video/avc";
        MediaFormat f = MediaFormat.createVideoFormat(mime, width, height);
        String name = null;
        boolean low = false;
        for (MediaCodecInfo c : new MediaCodecList(MediaCodecList.REGULAR_CODECS).getCodecInfos()) {
            if (c.isEncoder()) continue;
            try {
                MediaCodecInfo.CodecCapabilities caps = c.getCapabilitiesForType(mime);
                if (!caps.isFormatSupported(f)) continue;
                boolean hw = Build.VERSION.SDK_INT < 29 || c.isHardwareAccelerated();
                if (name != null && !hw) continue;
                name = c.getName();
                low = Build.VERSION.SDK_INT >= 30 && caps.isFeatureSupported("low-latency");
                if (hw) break;
            } catch (IllegalArgumentException ignored) {
            }
        }
        if (name == null) throw new IOException("设备不支持 " + mime + " " + width + "×" + height);
        parameters(f, frame, hevc);
        if (low && failures == 0) f.setInteger("low-latency", 1);
        f.setInteger(MediaFormat.KEY_PRIORITY, 0);
        f.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, Math.max(frame.length, 2 << 20));
        codec = MediaCodec.createByCodecName(name);
        codec.configure(f, output, null, 0);
        codec.start();
        lastOutput = SystemClock.elapsedRealtime();
        Log.i("DeskLink", "decoder=" + name + " size=" + width + "x" + height);
        owner.videoSize(width, height);
    }

    void release() {
        if (codec != null) {
            try {
                codec.release();
            } catch (RuntimeException ignored) {
            }
            codec = null;
        }
        rendered = 0;
        waitingForKey = false;
    }

    private void refresh() {
        long now = SystemClock.elapsedRealtime();
        if (now - refreshed >= 650) {
            owner.command("\"Refresh\"");
            refreshed = now;
        }
    }

    private void failed(Exception e) throws IOException {
        release();
        if (output != owner.surface || output == null || !output.isValid()) return;
        Log.w(
                "DeskLink",
                "decoder failed " + e.getClass().getSimpleName() + " reason=" + e.getMessage());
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

    void frame(byte[] bytes, int w, int h, boolean h265, boolean key) throws IOException {
        Surface s = owner.surface;
        if (s == null || !s.isValid() || (fallback && h265)) return;
        if (!h265) fallback = false;
        if (width != w || height != h || hevc != h265 || s != output) {
            release();
            failures = 0;
            output = s;
            width = w;
            height = h;
            hevc = h265;
        }
        try {
            if (codec == null) {
                if (!key) {
                    refresh();
                    return;
                }
                start(bytes);
            }
            if (waitingForKey && !key) {
                refresh();
                return;
            }
            // 暂无输入缓冲并不表示解码器失效。等候期间持续释放输出，避免两端互相阻塞。
            long deadline = SystemClock.elapsedRealtime() + (rendered < 12 ? 80 : 32);
            int id;
            while ((id = codec.dequeueInputBuffer(1500)) < 0) {
                drain();
                if (codec == null) return;
                if (SystemClock.elapsedRealtime() >= deadline) {
                    waitingForKey = true;
                    refresh();
                    return;
                }
            }
            waitingForKey = false;
            ByteBuffer b = codec.getInputBuffer(id);
            if (b == null || b.capacity() < bytes.length) throw new IOException("视频帧过大");
            b.clear();
            b.put(bytes);
            codec.queueInputBuffer(
                    id,
                    0,
                    bytes.length,
                    System.nanoTime() / 1000,
                    key ? MediaCodec.BUFFER_FLAG_KEY_FRAME : 0);
        } catch (IOException | RuntimeException e) {
            failed(e);
        }
    }

    void drain() throws IOException {
        if (codec == null) return;
        if (output != owner.surface || !output.isValid()) {
            release();
            return;
        }
        try {
            int latest = -1;
            while (true) {
                int id = codec.dequeueOutputBuffer(info, 0);
                if (id == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) continue;
                if (id < 0) break;
                // 解码保持参考链完整，遇到积压时只展示最新输出。
                if (latest >= 0) codec.releaseOutputBuffer(latest, false);
                latest = id;
            }
            long now = SystemClock.elapsedRealtime();
            if (latest >= 0) {
                codec.releaseOutputBuffer(latest, true);
                if (++rendered == 1) Log.i("DeskLink", "first output to Surface");
                if (rendered == 120) Log.i("DeskLink", "output count=120");
                if (rendered >= 30) failures = 0;
                lastOutput = now;
            } else if (now - lastOutput > 2500) {
                release();
                refresh();
            }
        } catch (RuntimeException e) {
            failed(e);
        }
    }
}
