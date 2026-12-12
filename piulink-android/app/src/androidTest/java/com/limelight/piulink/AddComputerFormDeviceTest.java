package com.limelight.piulink;

import android.content.Intent;
import android.view.View;
import android.widget.TextView;

import androidx.test.platform.app.InstrumentationRegistry;
import androidx.test.uiautomator.By;
import androidx.test.uiautomator.UiDevice;
import androidx.test.uiautomator.UiObject2;
import androidx.test.uiautomator.Until;

import com.limelight.R;
import com.limelight.preferences.AddComputerManually;

import org.junit.Test;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertTrue;

public class AddComputerFormDeviceTest {
    @Test public void blankAddressShowsInlineFeedbackAndPasswordHelpStaysVisible() {
        var runner = InstrumentationRegistry.getInstrumentation();
        var context = runner.getTargetContext();
        var device = UiDevice.getInstance(runner);
        String packageName = context.getPackageName();
        var activity = runner.startActivitySync(new Intent(context, AddComputerManually.class)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        try {
            UiObject2 connect = device.wait(Until.findObject(By.res(packageName, "addPcButton")), 5000);
            assertNotNull(connect);
            connect.click();
            UiObject2 error = device.wait(Until.findObject(By.res(packageName, "connectionAddressError")), 5000);
            assertNotNull("Blank submission should show an inline error", error);
            assertEquals(activity.getString(R.string.connect_input_empty), error.getText());
            runner.runOnMainSync(() -> {
                TextView addressError = activity.findViewById(R.id.connectionAddressError);
                TextView passwordHelp = activity.findViewById(R.id.connectionPasswordHelp);
                assertTrue(passwordHelp.isShown());
                assertEquals(activity.getString(R.string.access_password_hint), passwordHelp.getText().toString());
                assertEquals(0, passwordHelp.getLayout().getEllipsisCount(passwordHelp.getLineCount() - 1));
                TextView address = activity.findViewById(R.id.hostTextView);
                assertEquals(null, address.getError());
                address.setText("192.0.2.7");
                assertEquals(View.GONE, addressError.getVisibility());
            });
            UiObject2 toggle = device.wait(Until.findObject(By.res(packageName, "togglePassword")), 5000);
            assertNotNull(toggle);
            toggle.click();
            assertTrue(device.wait(Until.hasObject(By.text(activity.getString(R.string.access_hide))), 3000));
            toggle.click();
            assertTrue(device.wait(Until.hasObject(By.text(activity.getString(R.string.access_show))), 3000));
        } finally {
            runner.runOnMainSync(activity::finish);
        }
    }
}
