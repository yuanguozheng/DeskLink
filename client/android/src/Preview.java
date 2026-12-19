package org.desklink;

import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.hardware.HardwareBuffer;
import android.hardware.SyncFence;
import android.media.Image;
import android.media.MediaFormat;
import android.view.Surface;
import android.view.SurfaceControl;

import java.nio.ByteBuffer;
import java.time.Duration;
import java.util.function.Consumer;

// 仅处理软件解码的 YUV 帧。硬解继续直接输出到原 SurfaceView。
final class Preview {
    record Target(SurfaceControl parent, int width, int height, float scale) {}

    private static final int[] RATIOS = {2, 3, 4, 6};
    private SurfaceControl layer;
    private final Slot[] slots = new Slot[3];
    private int misses;

    // 合成器异步归还缓冲区，只有栅栏已经发出信号才可以覆盖。切换尺寸后迟到的回调只关闭自己的栅栏。
    private static final class Slot implements Consumer<SyncFence> {
        final HardwareBuffer buffer;
        private boolean busy;
        final Thread render = Thread.currentThread();
        private SyncFence fence;

        Slot(int width, int height) {
            buffer =
                    HardwareBuffer.create(
                            width,
                            height,
                            HardwareBuffer.RGBA_8888,
                            1,
                            HardwareBuffer.USAGE_COMPOSER_OVERLAY
                                    | HardwareBuffer.USAGE_GPU_SAMPLED_IMAGE
                                    | HardwareBuffer.USAGE_CPU_WRITE_OFTEN);
        }

        synchronized boolean acquire() {
            if (busy) return false;
            if (fence != null) {
                if (fence.isValid() && !fence.await(Duration.ZERO)) return false;
                fence.close();
                fence = null;
            }
            busy = true;
            return true;
        }

        public synchronized void accept(SyncFence release) {
            if (buffer.isClosed()) {
                if (release != null) release.close();
                return;
            }
            fence = release;
            busy = false;
            java.util.concurrent.locks.LockSupport.unpark(render);
        }

        synchronized void close() {
            if (fence != null) fence.close();
            buffer.close();
        }
    }

    private Target target;
    private int width, height;
    private ByteBuffer scratch, chromaU, chromaV;
    private boolean hd, full;

    private static native boolean enableBackPressure(SurfaceControl layer);

    private static native boolean scale(
            ByteBuffer scratch,
            int w,
            int h,
            int sw,
            int sh,
            ByteBuffer y,
            int sy,
            ByteBuffer u,
            int su,
            ByteBuffer v,
            int sv);

    private static native boolean draw(
            HardwareBuffer surface,
            int w,
            int h,
            ByteBuffer y,
            int sy,
            ByteBuffer u,
            int su,
            ByteBuffer v,
            int sv,
            boolean hd,
            boolean full);

    void format(MediaFormat f) {
        hd =
                f.getInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT601_NTSC)
                        == MediaFormat.COLOR_STANDARD_BT709;
        full =
                f.getInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED)
                        == MediaFormat.COLOR_RANGE_FULL;
    }

    private void prepare(Target next, int sw, int sh) {
        // 以 1/4 倍为步长向上取整，缩放手势期间避免逐帧重建缓冲区。
        float scale = (float) Math.ceil(next.scale() * 4) / 4;
        int w = Math.min(sw, ((int) Math.ceil(next.width() * scale) + 15) & ~15);
        int h = Math.min(sh, ((int) Math.ceil(next.height() * scale) + 1) & ~1);
        // 对齐 libyuv 的 NEON/SSSE3 整数缩放核，选择不低于显示尺寸的最近一档。
        for (int ratio : RATIOS) {
            int x = sw * ratio / 8, y = sh * ratio / 8;
            if (x >= w
                    && y >= h
                    && (x | y) % 2 == 0
                    && x * 8 == sw * ratio
                    && y * 8 == sh * ratio) {
                w = x;
                h = y;
                break;
            }
        }
        if (layer == null || target.parent() != next.parent() || width != w || height != h) {
            close();
            width = w;
            height = h;
            layer =
                    new SurfaceControl.Builder()
                            .setName("DeskLinkPreview")
                            .setParent(next.parent())
                            .setFormat(PixelFormat.RGBA_8888)
                            .setOpaque(true)
                            .setBufferSize(w, h)
                            .build();
            if (!enableBackPressure(layer)) throw new IllegalStateException("图层不支持");
            for (int i = 0; i < slots.length; i++) slots[i] = new Slot(w, h);
            int pixels = w * h;
            int bytes = pixels * 3 / 2;
            if (w != sw || h != sh) {
                if (scratch == null || scratch.capacity() < bytes)
                    scratch = ByteBuffer.allocateDirect(bytes);
                chromaU = scratch.slice(pixels, pixels / 4);
                chromaV = scratch.slice(pixels + pixels / 4, pixels / 4);
            }
        }
        try (SurfaceControl.Transaction t = new SurfaceControl.Transaction()) {
            t.setScale(layer, (float) next.width() / width, (float) next.height() / height)
                    .setFrameRate(layer, 60, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT)
                    .setLayer(layer, 1)
                    .setVisibility(layer, true)
                    .apply();
        }
        target = next;
    }

    boolean present(Target next, Image image) {
        if (next == null || !next.parent().isValid()) return false;
        if (image == null) throw new IllegalStateException("无软件解码图像");
        Rect crop = image.getCropRect();
        if (crop.left != 0
                || crop.top != 0
                || crop.width() <= 0
                || crop.height() <= 0
                || crop.width() > 16384
                || crop.height() > 16384) throw new IllegalStateException("不支持的解码裁切");
        Image.Plane[] p = image.getPlanes();
        if (p.length != 3
                || p[0].getPixelStride() != 1
                || p[1].getPixelStride() != 1
                || p[2].getPixelStride() != 1) throw new IllegalStateException("非平面 YUV");
        if (target != next) prepare(next, crop.width(), crop.height());
        // 缩放只写入私有内存，与上一帧合成并行。原尺寸直接使用解码器平面。
        ByteBuffer y = p[0].getBuffer().slice(),
                u = p[1].getBuffer().slice(),
                v = p[2].getBuffer().slice();
        int sy = p[0].getRowStride(), su = p[1].getRowStride(), sv = p[2].getRowStride();
        if (width != crop.width() || height != crop.height()) {
            if (!scale(scratch, width, height, crop.width(), crop.height(), y, sy, u, su, v, sv))
                throw new IllegalStateException("缩放失败");
            y = scratch;
            u = chromaU;
            v = chromaV;
            sy = width;
            su = sv = width / 2;
        }
        // 优先使用已归还的缓冲区。释放回调唤醒线程，栅栏稍晚完成时按短间隔复查。
        Slot chosen = null;
        long deadline = System.nanoTime() + 2_500_000;
        while (true) {
            for (Slot slot : slots)
                if (slot.acquire()) {
                    chosen = slot;
                    break;
                }
            if (chosen != null || System.nanoTime() >= deadline) break;
            java.util.concurrent.locks.LockSupport.parkNanos(500_000);
        }
        if (chosen == null) {
            // 回调或栅栏长期不推进时，触发既有的系统直出回退，避免持续黑屏。
            if (++misses >= 10) throw new IllegalStateException("合成器未归还缓冲区");
            return false;
        }
        misses = 0;
        if (!draw(chosen.buffer, width, height, y, sy, u, su, v, sv, hd, full))
            throw new IllegalStateException("窗口提交失败");
        try (SurfaceControl.Transaction t = new SurfaceControl.Transaction()) {
            t.setBuffer(layer, chosen.buffer, null, chosen).apply();
        }
        return true;
    }

    void close() {
        for (int i = 0; i < slots.length; i++)
            if (slots[i] != null) {
                slots[i].close();
                slots[i] = null;
            }
        if (layer != null) {
            try (SurfaceControl.Transaction t = new SurfaceControl.Transaction()) {
                t.reparent(layer, null).apply();
            } catch (IllegalStateException | IllegalArgumentException ignored) {
                // 父图层在旋转或退后台时可能已销毁。
            } finally {
                layer.release();
            }
        }
        layer = null;
        target = null;
        misses = 0;
    }
}
