package org.desklink;

import android.view.*;

// 在父视图坐标系累计位移。远端协议使用绝对坐标，因此抬手后仍保留指针位置。
final class Touchpad {
    private final Viewport view;
    private final Session session;
    private final int slop, step;
    float x = .5f, y = .5f;
    private float lastX, lastY, wheel, originX, originY;
    private boolean active, drag, moved, multi;
    private long start;
    private final Runnable hold;

    Touchpad(Main ui, Viewport view, Session session) {
        this.view = view;
        this.session = session;
        slop = ViewConfiguration.get(ui).getScaledTouchSlop();
        step = ui.dp(28);
        hold =
                () -> {
                    if (!active || moved || multi || !session.ready()) return;
                    drag = true;
                    send(1, true);
                    view.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);
                };
    }

    private void send(int button, boolean down) {
        session.mouse(button, Math.round(x * 65535), Math.round(y * 65535), down);
    }

    void cancel() {
        view.removeCallbacks(hold);
        if (drag) send(1, false);
        drag = active = false;
    }

    void touch(MotionEvent e, Screen screen) {
        int action = e.getActionMasked();
        if (action == MotionEvent.ACTION_DOWN) {
            cancel();
            active = true;
            moved = multi = false;
            originX = lastX = e.getX();
            originY = lastY = e.getY();
            start = e.getEventTime();
            view.postDelayed(hold, ViewConfiguration.getLongPressTimeout());
            return;
        }
        if (!active) return;
        if (action == MotionEvent.ACTION_POINTER_DOWN) {
            view.removeCallbacks(hold);
            if (drag || e.getPointerCount() > 2) {
                cancel();
                return;
            }
            multi = true;
            lastY = originY = e.getY();
            originX = e.getX();
            wheel = 0;
        } else if (action == MotionEvent.ACTION_MOVE) {
            if (multi && e.getPointerCount() != 2) return;
            if (!moved && !drag && Math.hypot(e.getX() - originX, e.getY() - originY) < slop)
                return;
            if (e.getX() == lastX && e.getY() == lastY) return;
            moved = true;
            view.removeCallbacks(hold);
            if (multi) {
                wheel += e.getY() - lastY;
                while (Math.abs(wheel) >= step) {
                    send(wheel > 0 ? 4 : 5, true);
                    wheel -= Math.copySign(step, wheel);
                }
            } else {
                // 缩放后仍按屏幕上的移动距离计算，指针抵达边缘时自动平移画面。
                x =
                        clamp(
                                x
                                        + 1.35f
                                                * (e.getX() - lastX)
                                                / Math.max(
                                                        1, screen.getWidth() * screen.getScaleX()));
                y =
                        clamp(
                                y
                                        + 1.35f
                                                * (e.getY() - lastY)
                                                / Math.max(
                                                        1,
                                                        screen.getHeight() * screen.getScaleY()));
                view.followCursor();
                send(0, false);
            }
            lastX = e.getX();
            lastY = e.getY();
        } else if (action == MotionEvent.ACTION_UP) {
            if (!drag
                    && !moved
                    && (!multi
                            || e.getEventTime() - start
                                    < ViewConfiguration.getLongPressTimeout())) {
                send(multi ? 3 : 1, true);
                send(multi ? 3 : 1, false);
            }
            cancel();
        } else if (action == MotionEvent.ACTION_CANCEL) cancel();
    }

    private static float clamp(float v) {
        return Math.max(0, Math.min(1, v));
    }
}
