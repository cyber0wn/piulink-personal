package com.limelight.piulink;

import android.app.Activity;
import android.app.AlertDialog;
import android.app.Instrumentation;
import android.content.Intent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.EditText;

import androidx.test.platform.app.InstrumentationRegistry;

import com.limelight.PcView;
import com.limelight.R;
import org.junit.Test;
import java.util.concurrent.atomic.AtomicReference;
import static org.junit.Assert.*;

public class PasswordPromptDeviceTest {
    @Test public void opensPasswordPromptAndSubmitsEntry() {
        Instrumentation inst = InstrumentationRegistry.getInstrumentation();
        Activity activity = inst.startActivitySync(new Intent(inst.getTargetContext(), PcView.class)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        AtomicReference<String> received = new AtomicReference<>();
        try {
            inst.runOnMainSync(() -> {
                AlertDialog dialog = MonitorSelection.promptConnectionPassword(activity,
                        R.string.device_access_password, received::set, () -> fail("unexpected owner request"));
                try {
                    EditText input = findInput(dialog.getWindow().getDecorView());
                    assertNotNull(input);
                    input.setText("test-entry");
                    dialog.getButton(AlertDialog.BUTTON_POSITIVE).performClick();
                } finally {
                    dialog.dismiss();
                }
            });
            inst.waitForIdleSync();
            assertEquals("test-entry", received.get());
        } finally {
            inst.runOnMainSync(activity::finish);
        }
    }

    private static EditText findInput(View view) {
        if (view instanceof EditText) return (EditText) view;
        if (view instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) view;
            for (int i = 0; i < group.getChildCount(); i++) {
                EditText input = findInput(group.getChildAt(i));
                if (input != null) return input;
            }
        }
        return null;
    }
}
