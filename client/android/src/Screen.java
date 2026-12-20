package org.desklink;

import android.view.*;

final class Screen extends SurfaceView implements SurfaceHolder.Callback {
    private final Session session;
    private final GestureDetector gestures;
    private final float step;
    private float previousY, wheel;
    private boolean dragging, scrolling, right, resume, touching;
    private int w = 16, h = 9;

    Screen(Main ui, Session session) {
        super(ui);
        this.session = session;
        step = ui.dp(28);
        getHolder().addCallback(this);
        setKeepScreenOn(true);
        gestures =
                new GestureDetector(
                        ui,
                        new GestureDetector.SimpleOnGestureListener() {
                            public boolean onDown(MotionEvent e) {
                                return true;
                            }

                            public void onLongPress(MotionEvent e) {
                                if (!touching || dragging || scrolling || !isShown()) return;
                                click(e, 3);
                                right = true;
                                performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);
                            }

                            public boolean onScroll(
                                    MotionEvent first, MotionEvent e, float dx, float dy) {
                                if (first == null || right || scrolling) return false;
                                if (!dragging) {
                                    mouse(first, 1, true);
                                    dragging = true;
                                }
                                mouse(e, 0, false);
                                return true;
                            }
                        });
    }

    void resize(int width, int height) {
        w = width;
        h = height;
        requestLayout();
    }

    @Override
    protected void onMeasure(int ws, int hs) {
        int x = MeasureSpec.getSize(ws), y = MeasureSpec.getSize(hs);
        if (x * h > y * w) x = y * w / h;
        else y = x * h / w;
        super.onMeasure(
                MeasureSpec.makeMeasureSpec(x, MeasureSpec.EXACTLY),
                MeasureSpec.makeMeasureSpec(y, MeasureSpec.EXACTLY));
    }

    public void surfaceCreated(SurfaceHolder holder) {
        session.surface = holder.getSurface();
        session.surface.setFrameRate(
                60f,
                Surface.FRAME_RATE_COMPATIBILITY_DEFAULT,
                Surface.CHANGE_FRAME_RATE_ONLY_IF_SEAMLESS);
        if (resume) session.command("\"Refresh\"");
        resume = true;
    }

    public void surfaceChanged(SurfaceHolder holder, int format, int w, int h) {
        updateTarget();
    }

    void updateTarget() {
        SurfaceControl parent = getSurfaceControl();
        if (parent != null && parent.isValid() && getWidth() > 0 && getHeight() > 0)
            session.previewTarget =
                    new Preview.Target(parent, getWidth(), getHeight(), getScaleX());
    }

    public void surfaceDestroyed(SurfaceHolder holder) {
        session.previewTarget = null;
        session.surface = null;
        reset();
    }

    void reset() {
        touching = dragging = scrolling = right = false;
        session.releaseInput();
    }

    private int norm(float v, int pixels) {
        return Math.min(65535, Math.max(0, Math.round(v * 65535f / Math.max(1, pixels - 1))));
    }

    private void mouse(MotionEvent e, int button, boolean down) {
        session.mouse(button, norm(e.getX(), getWidth()), norm(e.getY(), getHeight()), down);
    }

    private void click(MotionEvent e, int button) {
        mouse(e, button, true);
        mouse(e, button, false);
    }

    @Override
    public boolean onTouchEvent(MotionEvent e) {
        int action = e.getActionMasked();
        // 拖动与双指滚动直达输入通道，不需要等待本地界面的下一次刷新。
        if (action == MotionEvent.ACTION_DOWN) requestUnbufferedDispatch(e);
        if (e.isFromSource(InputDevice.SOURCE_MOUSE)) {
            if (action == MotionEvent.ACTION_CANCEL) {
                reset();
                return true;
            }
            if (action == MotionEvent.ACTION_DOWN)
                right = (e.getButtonState() & MotionEvent.BUTTON_SECONDARY) != 0;
            mouse(
                    e,
                    action == MotionEvent.ACTION_MOVE ? 0 : right ? 3 : 1,
                    action == MotionEvent.ACTION_DOWN);
            return true;
        }
        if (action == MotionEvent.ACTION_DOWN) {
            touching = true;
            scrolling = dragging = right = false;
        }
        gestures.onTouchEvent(e);
        if (action == MotionEvent.ACTION_POINTER_DOWN) {
            if (dragging) mouse(e, 1, false);
            dragging = false;
            scrolling = true;
            wheel = 0;
            previousY = e.getY();
        } else if (action == MotionEvent.ACTION_MOVE && scrolling && e.getPointerCount() >= 2) {
            wheel += e.getY() - previousY;
            previousY = e.getY();
            while (Math.abs(wheel) >= step) {
                mouse(e, wheel > 0 ? 4 : 5, true);
                wheel -= Math.copySign(step, wheel);
            }
        } else if (action == MotionEvent.ACTION_UP) {
            touching = false;
            if (dragging) mouse(e, 1, false);
            else if (!scrolling && !right) click(e, 1);
            dragging = false;
        } else if (action == MotionEvent.ACTION_CANCEL) reset();
        return true;
    }

    @Override
    public boolean onGenericMotionEvent(MotionEvent e) {
        if (e.getActionMasked() == MotionEvent.ACTION_SCROLL) {
            mouse(e, e.getAxisValue(MotionEvent.AXIS_VSCROLL) > 0 ? 4 : 5, true);
            return true;
        }
        return super.onGenericMotionEvent(e);
    }

    @Override
    public boolean onHoverEvent(MotionEvent e) {
        if (e.getActionMasked() == MotionEvent.ACTION_HOVER_MOVE) mouse(e, 0, false);
        return true;
    }

    // 协议沿用 X11 键码。外接 USB/蓝牙键盘由 Linux evdev 扫描码映射。
    boolean physicalKey(KeyEvent e) {
        if (e.getDeviceId() < 0 || e.isSystem() || e.getAction() == KeyEvent.ACTION_MULTIPLE)
            return false;
        int code = e.getScanCode() + 8;
        if (code < 9 || code > 255) return false;
        session.key(code, e.getAction() == KeyEvent.ACTION_DOWN);
        return true;
    }
}
