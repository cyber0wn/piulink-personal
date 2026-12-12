package com.limelight.piulink;

import android.content.Context;
import android.view.ContextThemeWrapper;
import android.view.KeyEvent;
import android.view.LayoutInflater;
import android.view.View;
import android.widget.Button;
import androidx.test.ext.junit.runners.AndroidJUnit4;
import androidx.test.platform.app.InstrumentationRegistry;
import com.limelight.nvstream.input.KeyboardPacket;
import org.junit.Test;
import org.junit.runner.RunWith;
import static org.junit.Assert.*;

@RunWith(AndroidJUnit4.class)
public final class PcKeyboardLayoutTest {
    @Test public void typingRowsUseAlignedPcKeyWidthsAndDispatchModifiedKeys() {
        var runner = InstrumentationRegistry.getInstrumentation();
        runner.runOnMainSync(() -> {
            Context ctx = new ContextThemeWrapper(runner.getTargetContext(), android.R.style.Theme_Material);
            int layout = ctx.getResources().getIdentifier("pc_keyboard", "layout", ctx.getPackageName());
            PcKeyboardView keyboard = (PcKeyboardView) LayoutInflater.from(ctx).inflate(layout, null);
            int[] last = new int[2];
            boolean[] closed = new boolean[1];
            keyboard.bind((key, mods) -> { last[0] = key; last[1] = mods; }, () -> closed[0] = true);
            Button a = keyboard.findViewWithTag("A");
            Button leftShift = keyboard.findViewWithTag("SHIFT_LEFT");
            Button rightShift = keyboard.findViewWithTag("SHIFT_RIGHT");
            Button space = keyboard.findViewWithTag("SPACE");
            for (int width : new int[] {600, 1000, 1600}) {
                keyboard.measure(View.MeasureSpec.makeMeasureSpec(width, View.MeasureSpec.EXACTLY),
                        View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED));
                keyboard.layout(0, 0, width, keyboard.getMeasuredHeight());
                assertEquals(2.25f * a.getWidth(), leftShift.getWidth(), 7f);
                assertEquals(1.75f * a.getWidth(), rightShift.getWidth(), 7f);
                assertEquals(6.25f * a.getWidth(), space.getWidth(), 9f);
                View up = keyboard.findViewWithTag("DPAD_UP"), down = keyboard.findViewWithTag("DPAD_DOWN");
                assertEquals(up.getLeft(), down.getLeft(), 3f);
            }
            for (Button shift : new Button[] {leftShift, rightShift}) {
                shift.performClick();
                a.performClick();
                assertEquals(KeyEvent.KEYCODE_A, last[0]);
                assertEquals(KeyboardPacket.MODIFIER_SHIFT, last[1]);
                keyboard.clearModifiers();
            }
            space.performClick();
            assertEquals(KeyEvent.KEYCODE_SPACE, last[0]);
            assertEquals(0, last[1]);
            keyboard.findViewWithTag("HIDE").performClick();
            assertTrue(closed[0]);
        });
    }
}
