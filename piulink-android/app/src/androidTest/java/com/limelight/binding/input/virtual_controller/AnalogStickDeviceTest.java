package com.limelight.binding.input.virtual_controller;

import android.content.Context;
import android.os.SystemClock;
import android.view.MotionEvent;
import android.widget.FrameLayout;
import androidx.test.platform.app.InstrumentationRegistry;
import org.junit.Test;
import static org.junit.Assert.*;

public class AnalogStickDeviceTest {
    @Test public void axisAlignedAndNearbyGesturesAgree() {
        Context context = InstrumentationRegistry.getInstrumentation().getTargetContext();
        InstrumentationRegistry.getInstrumentation().runOnMainSync(() -> {
            VirtualController controller = new VirtualController(null, new FrameLayout(context), context);
            LeftAnalogStick stick = new LeftAnalogStick(controller, context);
            stick.layout(0, 0, 200, 200);
            VirtualController.ControllerInputContext input = controller.getControllerInputContext();
            long down = SystemClock.uptimeMillis();
            move(stick, down, MotionEvent.ACTION_DOWN, 100, 100);
            for (int x = 99; x <= 101; x++) {
                move(stick, down, MotionEvent.ACTION_MOVE, x, 50);
                assertTrue(input.leftStickY > 0);
                move(stick, down, MotionEvent.ACTION_MOVE, x, 150);
                assertTrue(input.leftStickY < 0);
            }
            move(stick, down, MotionEvent.ACTION_MOVE, 150, 100);
            assertTrue(input.leftStickX > 0);
            move(stick, down, MotionEvent.ACTION_MOVE, 50, 100);
            assertTrue(input.leftStickX < 0);
            move(stick, down, MotionEvent.ACTION_UP, 100, 100);
            assertEquals(0, input.leftStickX);
            assertEquals(0, input.leftStickY);
        });
    }

    private void move(AnalogStick stick, long down, int action, int x, int y) {
        MotionEvent event = MotionEvent.obtain(down, down + 10, action, x, y, 0);
        try { assertTrue(stick.onTouchEvent(event)); }
        finally { event.recycle(); }
    }
}
