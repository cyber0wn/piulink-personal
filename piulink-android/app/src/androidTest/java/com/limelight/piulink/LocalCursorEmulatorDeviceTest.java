package com.limelight.piulink;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;
import static org.junit.Assume.assumeTrue;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.content.SharedPreferences;
import android.os.SystemClock;
import android.preference.PreferenceManager;
import android.util.Base64;
import android.view.InputDevice;
import android.view.MotionEvent;
import android.view.View;
import android.view.WindowInsets;

import androidx.test.ext.junit.runners.AndroidJUnit4;
import androidx.test.platform.app.InstrumentationRegistry;
import androidx.test.uiautomator.By;
import androidx.test.uiautomator.UiDevice;
import androidx.test.uiautomator.Until;

import com.limelight.Game;
import com.limelight.R;
import com.limelight.binding.crypto.AndroidCryptoProvider;
import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.NvApp;
import com.limelight.nvstream.http.NvHTTP;
import com.limelight.preferences.PreferenceConfiguration;

import org.junit.Test;
import org.junit.runner.RunWith;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.security.cert.CertificateFactory;
import java.security.cert.X509Certificate;
import java.util.concurrent.Callable;
import java.util.concurrent.FutureTask;

/** Opt-in coverage against the isolated loopback Rust Host reachable from Android Emulator. */
@RunWith(AndroidJUnit4.class)
public final class LocalCursorEmulatorDeviceTest {
    @Test(timeout = 85_000)
    public void streamUsesLocalPointersAndAcceptsManualKeyboard() throws Exception {
        Instrumentation instrumentation = InstrumentationRegistry.getInstrumentation();
        HostFixture fixture = discoverHost(instrumentation);
        var context = instrumentation.getTargetContext();
        SharedPreferences prefs = PreferenceManager.getDefaultSharedPreferences(context);
        boolean hadCursor = prefs.contains("checkbox_local_cursor");
        boolean oldCursor = prefs.getBoolean("checkbox_local_cursor", false);
        boolean hadTrackpad = prefs.contains("checkbox_touchscreen_trackpad");
        boolean oldTrackpad = prefs.getBoolean("checkbox_touchscreen_trackpad", false);
        boolean hadAutoKeyboard = prefs.contains("checkbox_auto_text_keyboard");
        boolean oldAutoKeyboard = prefs.getBoolean("checkbox_auto_text_keyboard", true);
        final String performanceKey = "checkbox_enable_perf_overlay";
        boolean hadPerformance = prefs.contains(performanceKey);
        boolean oldPerformance = prefs.getBoolean(performanceKey, false);
        prefs.edit().putBoolean(performanceKey, false)
                .putBoolean("checkbox_auto_text_keyboard", true)
                .putBoolean("checkbox_local_cursor", true)
                .putBoolean("checkbox_touchscreen_trackpad", true).commit();
        Game game = null;
        try {
            game = startStream(instrumentation, fixture, new DisplayInventoryClient.Mode(1280, 720, 30));
            Game stream = game;
            Field localCursor = Game.class.getDeclaredField("cursorVisible");
            localCursor.setAccessible(true);
            Method physicalKeyboard = Game.class.getDeclaredMethod("hasPhysicalKeyboard");
            physicalKeyboard.setAccessible(true);
            Method canAuto = Game.class.getDeclaredMethod("canAutoShowKeyboard");
            canAuto.setAccessible(true);
            assertTrue("Host did not acknowledge the local cursor",
                    await(() -> onMain(instrumentation, () -> localCursor.getBoolean(stream)), 25_000));
            assertTrue("Emulator alphabetic keyboard was not recognized",
                    onMain(instrumentation, () -> (boolean) physicalKeyboard.invoke(stream)));
            Method canSendText = Game.class.getDeclaredMethod("canSendRemoteText");
            canSendText.setAccessible(true);
            assertTrue("The active session should accept remote text",
                    onMain(instrumentation, () -> (boolean) canSendText.invoke(stream)));
            assertEquals("Physical keyboard should suppress automatic IME", false,
                    onMain(instrumentation, () -> (boolean) canAuto.invoke(stream)));
            View view = onMain(instrumentation, () -> stream.getWindow().getDecorView());
            Field streamView = Game.class.getDeclaredField("streamView");
            streamView.setAccessible(true);
            View surface = onMain(instrumentation, () -> (View) streamView.get(stream));
            Field touchCursor = Game.class.getDeclaredField("touchCursor");
            touchCursor.setAccessible(true);
            View touchPointer = onMain(instrumentation, () -> (View) touchCursor.get(stream));
            assertNotNull(touchPointer);
            float x = onMain(instrumentation, surface::getWidth) * .58f;
            float y = onMain(instrumentation, surface::getHeight) * .5f;
            float previousX = onMain(instrumentation, touchPointer::getX);
            sendTrackpadGesture(instrumentation, stream, surface, x, y);
            assertEquals(View.VISIBLE, (int) onMain(instrumentation, touchPointer::getVisibility));
            assertTrue("A trackpad swipe should move the local overlay",
                    Math.abs(onMain(instrumentation, touchPointer::getX) - previousX) > 1f);
            verifyTrackpadPinchZoom(instrumentation, stream, surface, x, y);

            sendMouse(instrumentation, stream, surface, MotionEvent.ACTION_HOVER_MOVE, x, y, 0);
            assertNull("Android should draw its standard mouse pointer",
                    onMain(instrumentation, surface::getPointerIcon));
            assertEquals("Mouse motion should replace the trackpad overlay",
                    View.GONE, (int) onMain(instrumentation, touchPointer::getVisibility));
            sendMouse(instrumentation, stream, surface, MotionEvent.ACTION_DOWN, x, y, MotionEvent.BUTTON_PRIMARY);
            sendMouse(instrumentation, stream, surface, MotionEvent.ACTION_UP, x, y, 0);
            SystemClock.sleep(1_250);
            assertEquals("Mouse click should leave the IME closed", false,
                    onMain(instrumentation, () -> imeVisible(view)));
            instrumentation.runOnMainSync(stream::toggleKeyboard);
            assertTrue("The explicit keyboard button should still open the Android IME",
                    await(() -> onMain(instrumentation, () -> imeVisible(view)), 8_000));
            instrumentation.runOnMainSync(stream::toggleKeyboard);
            assertTrue("The IME should close on a second press",
                    await(() -> onMain(instrumentation, () -> !imeVisible(view)), 8_000));
            assertNull("Pointer visibility should survive restoring input capture",
                    onMain(instrumentation, surface::getPointerIcon));
            assertTrue("The local cursor should stay enabled after restoring input capture",
                    onMain(instrumentation, () -> localCursor.getBoolean(stream)));
            verifyPerformanceShortcut(instrumentation, stream, prefs, performanceKey);
        } finally {
            if (game != null) instrumentation.runOnMainSync(game::finish);
            SharedPreferences.Editor restore = prefs.edit();
            if (hadCursor) restore.putBoolean("checkbox_local_cursor", oldCursor);
            else restore.remove("checkbox_local_cursor");
            if (hadTrackpad) restore.putBoolean("checkbox_touchscreen_trackpad", oldTrackpad);
            else restore.remove("checkbox_touchscreen_trackpad");
            if (hadAutoKeyboard) restore.putBoolean("checkbox_auto_text_keyboard", oldAutoKeyboard);
            else restore.remove("checkbox_auto_text_keyboard");
            if (hadPerformance) restore.putBoolean(performanceKey, oldPerformance);
            else restore.remove(performanceKey);
            restore.commit();
        }
    }

    @Test(timeout = 160_000)
    public void physicalResolutionSurvivesReconnectAndNewSettingsOverrideIt() throws Exception {
        Instrumentation instrumentation = InstrumentationRegistry.getInstrumentation();
        HostFixture fixture = discoverHost(instrumentation);
        var context = instrumentation.getTargetContext();
        SharedPreferences defaults = PreferenceManager.getDefaultSharedPreferences(context);
        SharedPreferences remembered = context.getSharedPreferences("monitor_selection", 0);
        String[] settings = {"list_resolution", "list_fps", "list_resolution_fps", "checkbox_smart_display",
                "display_settings_revision"};
        var oldSettings = defaults.getAll();
        var oldRemembered = remembered.getAll();
        String host = fixture.host.uuid;
        var display = new DisplayInventoryClient.Display(0, "physical-4k", "4K test fixture",
                true, false, 3840, 2160, true, 100, java.util.Collections.emptyList());
        Game game = null;
        try {
            setDisplayDefaults(defaults, "1920x1080");
            var initial = selectPhysicalMode(instrumentation, host, display);
            assertEquals("1920x1080", initial.resolution());
            game = startVerifiedStream(instrumentation, fixture, initial);
            Game initialGame = game;
            String revision = PreferenceConfiguration.displaySettingsRevision(context);
            instrumentation.runOnMainSync(() ->
                    MonitorSelection.rememberPhysicalResolution(initialGame, host, 1280, 720, revision));
            closeStream(instrumentation, game);
            game = null;

            var rememberedMode = selectPhysicalMode(instrumentation, host, display);
            assertEquals("1280x720", rememberedMode.resolution());
            game = startVerifiedStream(instrumentation, fixture, rememberedMode);
            closeStream(instrumentation, game);
            game = null;

            setDisplayDefaults(defaults, "1920x1080");
            var changed = selectPhysicalMode(instrumentation, host, display);
            assertEquals("1920x1080", changed.resolution());
            game = startVerifiedStream(instrumentation, fixture, changed);

            MonitorSelection.setSuperScreenPreferred(context, host + ":super_screen", true);
            assertTrue("Super Screen preference must persist on base host profile",
                    MonitorSelection.isSuperScreenPreferred(context, host));
            MonitorSelection.setSuperScreenPreferred(context, host, false);
            assertEquals(false, MonitorSelection.isSuperScreenPreferred(context, host));
        } finally {
            if (game != null) closeStream(instrumentation, game);
            var restore = defaults.edit();
            for (String key : settings) restorePreference(restore, key, oldSettings.get(key));
            restore.commit();
            restore = remembered.edit();
            for (String suffix : new String[]{"revision", "width", "height", "fps", "fps_revision"}) {
                String key = host + ":stream_resolution:" + suffix;
                restorePreference(restore, key, oldRemembered.get(key));
            }
            restorePreference(restore, host + ":prefer_super_screen",
                    oldRemembered.get(host + ":prefer_super_screen"));
            restore.commit();
        }
    }

    private static DisplayInventoryClient.Mode selectPhysicalMode(Instrumentation instrumentation, String host,
                                                                   DisplayInventoryClient.Display display) throws Exception {
        return onMain(instrumentation, () -> MonitorSelection.physicalMode(
                new SelectionContext(instrumentation.getTargetContext()), host, "10.0.2.2", display));
    }

    private static final class SelectionContext extends Activity {
        SelectionContext(android.content.Context base) {
            attachBaseContext(base);
        }
    }

    private static Game startVerifiedStream(Instrumentation instrumentation, HostFixture fixture,
                                            DisplayInventoryClient.Mode mode) throws Exception {
        Field firstFrame = Game.class.getDeclaredField("firstVideoFrameRendered");
        firstFrame.setAccessible(true);
        Field failed = Game.class.getDeclaredField("displayedFailureDialog");
        failed.setAccessible(true);
        // Emulator loopback can reset the RTSP socket before PLAY. Start a new
        // connection in that case and only accept a decoded frame at the expected size.
        for (int attempt = 1; attempt <= 4; attempt++) {
            Game game = startStream(instrumentation, fixture, mode);
            if (await(() -> onMain(instrumentation,
                    () -> firstFrame.getBoolean(game) || failed.getBoolean(game)), 11_000)
                    && onMain(instrumentation, () -> firstFrame.getBoolean(game))) {
                verifyDecoderOutput(game, mode);
                System.out.println("Verified decoded stream " + mode.resolution());
                return game;
            }
            closeStream(instrumentation, game);
            SystemClock.sleep(350);
        }
        throw new AssertionError("No frame rendered at " + mode.resolution());
    }

    private static void verifyDecoderOutput(Game game, DisplayInventoryClient.Mode mode) throws Exception {
        Field decoder = Game.class.getDeclaredField("decoderRenderer");
        decoder.setAccessible(true);
        Object renderer = decoder.get(game);
        Field output = renderer.getClass().getDeclaredField("outputFormat");
        output.setAccessible(true);
        android.media.MediaFormat format = (android.media.MediaFormat) output.get(renderer);
        assertNotNull(format);
        int width = format.getInteger("width");
        int height = format.getInteger("height");
        if (format.containsKey("crop-left") && format.containsKey("crop-right")
                && format.containsKey("crop-top") && format.containsKey("crop-bottom")) {
            width = format.getInteger("crop-right") - format.getInteger("crop-left") + 1;
            height = format.getInteger("crop-bottom") - format.getInteger("crop-top") + 1;
        }
        assertEquals(mode.width, width);
        assertEquals(mode.height, height);
    }

    private static void closeStream(Instrumentation instrumentation, Game game) throws Exception {
        instrumentation.runOnMainSync(game::finish);
        assertTrue(await(() -> onMain(instrumentation, game::isDestroyed), 8_000));
    }

    private static void setDisplayDefaults(SharedPreferences defaults, String resolution) {
        defaults.edit().remove("list_resolution_fps").putString("list_resolution", resolution)
                .putString("list_fps", "30").putBoolean("checkbox_smart_display", false)
                .putString("display_settings_revision", java.util.UUID.randomUUID().toString()).commit();
    }

    private static void restorePreference(SharedPreferences.Editor editor, String key, Object value) {
        if (value instanceof String) editor.putString(key, (String) value);
        else if (value instanceof Integer) editor.putInt(key, (Integer) value);
        else if (value instanceof Boolean) editor.putBoolean(key, (Boolean) value);
        else editor.remove(key);
    }

    private record HostFixture(ComputerDetails host, NvApp desktop, ComputerDetails.AddressTuple address,
                               X509Certificate certificate, String uniqueId) {}

    private static HostFixture discoverHost(Instrumentation instrumentation) throws Exception {
        String hostCertificate = InstrumentationRegistry.getArguments().getString("qaHostCertificate");
        assumeTrue("Requires the isolated Windows emulator test Host", hostCertificate != null);
        String uniqueId = "a4d7bb2d5d114a90";
        var context = instrumentation.getTargetContext();
        var crypto = new AndroidCryptoProvider(context);
        var address = new ComputerDetails.AddressTuple("10.0.2.2", 49889);
        var http = new NvHTTP(address, 49884, uniqueId, null, crypto);
        String info = http.getServerInfo(true);
        ComputerDetails host = http.getComputerDetails(info);
        assertEquals("EmulatorQA", host.name);
        X509Certificate cert = (X509Certificate) CertificateFactory.getInstance("X.509")
                .generateCertificate(new ByteArrayInputStream(Base64.decode(hostCertificate, Base64.DEFAULT)));
        var pinnedHost = new NvHTTP(address, 49884, uniqueId, cert, crypto);
        NvApp desktop = findDesktop(pinnedHost);
        return new HostFixture(host, desktop, address, cert, uniqueId);
    }

    private static Game startStream(Instrumentation instrumentation, HostFixture fixture,
                                    DisplayInventoryClient.Mode mode) throws Exception {
        return (Game) instrumentation.startActivitySync(new Intent(instrumentation.getTargetContext(), Game.class)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                .putExtra(Game.EXTRA_HOST, fixture.address.address)
                .putExtra(Game.EXTRA_PORT, fixture.address.port)
                .putExtra(Game.EXTRA_HTTPS_PORT, 49884)
                .putExtra(Game.EXTRA_APP_NAME, fixture.desktop.getAppName())
                .putExtra(Game.EXTRA_PC_NAME, fixture.host.name)
                .putExtra(Game.EXTRA_PC_UUID, fixture.host.uuid)
                .putExtra(Game.EXTRA_APP_ID, fixture.desktop.getAppId())
                .putExtra(Game.EXTRA_UNIQUEID, fixture.uniqueId)
                .putExtra(Game.EXTRA_SERVER_CERT, fixture.certificate.getEncoded())
                .putExtra(Game.EXTRA_STREAM_WIDTH, mode.width)
                .putExtra(Game.EXTRA_STREAM_HEIGHT, mode.height)
                .putExtra(Game.EXTRA_STREAM_FPS, mode.fps));
    }

    private static void verifyPerformanceShortcut(Instrumentation instrumentation, Game stream,
                                                  SharedPreferences prefs, String key) throws Exception {
        UiDevice device = UiDevice.getInstance(instrumentation);
        String appId = stream.getPackageName();
        var handle = device.wait(Until.findObject(By.res(appId, "streamMenuHandle")), 3_000);
        assertNotNull("The left shortcut handle should be visible", handle);
        android.widget.TextView overlay = stream.findViewById(R.id.performanceOverlay);
        assertEquals(View.GONE, (int) onMain(instrumentation, overlay::getVisibility));

        handle.click();
        var connTab = device.wait(Until.findObject(By.text(stream.getString(R.string.stream_tab_connection))), 3_000);
        if (connTab != null) connTab.click();
        var label = By.text(stream.getString(R.string.title_enable_perf_overlay));
        var performance = device.wait(Until.findObject(label), 3_000);
        assertNotNull("The performance switch should be visible in the left menu", performance);
        assertEquals(false, performance.isChecked());
        performance.click();
        assertTrue("The live overlay should display nonempty statistics",
                await(() -> onMain(instrumentation, () -> overlay.isShown()
                        && overlay.getText().length() > 0), 6_000));
        assertTrue(device.findObject(label).isChecked());
        assertTrue(prefs.getBoolean(key, false));

        device.findObject(label).click();
        assertTrue("The overlay should hide as soon as the switch is turned off",
                await(() -> onMain(instrumentation, () -> !overlay.isShown()), 2_000));
        assertEquals(false, device.findObject(label).isChecked());
        assertEquals(false, prefs.getBoolean(key, true));
    }

    private static NvApp findDesktop(NvHTTP host) throws Exception {
        return host.getAppList().stream().filter(NvApp::hasDesktopName).findFirst().orElseThrow();
    }

    private static void sendTrackpadGesture(Instrumentation instrumentation, Game stream, View surface,
                                           float x, float y) throws Exception {
        long start = SystemClock.uptimeMillis();
        int[] actions = {MotionEvent.ACTION_DOWN, MotionEvent.ACTION_MOVE,
                MotionEvent.ACTION_MOVE, MotionEvent.ACTION_UP};
        for (int i = 0; i < actions.length; i++) {
            MotionEvent event = MotionEvent.obtain(start, SystemClock.uptimeMillis(), actions[i],
                    x + i * 70, y, 0);
            event.setSource(InputDevice.SOURCE_TOUCHSCREEN);
            try {
                assertTrue(onMain(instrumentation, () -> stream.onTouch(surface, event)));
            } finally {
                event.recycle();
            }
            SystemClock.sleep(30);
        }
    }

    private static void verifyTrackpadPinchZoom(Instrumentation instrumentation, Game stream, View surface,
                                                float cx, float cy) throws Exception {
        sendPinchGesture(instrumentation, stream, surface, cx, cy, 80f, 240f);
        float zoomedScale = onMain(instrumentation, surface::getScaleX);
        assertTrue("Two-finger spread in trackpad mode should zoom in, got scale=" + zoomedScale,
                zoomedScale > 1.35f);
        sendPinchGesture(instrumentation, stream, surface, cx, cy, 260f, 50f);
        float resetScale = onMain(instrumentation, surface::getScaleX);
        assertEquals("Two-finger pinch-in should reset viewport scale to 1.0", 1.0f, resetScale, 0.02f);
    }

    private static void sendPinchGesture(Instrumentation instrumentation, Game stream, View surface,
                                         float cx, float cy, float startHalfSpan, float endHalfSpan) throws Exception {
        MotionEvent.PointerProperties p0 = new MotionEvent.PointerProperties();
        p0.id = 0;
        p0.toolType = MotionEvent.TOOL_TYPE_FINGER;
        MotionEvent.PointerProperties p1 = new MotionEvent.PointerProperties();
        p1.id = 1;
        p1.toolType = MotionEvent.TOOL_TYPE_FINGER;
        MotionEvent.PointerProperties[] twoProps = {p0, p1};
        MotionEvent.PointerProperties[] oneProp = {p0};

        MotionEvent.PointerCoords c0 = new MotionEvent.PointerCoords();
        MotionEvent.PointerCoords c1 = new MotionEvent.PointerCoords();
        c0.pressure = 1f;
        c1.pressure = 1f;
        c0.size = 1f;
        c1.size = 1f;

        long downTime = SystemClock.uptimeMillis();
        c0.x = cx - startHalfSpan;
        c0.y = cy;
        c1.x = cx + startHalfSpan;
        c1.y = cy;

        MotionEvent down0 = MotionEvent.obtain(downTime, downTime, MotionEvent.ACTION_DOWN,
                1, oneProp, new MotionEvent.PointerCoords[]{c0}, 0, 0, 1f, 1f, 0, 0,
                InputDevice.SOURCE_TOUCHSCREEN, 0);
        try {
            onMain(instrumentation, () -> stream.onTouch(surface, down0));
        } finally {
            down0.recycle();
        }

        long t = SystemClock.uptimeMillis();
        int ptrDown = MotionEvent.ACTION_POINTER_DOWN | (1 << MotionEvent.ACTION_POINTER_INDEX_SHIFT);
        MotionEvent down1 = MotionEvent.obtain(downTime, t, ptrDown,
                2, twoProps, new MotionEvent.PointerCoords[]{c0, c1}, 0, 0, 1f, 1f, 0, 0,
                InputDevice.SOURCE_TOUCHSCREEN, 0);
        try {
            onMain(instrumentation, () -> stream.onTouch(surface, down1));
        } finally {
            down1.recycle();
        }

        int steps = 6;
        for (int i = 1; i <= steps; i++) {
            SystemClock.sleep(16);
            float span = startHalfSpan + (endHalfSpan - startHalfSpan) * (i / (float) steps);
            c0.x = cx - span;
            c1.x = cx + span;
            long moveTime = SystemClock.uptimeMillis();
            MotionEvent move = MotionEvent.obtain(downTime, moveTime, MotionEvent.ACTION_MOVE,
                    2, twoProps, new MotionEvent.PointerCoords[]{c0, c1}, 0, 0, 1f, 1f, 0, 0,
                    InputDevice.SOURCE_TOUCHSCREEN, 0);
            try {
                onMain(instrumentation, () -> stream.onTouch(surface, move));
            } finally {
                move.recycle();
            }
        }

        long up1Time = SystemClock.uptimeMillis();
        int ptrUp = MotionEvent.ACTION_POINTER_UP | (1 << MotionEvent.ACTION_POINTER_INDEX_SHIFT);
        MotionEvent up1 = MotionEvent.obtain(downTime, up1Time, ptrUp,
                2, twoProps, new MotionEvent.PointerCoords[]{c0, c1}, 0, 0, 1f, 1f, 0, 0,
                InputDevice.SOURCE_TOUCHSCREEN, 0);
        try {
            onMain(instrumentation, () -> stream.onTouch(surface, up1));
        } finally {
            up1.recycle();
        }

        long up0Time = SystemClock.uptimeMillis();
        MotionEvent up0 = MotionEvent.obtain(downTime, up0Time, MotionEvent.ACTION_UP,
                1, oneProp, new MotionEvent.PointerCoords[]{c0}, 0, 0, 1f, 1f, 0, 0,
                InputDevice.SOURCE_TOUCHSCREEN, 0);
        try {
            onMain(instrumentation, () -> stream.onTouch(surface, up0));
        } finally {
            up0.recycle();
        }
    }

    private static void sendMouse(Instrumentation instrumentation, Game stream, View surface, int action,
                                    float x, float y, int buttons) throws Exception {
        MotionEvent.PointerProperties pointer = new MotionEvent.PointerProperties();
        pointer.id = 0;
        pointer.toolType = MotionEvent.TOOL_TYPE_MOUSE;
        MotionEvent.PointerCoords position = new MotionEvent.PointerCoords();
        position.x = x;
        position.y = y;
        long now = SystemClock.uptimeMillis();
        MotionEvent event = MotionEvent.obtain(now, now, action, 1,
                new MotionEvent.PointerProperties[]{pointer},
                new MotionEvent.PointerCoords[]{position}, 0, buttons,
                1, 1, 0, 0, InputDevice.SOURCE_MOUSE, 0);
        try {
            assertTrue(onMain(instrumentation, () -> stream.onGenericMotion(surface, event)));
        } finally {
            event.recycle();
        }
    }

    private static boolean imeVisible(View view) {
        WindowInsets insets = view.getRootWindowInsets();
        return insets != null && insets.isVisible(WindowInsets.Type.ime());
    }

    private static boolean await(Callable<Boolean> condition, long milliseconds) throws Exception {
        long deadline = SystemClock.uptimeMillis() + milliseconds;
        do {
            if (condition.call()) return true;
            SystemClock.sleep(100);
        } while (SystemClock.uptimeMillis() < deadline);
        return false;
    }

    private static <T> T onMain(Instrumentation instrumentation, Callable<T> action) throws Exception {
        FutureTask<T> result = new FutureTask<>(action);
        instrumentation.runOnMainSync(result);
        return result.get();
    }
}
