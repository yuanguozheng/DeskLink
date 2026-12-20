package org.desklink;

import android.graphics.*;
import android.view.*;
import android.widget.FrameLayout;

// 在未缩放的父坐标系识别手势。子视图收到的触点会由 Android 按逆变换还原。
final class Viewport extends FrameLayout {
    private final Screen screen;
    private final float slop;
    private float initial, previous, x, y;
    private boolean moving;

    private final Touchpad pointer;
    private final Session session;
    private final Main ui;
    private boolean canRotate;
    private boolean portrait;
    boolean pad, fill, follow;
    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Runnable orient = this::adapt;

    Viewport(Main ui, Screen screen, Session session, boolean canRotate, boolean portrait) {
        super(ui);
        this.screen = screen;
        this.ui = ui;
        this.session = session;
        this.canRotate = follow = canRotate;
        this.portrait = portrait;
        pointer = new Touchpad(ui, this, session);
        pad = ui.prefs.getBoolean("pad", false);
        fill = ui.prefs.getBoolean("fill", false);
        slop = ViewConfiguration.get(ui).getScaledTouchSlop() * 2;
        addView(screen, new LayoutParams(-1, -1, Gravity.CENTER));
        setClipChildren(true);
    }

    @Override
    protected void onSizeChanged(int w, int h, int oldW, int oldH) {
        super.onSizeChanged(w, h, oldW, oldH);
        removeCallbacks(orient);
        if (follow) postDelayed(orient, 350);
    }

    private void adapt() {
        if (follow
                && isAttachedToWindow()
                && getWidth() > 0
                && getHeight() > 0
                && portrait != (getHeight() > getWidth())) rotate(!portrait);
    }

    private void rotate(boolean vertical) {
        portrait = vertical;
        resetInput();
        session.command(vertical ? "{\"Rotate\":\"portrait\"}" : "{\"Rotate\":\"landscape\"}");
    }

    void manual(boolean vertical) {
        follow = false;
        rotate(vertical);
    }

    void platform(boolean linux) {
        canRotate = follow = linux;
        if (linux) adapt();
    }

    void followWindow() {
        if (!canRotate) {
            ui.toast("该主机保持原方向，画面按窗口等比适配");
            return;
        }
        follow = !follow;
        if (follow) adapt();
    }

    void toggleFill() {
        fill = !fill;
        ui.prefs.edit().putBoolean("fill", fill).apply();
        resetZoom();
    }

    void resetInput() {
        pointer.cancel();
        screen.reset();
    }

    void setPad(boolean enabled) {
        resetInput();
        pad = enabled;
        if (pad) followCursor();
        invalidate();
    }

    @Override
    protected void onDetachedFromWindow() {
        removeCallbacks(orient);
        pointer.cancel();
        super.onDetachedFromWindow();
    }

    @Override
    protected void onLayout(boolean changed, int l, int t, int r, int b) {
        int w = screen.getWidth(), h = screen.getHeight();
        super.onLayout(changed, l, t, r, b);
        if (changed || w != screen.getWidth() || h != screen.getHeight()) resetZoom();
    }

    private float base() {
        if (!fill || screen.getWidth() == 0 || screen.getHeight() == 0) return 1;
        return Math.max(
                (float) getWidth() / screen.getWidth(), (float) getHeight() / screen.getHeight());
    }

    private float cursorX() {
        return screen.getX() + screen.getWidth() * (.5f + (pointer.x - .5f) * screen.getScaleX());
    }

    private float cursorY() {
        return screen.getY() + screen.getHeight() * (.5f + (pointer.y - .5f) * screen.getScaleY());
    }

    void followCursor() {
        float dx = cursorX(), dy = cursorY();
        screen.setTranslationX(
                screen.getTranslationX() + Math.min(getWidth(), Math.max(0, dx)) - dx);
        screen.setTranslationY(
                screen.getTranslationY() + Math.min(getHeight(), Math.max(0, dy)) - dy);
        invalidate();
    }

    @Override
    protected void dispatchDraw(Canvas canvas) {
        super.dispatchDraw(canvas);
        if (!pad) return;
        paint.setStyle(Paint.Style.STROKE);
        paint.setStrokeWidth(ui.dp(4));
        paint.setColor(Color.BLACK);
        canvas.drawCircle(cursorX(), cursorY(), ui.dp(8), paint);
        paint.setStrokeWidth(ui.dp(2));
        paint.setColor(Color.WHITE);
        canvas.drawCircle(cursorX(), cursorY(), ui.dp(8), paint);
    }

    void resetZoom() {
        moving = false;
        screen.setScaleX(base());
        screen.setScaleY(base());
        screen.updateTarget();
        screen.setTranslationX(0);
        screen.setTranslationY(0);
        if (pad) followCursor();
    }

    private float bound(float center, float span) {
        float limit = Math.max(0, span / 2);
        return Math.min(limit, Math.max(-limit, center));
    }

    private void zoom(float next, float cx, float cy) {
        float scale = Math.max(base(), Math.min(6, next));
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
        if (e.getActionMasked() == MotionEvent.ACTION_DOWN) moving = false;
        if (e.getPointerCount() == 2) {
            float cx = (e.getX(0) + e.getX(1) - getWidth()) / 2;
            float cy = (e.getY(0) + e.getY(1) - getHeight()) / 2;
            float span = (float) Math.hypot(e.getX(0) - e.getX(1), e.getY(0) - e.getY(1));
            if (e.getActionMasked() == MotionEvent.ACTION_POINTER_DOWN) {
                initial = previous = span;
                moving = !pad && screen.getScaleX() > 1;
            } else if (e.getActionMasked() == MotionEvent.ACTION_MOVE) {
                if (!moving && Math.abs(span - initial) > slop) moving = true;
                if (moving && previous > 0) {
                    float scale = screen.getScaleX();
                    zoom(scale * (span / previous), cx, cy);
                }
                if (moving) previous = span;
            }
            x = cx;
            y = cy;
        }
        if (pad && !e.isFromSource(InputDevice.SOURCE_MOUSE)) {
            if (e.getActionMasked() == MotionEvent.ACTION_DOWN) requestUnbufferedDispatch(e);
            if (moving) pointer.cancel();
            else pointer.touch(e, screen);
            return true;
        }
        return super.dispatchTouchEvent(e);
    }
}
