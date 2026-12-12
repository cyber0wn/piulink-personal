package com.limelight.piulink;

import com.limelight.nvstream.jni.MoonBridge;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;

/** Maps the Rust viewport transform to Android's original, untransformed video origin. */
public final class StreamViewport {
    private static final int INITIALIZE = 0;
    private static final int LAYOUT = 1;
    private static final int PINCH = 2;
    private static final int POSITION = 3;
    private static final int MOVE_POINTER = 4;
    private static final int CAPTURE_CHANGED = 5;

    private final ByteBuffer state = ByteBuffer.allocateDirect(MoonBridge.rustViewportSize())
            .order(ByteOrder.nativeOrder());
    private float zoom = 1f;
    public float scale = 1f, x, y;

    public StreamViewport() {
        if (!step(INITIALIZE, 0, 0, 0, 0, 0, 0, false))
            throw new IllegalStateException("Unable to initialize the native stream viewport");
    }

    public boolean isZoomed() { return zoom > 1f; }

    public void captureChanged() { step(CAPTURE_CHANGED, 0, 0, 0, 0, 0, 0, false); }

    public boolean movePointer(float dx, float dy) {
        return step(MOVE_POINTER, dx, dy, 0, 0, 0, 0, false);
    }

    public static float approach(float shown, float target, float elapsedMs, float responseMs) {
        return MoonBridge.rustViewportApproach(shown, target, elapsedMs, responseMs);
    }

    public void layout(float w, float h, float l, float t, float r, float b, boolean ime) {
        step(LAYOUT, w, h, l, t, r, b, ime);
    }

    public void pinch(float factor, float anchorX, float anchorY) {
        step(PINCH, factor, anchorX, anchorY, 0, 0, 0, false);
    }

    public void position(float nx, float ny, boolean caret) {
        step(POSITION, nx, ny, 0, 0, 0, 0, caret);
    }

    private boolean step(int operation, float a, float b, float c, float d, float e, float f, boolean flag) {
        if (!MoonBridge.rustViewportUpdate(state, operation, a, b, c, d, e, f, flag)) return false;
        scale = state.getFloat(0);
        x = state.getFloat(Float.BYTES);
        y = state.getFloat(2 * Float.BYTES);
        zoom = state.getFloat(3 * Float.BYTES);
        return true;
    }
}
