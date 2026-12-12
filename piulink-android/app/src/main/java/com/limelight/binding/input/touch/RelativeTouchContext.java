package com.limelight.binding.input.touch;

import android.os.Handler;
import android.os.Looper;
import android.view.HapticFeedbackConstants;
import android.view.View;
import android.view.ViewConfiguration;

import com.limelight.nvstream.NvConnection;
import com.limelight.nvstream.input.MouseButtonPacket;
import com.limelight.preferences.PreferenceConfiguration;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;

public class RelativeTouchContext implements TouchContext {
    private static final int POINTER_COUNT = 1;
    private static final int DOWN = 2;
    private static final int MOVE = 3;
    private static final int UP = 4;
    private static final int CANCEL = 5;
    private static final int DRAG_DEADLINE = 6;
    private static final int TAP_DEADLINE = 7;

    // Byte offsets for the leading Rust Effect fields.
    private static final int DRAG_DELAY = 0;
    private static final int RELEASE_MASK = 4;
    private static final int PRESS_BUTTON = 8;
    private static final int TAP_RELEASE_DELAY = 12;
    private static final int MOVE_X = 16;
    private static final int MOVE_Y = 20;
    private static final int SCROLL = 24;
    private static final int CANCELLED = 28;

    static {
        System.loadLibrary("moonlight-core");
    }

    private static native int nativeStateSize();
    private static native boolean nativeInit(ByteBuffer state, int actionIndex, int referenceWidth,
                                             int referenceHeight, int touchSlop);
    private static native boolean nativeEvent(ByteBuffer state, int kind, int x, int y, long time,
                                              int firstArg, int secondArg, boolean newFinger);

    private final ByteBuffer state;
    private final NvConnection conn;
    private final int actionIndex;
    private final View targetView;
    private final PreferenceConfiguration prefConfig;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private final Runnable onPrimaryTap;
    private final MouseMotion onMouseMove;

    private final Runnable dragTimer = () -> dispatch(DRAG_DEADLINE, 0, 0, 0, 0, 0, false);
    private final Runnable releaseLeftTap = () -> expireTap(MouseButtonPacket.BUTTON_LEFT);
    private final Runnable releaseRightTap = () -> expireTap(MouseButtonPacket.BUTTON_RIGHT);

    public RelativeTouchContext(NvConnection conn, int actionIndex,
                                int referenceWidth, int referenceHeight,
                                View view, PreferenceConfiguration prefConfig, Runnable onPrimaryTap,
                                MouseMotion onMouseMove) {
        this.conn = conn;
        this.actionIndex = actionIndex;
        this.targetView = view;
        this.prefConfig = prefConfig;
        this.onPrimaryTap = onPrimaryTap;
        this.onMouseMove = onMouseMove;
        state = ByteBuffer.allocateDirect(nativeStateSize()).order(ByteOrder.nativeOrder());
        int touchSlop = ViewConfiguration.get(view.getContext()).getScaledTouchSlop();
        if (!nativeInit(state, actionIndex, referenceWidth, referenceHeight, touchSlop)) {
            throw new IllegalStateException("Could not initialize native trackpad state");
        }
    }

    @Override
    public int getActionIndex() {
        return actionIndex;
    }

    @Override
    public boolean touchDownEvent(int x, int y, long time, boolean newFinger) {
        dispatch(DOWN, x, y, time, targetView.getWidth(), targetView.getHeight(), newFinger);
        return true;
    }

    @Override
    public void touchUpEvent(int x, int y, long time) {
        dispatch(UP, x, y, time, 0, 0, false);
    }

    @Override
    public boolean touchMoveEvent(int x, int y, long time) {
        dispatch(MOVE, x, y, time, prefConfig.touchpadSpeedPercent, 0, false);
        return true;
    }

    @Override
    public void cancelTouch() {
        dispatch(CANCEL, 0, 0, 0, 0, 0, false);
    }

    @Override
    public boolean isCancelled() {
        return state.getInt(CANCELLED) != 0;
    }

    @Override
    public void setPointerCount(int count) {
        dispatch(POINTER_COUNT, 0, 0, 0, count, 0, false);
    }

    private void expireTap(byte button) {
        dispatch(TAP_DEADLINE, 0, 0, 0, button, 0, false);
    }

    private void dispatch(int kind, int x, int y, long time, int firstArg, int secondArg, boolean newFinger) {
        if (!nativeEvent(state, kind, x, y, time, firstArg, secondArg, newFinger)) {
            throw new IllegalStateException("Could not update native trackpad state");
        }

        int dragDelay = state.getInt(DRAG_DELAY);
        int releaseMask = state.getInt(RELEASE_MASK);
        byte press = (byte) state.getInt(PRESS_BUTTON);
        int tapDelay = state.getInt(TAP_RELEASE_DELAY);
        short dx = (short) state.getInt(MOVE_X);
        short dy = (short) state.getInt(MOVE_Y);
        short scroll = (short) state.getInt(SCROLL);

        if (dragDelay != 0) {
            handler.removeCallbacks(dragTimer);
            if (dragDelay > 0) handler.postDelayed(dragTimer, dragDelay);
        }
        if (kind == CANCEL) {
            handler.removeCallbacks(releaseLeftTap);
            handler.removeCallbacks(releaseRightTap);
        }
        if ((releaseMask & (1 << MouseButtonPacket.BUTTON_LEFT)) != 0) {
            conn.sendMouseButtonUp(MouseButtonPacket.BUTTON_LEFT);
        }
        if ((releaseMask & (1 << MouseButtonPacket.BUTTON_RIGHT)) != 0) {
            conn.sendMouseButtonUp(MouseButtonPacket.BUTTON_RIGHT);
        }
        if (dx != 0 || dy != 0) onMouseMove.move(dx, dy);
        if (scroll != 0) conn.sendMouseHighResScroll(scroll);
        if (press != 0) conn.sendMouseButtonDown(press);
        if (tapDelay > 0) {
            Runnable release;
            if (press == MouseButtonPacket.BUTTON_LEFT) {
                onPrimaryTap.run();
                release = releaseLeftTap;
            } else {
                targetView.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY);
                release = releaseRightTap;
            }
            handler.removeCallbacks(release);
            handler.postDelayed(release, tapDelay);
        }
    }
}
