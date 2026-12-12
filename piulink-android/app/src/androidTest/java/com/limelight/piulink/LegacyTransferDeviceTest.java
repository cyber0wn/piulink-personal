package com.limelight.piulink;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.os.SystemClock;
import android.provider.Settings;

import androidx.test.ext.junit.runners.AndroidJUnit4;
import androidx.test.filters.SdkSuppress;
import androidx.test.platform.app.InstrumentationRegistry;

import com.limelight.PcView;
import com.limelight.R;
import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.piulink.ssh.TransferActivity;
import androidx.test.core.app.ActivityScenario;
import com.limelight.piulink.transfer.FileReceiveService;
import com.limelight.utils.ReminderNotifications;

import org.junit.Test;
import org.junit.runner.RunWith;

import java.io.BufferedReader;
import java.io.FileReader;
import java.io.IOException;

import static org.junit.Assert.*;

@RunWith(AndroidJUnit4.class)
@SdkSuppress(maxSdkVersion = 22)
public final class LegacyTransferDeviceTest {
    @Test public void receiverRegistersListenerAndStopsCleanly() throws Exception {
        Context context = InstrumentationRegistry.getInstrumentation().getTargetContext();
        Intent service = new Intent(context, FileReceiveService.class);
        context.startService(service);
        try {
            awaitListener(true);
        } finally {
            context.stopService(service);
        }
        awaitListener(false);
    }

    @Test public void selectingShareTargetStartsUploadOnLegacyAndroid() throws Exception {
        Context context = InstrumentationRegistry.getInstrumentation().getTargetContext();
        Intent share = new Intent(context, TransferActivity.class).setAction(Intent.ACTION_SEND)
                .setType("text/plain").putExtra(Intent.EXTRA_TEXT, "ordinary share");
        ComputerDetails computer = new ComputerDetails();
        computer.name = "Local share fixture";
        computer.uuid = java.util.UUID.randomUUID().toString();
        computer.manualAddress = new ComputerDetails.AddressTuple("127.0.0.1", 1);
        Class<?> type = Class.forName(TransferActivity.class.getName() + "$Destination");
        java.lang.reflect.Constructor<?> constructor = type.getDeclaredConstructor(ComputerDetails.class);
        constructor.setAccessible(true);
        Object recipient = constructor.newInstance(computer);
        java.lang.reflect.Method upload = TransferActivity.class.getDeclaredMethod("upload", type);
        upload.setAccessible(true);
        try (ActivityScenario<TransferActivity> scenario = ActivityScenario.launch(share)) {
            scenario.onActivity(activity -> {
                try {
                    upload.invoke(activity, recipient);
                } catch (ReflectiveOperationException e) {
                    throw new AssertionError(e);
                }
                android.widget.TextView status = activity.findViewById(R.id.transferStatus);
                assertEquals(activity.getString(R.string.transfer_connecting_to_host, computer.name), status.getText().toString());
            });
        }
    }

    private static void awaitListener(boolean expected) throws Exception {
        long deadline = SystemClock.elapsedRealtime() + 5000;
        while (isListening() != expected && SystemClock.elapsedRealtime() < deadline) {
            SystemClock.sleep(50);
        }
        assertEquals(expected, isListening());
    }

    private static boolean isListening() throws IOException {
        for (String file : new String[]{"/proc/net/tcp", "/proc/net/tcp6"}) {
            try (BufferedReader reader = new BufferedReader(new FileReader(file))) {
                String row;
                while ((row = reader.readLine()) != null) {
                    String[] fields = row.trim().split("\\s+");
                    if (fields.length > 3 && fields[1].endsWith(":BB8C") && fields[3].equals("0A")) return true;
                }
            }
        }
        return false;
    }

    @Test public void systemNoticeSettingsUsesInstalledApplicationDetails() {
        Instrumentation instrumentation = InstrumentationRegistry.getInstrumentation();
        Context context = instrumentation.getTargetContext();
        IntentFilter filter = new IntentFilter(Settings.ACTION_APPLICATION_DETAILS_SETTINGS);
        filter.addDataScheme("package");
        assertNotNull(new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                android.net.Uri.fromParts("package", context.getPackageName(), null)).resolveActivity(context.getPackageManager()));
        Activity activity = instrumentation.startActivitySync(new Intent(context, PcView.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        Instrumentation.ActivityMonitor monitor = instrumentation.addMonitor(filter, null, true);
        try {
            instrumentation.runOnMainSync(() -> ReminderNotifications.openSystemSettings(activity));
            assertEquals(1, monitor.getHits());
        } finally {
            instrumentation.removeMonitor(monitor);
            instrumentation.runOnMainSync(activity::finish);
        }
    }
}
