package org.desklink;

import android.view.*;
import android.widget.FrameLayout;

// 在未缩放的父坐标系识别手势。子视图收到的触点会由 Android 按逆变换还原。
final class Viewport extends FrameLayout {
    private final Screen screen;
    private final float slop;
    private float initial, previous, x, y;
    private boolean moving;

    Viewport(Main ui, Screen screen) {
        super(ui);
        this.screen = screen;
        slop = ViewConfiguration.get(ui).getScaledTouchSlop() * 2;
        addView(screen, new LayoutParams(-1, -1, Gravity.CENTER));
        setClipChildren(true);
    }

    @Override
    protected void onSizeChanged(int w, int h, int oldW, int oldH) {
        super.onSizeChanged(w, h, oldW, oldH);
        resetZoom();
    }

    void resetZoom() {
        moving = false;
        screen.setScaleX(1);
        screen.setScaleY(1);
        screen.updateTarget();
        screen.setTranslationX(0);
        screen.setTranslationY(0);
    }

    private float bound(float center, float span) {
        float limit = Math.max(0, span / 2);
        return Math.min(limit, Math.max(-limit, center));
    }

    private void zoom(float next, float cx, float cy) {
        float scale = Math.max(1, Math.min(6, next));
        float ratio = scale / screen.getScaleX();
        float tx = cx + (screen.getTranslationX() - x) * ratio;
        float ty = cy + (screen.getTranslationY() - y) * ratio;
        screen.setScaleX(scale);
        screen.setScaleY(scale);
        screen.updateTarget();
        screen.setTranslationX(bound(tx, screen.getWidth() * scale - getWidth()));
        screen.setTranslationY(bound(ty, screen.getHeight() * scale - getHeight()));
    }

    @Override
    public boolean onInterceptTouchEvent(MotionEvent e) {
        if (e.getActionMasked() == MotionEvent.ACTION_DOWN) moving = false;
        return moving;
    }

    @Override
    public boolean onTouchEvent(MotionEvent e) {
        return true;
    }

    @Override
    public boolean dispatchTouchEvent(MotionEvent e) {
        if (e.getPointerCount() == 2) {
            float cx = (e.getX(0) + e.getX(1) - getWidth()) / 2;
            float cy = (e.getY(0) + e.getY(1) - getHeight()) / 2;
            float span = (float) Math.hypot(e.getX(0) - e.getX(1), e.getY(0) - e.getY(1));
            if (e.getActionMasked() == MotionEvent.ACTION_POINTER_DOWN) {
                initial = previous = span;
                moving = screen.getScaleX() > 1;
            } else if (e.getActionMasked() == MotionEvent.ACTION_MOVE) {
                if (!moving && span > initial + slop) moving = true;
                if (moving && previous > 0) {
                    float scale = screen.getScaleX();
                    zoom(scale * (span / previous), cx, cy);
                }
                if (moving) previous = span;
            }
            x = cx;
            y = cy;
        }
        return super.dispatchTouchEvent(e);
    }
}
