package org.desklink;

import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.media.Image;
import android.media.MediaFormat;
import android.view.Surface;
import android.view.SurfaceControl;

import java.nio.ByteBuffer;

// 仅处理软件解码的 YUV 帧。硬解继续直接输出到原 SurfaceView。
final class Preview {
    record Target(SurfaceControl parent, int width, int height, float scale) {}

    private static final int[] RATIOS = {2, 3, 4, 6};
    private SurfaceControl layer;
    private Surface surface;
    private Target target;
    private int width, height;
    private ByteBuffer scratch;
    private boolean hd, full;

    private static native boolean draw(
            Surface surface,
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
            surface = new Surface(layer);
            surface.setFrameRate(60, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT);
            int bytes = w == sw && h == sh ? 1 : w * h * 3 / 2;
            if (scratch == null || scratch.capacity() < bytes)
                scratch = ByteBuffer.allocateDirect(bytes);
        }
        try (SurfaceControl.Transaction t = new SurfaceControl.Transaction()) {
            t.setScale(layer, (float) next.width() / width, (float) next.height() / height)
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
        if (!draw(
                surface,
                scratch,
                width,
                height,
                crop.width(),
                crop.height(),
                p[0].getBuffer().slice(),
                p[0].getRowStride(),
                p[1].getBuffer().slice(),
                p[1].getRowStride(),
                p[2].getBuffer().slice(),
                p[2].getRowStride(),
                hd,
                full)) throw new IllegalStateException("窗口提交失败");
        return true;
    }

    void close() {
        if (surface != null) surface.release();
        if (layer != null) {
            try (SurfaceControl.Transaction t = new SurfaceControl.Transaction()) {
                t.reparent(layer, null).apply();
            } catch (IllegalStateException | IllegalArgumentException ignored) {
                // 父 Surface 已销毁时无需再移除子图层，仍然要释放本地引用。
            } finally {
                layer.release();
            }
        }
        layer = null;
        surface = null;
        target = null;
    }
}
