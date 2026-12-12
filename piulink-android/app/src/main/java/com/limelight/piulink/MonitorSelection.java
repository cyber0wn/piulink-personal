package com.limelight.piulink;

import androidx.core.content.ContextCompat;

import com.limelight.utils.ReminderPreferences;
import com.limelight.utils.ReminderNotifications;
import com.limelight.utils.TouchDialog;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.SharedPreferences;
import android.os.SystemClock;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.Display;
import android.widget.ArrayAdapter;
import android.widget.Button;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.ScrollView;
import android.widget.TextView;

import com.limelight.R;
import com.limelight.LimeLog;
import com.limelight.nvstream.jni.MoonBridge;
import com.limelight.preferences.PreferenceConfiguration;
import com.limelight.utils.FluidMotion;

import java.util.ArrayList;
import java.util.List;

/** Shows the real display inventory published by PiuLink Host. */
public final class MonitorSelection {
    public interface Selected { void accept(int index, int width, int height, int fps, String requestId); }
    private static final String PREFERENCES = "monitor_selection";
    private static final String DEVICE_SUFFIX = ":device";
    private static final String RESOLUTION_SUFFIX = ":virtual_resolution";
    private static final String REFRESH_RATE_SUFFIX = ":virtual_refresh_rate";
    private static final String STREAM_RESOLUTION_SUFFIX = ":stream_resolution:";
    private static final String EXCLUSIVE_SUFFIX = ":exclusive";
    private static final String SUPER_SCREEN_SUFFIX = ":super_screen";
    private static final String PREFER_SUPER_SCREEN_SUFFIX = ":prefer_super_screen";
    private static final int CAPTURE_LIVE = 1, PREPARE_TOPOLOGY = 2, TOGGLE_EXCLUSIVE = 3;
    private static final String SCALE_SUFFIX = ":windows_scale:";

    private MonitorSelection() { }
    private static final java.util.Set<String> warmingHosts =
            java.util.Collections.newSetFromMap(new java.util.concurrent.ConcurrentHashMap<>());

    public static void warmInventory(Activity activity, String address) {
        warmInventory(activity, null, address);
    }

    public static void warmInventory(Activity activity, String hostUuid, String address) {
        if (address == null || address.trim().isEmpty() || !warmingHosts.add(address)) return;
        new Thread(() -> {
            long started = android.os.SystemClock.elapsedRealtime();
            try {
                DisplayInventoryClient.fetchCached(activity, hostUuid, address);
                LimeLog.info("PiuLink display inventory prewarmed in " +
                        (android.os.SystemClock.elapsedRealtime() - started) + " ms");
            } catch (Exception error) {
                LimeLog.warning("Display inventory prewarm deferred: " +
                        error.getClass().getSimpleName() + ": " + error.getMessage());
            } finally {
                warmingHosts.remove(address);
            }
        }, "PiuLink display prewarm").start();
    }
    private static final java.util.WeakHashMap<Activity, Integer> generations = new java.util.WeakHashMap<>();
    private static final DisplayPreparationState.Pending<Activity> preparations = new DisplayPreparationState.Pending<>();
    public static synchronized void cancel(Activity activity) {
        generations.put(activity, generation(activity) + 1);
        DisplayPreparationState pending = preparations.cancel(activity);
        if (pending != null) release(activity, pending.hostId, pending.host, pending.requestId);
    }
    public static boolean beginSwitch(Activity activity, String address, String requestId) {
        return DisplayInventoryClient.beginSwitch(activity, address, requestId);
    }

    public static void release(Activity activity, String address, String requestId) {
        release(activity, null, address, requestId);
    }

    public static void release(Activity activity, String hostId, String address, String requestId) {
        DisplayInventoryClient.abort(activity, hostId, address, requestId);
    }
    private static int generation(Activity activity) {
        Integer value = generations.get(activity);
        return value == null ? 0 : value;
    }
    private static synchronized GuardedSelection guard(Activity activity, Selected selected) {
        cancel(activity);
        while (selected instanceof GuardedSelection) selected = ((GuardedSelection) selected).delegate;
        return new GuardedSelection(activity, selected, generations.get(activity));
    }
    private static synchronized boolean isCurrent(Activity activity, Selected selected) {
        return !(selected instanceof GuardedSelection) ||
                ((GuardedSelection) selected).generation == generation(activity);
    }
    private static final class GuardedSelection implements Selected {
        final Activity activity; final Selected delegate; final int generation;
        Boolean gatherDraft;
        boolean preserveSavedDisplay;
        StreamSwitch streamSwitch;
        StreamDisplaySelected streamDisplaySelected;
        CaptureChanged captureChanged;
        StreamMode streamMode;
        String session;
        String address;
        ReminderNotifications.Progress progress;
        java.util.concurrent.Callable<com.limelight.nvstream.http.NvHTTP> takeover;
        int confirmedRunningAppId;
        boolean takeoverOffered;
        String preparedId;
        GuardedSelection(Activity activity, Selected delegate, int generation) {
            this.activity = activity; this.delegate = delegate; this.generation = generation;
        }
        @Override public void accept(int index, int width, int height, int fps, String requestId) {
            if (isCurrent(activity, this) && !activity.isFinishing() && !activity.isDestroyed())
                delegate.accept(index, width, height, fps, requestId);
        }
    }

    public static boolean isVirtualSelected(Activity activity, String host) {
        return preferences(activity).getBoolean(key(host) + ":virtual", false);
    }
    public static boolean gathersWindows(Activity activity, String host) {
        return preferences(activity).getBoolean(key(host) + ":gather_windows", false);
    }
    private static boolean usesPhysicalDisplayExclusively(Activity activity, String host) {
        return preferences(activity).getBoolean(key(host) + EXCLUSIVE_SUFFIX, false);
    }
    private static boolean desiredGather(Activity activity, String host, Selected selected) {
        Boolean draft = selected instanceof GuardedSelection ? ((GuardedSelection) selected).gatherDraft : null;
        return draft == null ? gathersWindows(activity, host) : draft;
    }

    public static boolean isSuperScreenPreferred(android.content.Context context, String host) {
        if (context == null || host == null || host.isEmpty()) return false;
        return context.getSharedPreferences(PREFERENCES, 0)
                .getBoolean(key(baseDisplayProfile(host)) + PREFER_SUPER_SCREEN_SUFFIX, false);
    }

    public static void setSuperScreenPreferred(android.content.Context context, String host, boolean preferred) {
        if (context == null || host == null || host.isEmpty()) return;
        context.getSharedPreferences(PREFERENCES, 0).edit()
                .putBoolean(key(baseDisplayProfile(host)) + PREFER_SUPER_SCREEN_SUFFIX, preferred)
                .apply();
    }

    /** Reuse the last stable device ID; only ask again if that display disappeared. */
    public static void connectDefault(Activity activity, String host, String address, Selected selected) {
        connectDefault(activity, host, address, isSuperScreenPreferred(activity, host), selected);
    }
    public static void connectDefault(Activity activity, String host, String address, boolean virtualApp, Selected selected) {
        connectDefaultRequest(activity, displayProfile(host, virtualApp), address, virtualApp, guard(activity, selected));
    }
    public static void connectDefault(Activity activity, String host, String address, boolean virtualApp,
                                      java.util.concurrent.Callable<com.limelight.nvstream.http.NvHTTP> takeover,
                                      int confirmedRunningAppId, Selected selected) {
        GuardedSelection guarded = guard(activity, selected);
        guarded.takeover = takeover;
        guarded.confirmedRunningAppId = confirmedRunningAppId;
        connectDefaultRequest(activity, displayProfile(host, virtualApp), address, virtualApp, guarded);
    }
    private static void connectDefaultRequest(Activity activity, String host, String address, boolean virtualApp, Selected selected) {
        ReminderNotifications.Progress loading = ReminderNotifications.connectionProgress(activity, R.string.screen_connecting,
                activity.getText(R.string.screen_connecting), activity.getText(R.string.monitor_loading),
                () -> cancelReconnect(activity));
        ((GuardedSelection) selected).progress = loading;
        new Thread(() -> {
            com.limelight.piulink.access.DeviceAccessFlow.warmLaunchPermit(
                    activity, baseDisplayProfile(host), address);
            long inventoryStarted = android.os.SystemClock.elapsedRealtime();
            DisplayInventoryClient.Inventory inventory;
            try {
                inventory = DisplayInventoryClient.fetchCached(activity, baseDisplayProfile(host), address);
                LimeLog.info("PiuLink launch inventory ready in " +
                        (android.os.SystemClock.elapsedRealtime() - inventoryStarted) + " ms");
            }
            catch (Exception error) {
                LimeLog.warning("Unable to load display inventory for launch from " + address + ": " +
                        error.getClass().getSimpleName() + ": " + error.getMessage());
                activity.runOnUiThread(() -> {
                    loading.dismiss();
                    if (!activity.isFinishing() && !activity.isDestroyed() && isCurrent(activity, selected)) {
                        ReminderPreferences.retryNotice(activity, R.string.monitor_unavailable, R.string.screen_connecting,
                                activity.getString(R.string.monitor_unavailable), R.string.monitor_refresh,
                                () -> connectDefaultRequest(activity, host, address, virtualApp, selected), () -> cancelReconnect(activity));
                    }
                });
                return;
            }
            activity.runOnUiThread(() -> {
                if (activity.isFinishing() || activity.isDestroyed() || !isCurrent(activity, selected)) { loading.dismiss(); return; }
                String saved = preferences(activity).getString(key(host) + DEVICE_SUFFIX, "");
                boolean effectiveVirtualApp = virtualApp;
                DisplayInventoryClient.Display target = DisplayInventoryClient.defaultDisplay(inventory, saved, effectiveVirtualApp);
                if (target == null && effectiveVirtualApp) {
                    loading.dismiss();
                    cancelReconnect(activity);
                    new TouchDialog(activity)
                            .setTitle(R.string.reminder_screen)
                            .setMessage(R.string.super_screen_missing)
                            .setPositiveButton(android.R.string.ok, null)
                            .show();
                    return;
                }
                if (target == null) {
                    loading.dismiss();
                    DisplayInventoryClient.Display current = DisplayInventoryClient.activeDesktop(inventory);
                    if (!saved.isEmpty() && current != null && !current.virtual) {
                        Runnable useDesktop = () -> {
                            ((GuardedSelection) selected).gatherDraft = false;
                            DisplayInventoryClient.Mode mode = physicalMode(activity, host, address, current);
                            prepareAndAccept(activity, host, address, selected, current, false,
                                    mode.width, mode.height, mode.fps, 0);
                        };
                        if (isVirtualSelected(activity, host) || usesPhysicalDisplayExclusively(activity, host)) {
                            ReminderPreferences.confirm(activity, R.string.screen_use_desktop, null,
                                    activity.getString(R.string.screen_missing_saved, current.name), R.string.screen_use_desktop,
                                    android.R.string.cancel, useDesktop, () -> cancelReconnect(activity));
                        } else useDesktop.run();
                        return;
                    }
                    showDisplays(activity, host, address, true, selected, inventory.exclusive, inventory.displays,
                            inventory.virtualResolutions, inventory.virtualRefreshRates);
                    return;
                }
                int width = 0, height = 0, fps = 0;
                if (effectiveVirtualApp && target.virtual) {
                    DisplayInventoryClient.Mode mode = preferredMode(activity, host, supportedModes(activity, target));
                    if (mode == null && !target.managedVirtual) {
                        loading.dismiss();
                        showVirtualResolution(activity, host, address, selected, target,
                            inventory.virtualResolutions, inventory.virtualRefreshRates, true);
                        return;
                    }
                    if (mode != null) {
                        width = mode.width;
                        height = mode.height;
                        fps = mode.fps;
                    }
                } else {
                    // A previously selected virtual mode must not dictate the stream size
                    // when returning to a physical monitor. Keep its Windows mode intact.
                    DisplayInventoryClient.Mode mode = physicalMode(activity, host, address, target);
                    width = mode.width; height = mode.height; fps = mode.fps;
                }
                boolean exclusive = target.supportsExclusiveCapture && (target.virtual ? effectiveVirtualApp :
                        !isVirtualSelected(activity, host) && usesPhysicalDisplayExclusively(activity, host));
                int scalePercent = preferredScale(activity, host, target);
                prepareAndAccept(activity, host, address, selected, target, exclusive,
                        width, height, fps, scalePercent);
            });
        }, "PiuLink saved display").start();
    }

    static DisplayInventoryClient.Mode physicalMode(Activity activity, String host, String address,
                                                     DisplayInventoryClient.Display display) {
        PreferenceConfiguration prefs = PreferenceConfiguration.readPreferences(activity);
        if (!display.virtual) {
            SharedPreferences saved = preferences(activity);
            String key = key(baseDisplayProfile(host)) + STREAM_RESOLUTION_SUFFIX;
            String revision = PreferenceConfiguration.displaySettingsRevision(activity);
            String savedFpsRevision = saved.getString(key + "fps_revision", null);
            int fps = (savedFpsRevision == null || revision.equals(savedFpsRevision))
                    ? saved.getInt(key + "fps", prefs.fps) : prefs.fps;
            String savedRevision = saved.getString(key + "revision", null);
            if (savedRevision == null || revision.equals(savedRevision) || saved.getBoolean(key + "explicit", false)) {
                int width = saved.getInt(key + "width", 0);
                int height = saved.getInt(key + "height", 0);
                if (width > 0 && height > 0) return new DisplayInventoryClient.Mode(width, height, fps);
            }
            if (!prefs.smartDisplay) return new DisplayInventoryClient.Mode(prefs.width, prefs.height, fps);
            DisplayInventoryClient.Mode stream = AutoBitratePolicy.physicalMode(AutoBitrateManager.routeFor(activity, address),
                    display.width, display.height, prefs.fps, prefs.autoBitrate, prefs.autoBitrateMode, prefs.saveDataOnMeteredNetwork);
            if (fps != prefs.fps && fps > 0) {
                stream = new DisplayInventoryClient.Mode(stream.width, stream.height, fps);
            }
            if (!prefs.autoBitrate || !com.limelight.utils.UiHelper.isTelevision(activity)) return stream;
            return AutoBitratePolicy.fitTvOutput(stream, panelModes(activity));
        }
        DisplayInventoryClient.Mode stream = AutoBitratePolicy.physicalMode(AutoBitrateManager.routeFor(activity, address),
                display.width, display.height, prefs.fps, prefs.autoBitrate, prefs.autoBitrateMode, prefs.saveDataOnMeteredNetwork);
        if (!prefs.autoBitrate || !com.limelight.utils.UiHelper.isTelevision(activity)) return stream;
        return AutoBitratePolicy.fitTvOutput(stream, panelModes(activity));
    }

    static void rememberPhysicalResolution(Activity activity, String host, int width, int height, String revision) {
        if (width <= 0 || height <= 0) return;
        String currentRevision = PreferenceConfiguration.displaySettingsRevision(activity);
        String effectiveRevision = (revision == null || revision.isEmpty()) ? currentRevision : revision;
        String key = key(baseDisplayProfile(host)) + STREAM_RESOLUTION_SUFFIX;
        preferences(activity).edit()
                .putInt(key + "width", width)
                .putInt(key + "height", height)
                .putString(key + "revision", effectiveRevision)
                .putBoolean(key + "explicit", true)
                .apply();
    }

    static void rememberStreamFps(Activity activity, String host, boolean virtual, int fps, String revision) {
        if (fps <= 0) return;
        if (virtual) {
            String superProfile = displayProfile(baseDisplayProfile(host), true);
            SharedPreferences.Editor editor = preferences(activity).edit()
                    .putInt(key(superProfile) + REFRESH_RATE_SUFFIX, fps);
            if (isSuperScreenProfile(host) && !superProfile.equals(host)) {
                editor.putInt(key(host) + REFRESH_RATE_SUFFIX, fps);
            }
            editor.apply();
            return;
        }
        String currentRevision = PreferenceConfiguration.displaySettingsRevision(activity);
        String effectiveRevision = (revision == null || revision.isEmpty()) ? currentRevision : revision;
        String key = key(baseDisplayProfile(host)) + STREAM_RESOLUTION_SUFFIX;
        preferences(activity).edit().putInt(key + "fps", fps)
                .putString(key + "fps_revision", effectiveRevision).apply();
    }

    public static void syncSavedSessionDisplay(Activity activity, String hostUuid, String address,
                                               boolean superScreen, String sessionId, CaptureChanged captureChanged) {
        if (activity == null || superScreen || hostUuid == null || hostUuid.isEmpty() ||
                address == null || address.isEmpty() || sessionId == null || sessionId.isEmpty()) {
            return;
        }
        SharedPreferences saved = preferences(activity);
        String key = key(baseDisplayProfile(hostUuid)) + STREAM_RESOLUTION_SUFFIX;
        String revision = PreferenceConfiguration.displaySettingsRevision(activity);
        String savedRevision = saved.getString(key + "revision", null);
        if (savedRevision != null && !revision.equals(savedRevision) && !saved.getBoolean(key + "explicit", false)) {
            return;
        }
        final int targetWidth = saved.getInt(key + "width", 0);
        final int targetHeight = saved.getInt(key + "height", 0);
        String savedFpsRevision = saved.getString(key + "fps_revision", null);
        final int preferredFps = (savedFpsRevision == null || revision.equals(savedFpsRevision))
                ? saved.getInt(key + "fps", 0) : 0;
        if (targetWidth <= 0 || targetHeight <= 0) return;
        new Thread(() -> {
            for (int attempt = 0; attempt < 10; attempt++) {
                if (activity.isFinishing() || activity.isDestroyed()) return;
                if (attempt > 0) {
                    try { Thread.sleep(320); } catch (InterruptedException interrupted) { return; }
                }
                try {
                    org.json.JSONObject state = DisplayInventoryClient.sessionDisplays(
                            activity, address, sessionId, "list", null, -1, true, null);
                    org.json.JSONObject desktop = state.optJSONObject("captureDesktop");
                    if (desktop == null) continue;
                    org.json.JSONObject current = desktop.optJSONObject("current");
                    org.json.JSONObject video = state.optJSONObject("encodedVideo");
                    if (current != null && current.optInt("width") == targetWidth && current.optInt("height") == targetHeight
                            && (video == null || (video.optInt("width") == targetWidth && video.optInt("height") == targetHeight))) {
                        return;
                    }
                    org.json.JSONArray modes = desktop.optJSONArray("modes");
                    if (modes == null || modes.length() == 0) return;
                    int desiredFps = preferredFps > 0 ? preferredFps : (current == null ? 60 : Math.max(1, current.optInt("fps", 60)));
                    DisplayInventoryClient.Mode best = null;
                    int bestDelta = Integer.MAX_VALUE;
                    for (int i = 0; i < modes.length(); i++) {
                        org.json.JSONObject item = modes.optJSONObject(i);
                        if (item == null) continue;
                        int w = item.optInt("width");
                        int h = item.optInt("height");
                        int f = item.optInt("fps");
                        if (w != targetWidth || h != targetHeight || f <= 0) continue;
                        int delta = Math.abs(f - desiredFps);
                        if (best == null || delta < bestDelta || (delta == bestDelta && f > best.fps)) {
                            best = new DisplayInventoryClient.Mode(w, h, f);
                            bestDelta = delta;
                        }
                    }
                    if (best == null) return;
                    String desktopKey = desktop.optString("key", "");
                    org.json.JSONObject updated = DisplayInventoryClient.sessionDisplays(
                            activity, address, sessionId, "resize-display-stream", desktopKey, -1, false, best);
                    DisplayInventoryClient.Mode confirmed = DisplayInventoryClient.confirmedDesktopMode(
                            updated, desktopKey, best, "captureDesktop");
                    if (captureChanged != null) {
                        activity.runOnUiThread(() -> {
                            if (!activity.isFinishing() && !activity.isDestroyed()) {
                                captureChanged.move(confirmed.width, confirmed.height);
                            }
                        });
                    }
                    return;
                } catch (DisplayInventoryClient.SessionError error) {
                    if ("display_mode_unavailable".equals(error.reason) || "unsupported".equals(error.reason)) {
                        return;
                    }
                } catch (Exception ignored) {
                    // Retry while initial video frame or session lease settles.
                }
            }
        }, "PiuLink saved desktop sync").start();
    }

    private static AlertDialog.Builder connectionDialog(Activity activity, boolean beforeConnection) {
        TouchDialog builder = new TouchDialog(activity);
        if (!com.limelight.utils.UiHelper.isTouchscreenClient(activity)) {
            builder.setNegativeButton(android.R.string.cancel, (dialog, which) -> dialog.cancel());
        }
        return builder.setOnCancelListener(dialog -> { if (beforeConnection) cancelReconnect(activity); });
    }

    private static android.graphics.drawable.GradientDrawable dialogListBackground(Activity activity) {
        float density = activity.getResources().getDisplayMetrics().density;
        android.graphics.drawable.GradientDrawable surface = new android.graphics.drawable.GradientDrawable();
        surface.setColor(ContextCompat.getColor(activity, R.color.airbuddy_input_fill));
        surface.setCornerRadius(Math.round(16 * density));
        surface.setStroke(Math.max(1, Math.round(density)), ContextCompat.getColor(activity, R.color.airbuddy_glass_rim_subtle));
        return surface;
    }

    private static Button stylePrimaryDialogAction(Activity activity, int textRes) {
        float density = activity.getResources().getDisplayMetrics().density;
        Button button = new Button(activity);
        button.setText(textRes);
        button.setAllCaps(false);
        button.setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 15f);
        button.setTypeface(android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL));
        button.setTextColor(ContextCompat.getColor(activity, R.color.piulink_on_accent));
        button.setBackgroundResource(R.drawable.bg_dialog_primary);
        button.setMinHeight(Math.round(48 * density));
        button.setMinimumHeight(Math.round(48 * density));
        button.setStateListAnimator(null);
        FluidMotion.installPressSpring(button);
        return button;
    }

    private static android.widget.CheckBox styleCreativeToggleTile(Activity activity, int textRes, boolean checked) {
        float density = activity.getResources().getDisplayMetrics().density;
        int hPad = Math.round(16 * density);
        int vPad = Math.round(11 * density);
        android.widget.CheckBox tile = new android.widget.CheckBox(activity);
        tile.setText(textRes);
        tile.setChecked(checked);
        tile.setButtonDrawable(null);
        tile.setCompoundDrawablesRelativeWithIntrinsicBounds(0, 0, R.drawable.bg_ios_capsule_switch, 0);
        tile.setCompoundDrawablePadding(Math.round(12 * density));
        tile.setBackgroundResource(R.drawable.bg_sheet_choice_pill);
        tile.setTextColor(ContextCompat.getColor(activity, R.color.piulink_text_primary));
        tile.setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 14f);
        tile.setTypeface(android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL));
        tile.setGravity(android.view.Gravity.START | android.view.Gravity.CENTER_VERTICAL);
        tile.setMinHeight(Math.round(48 * density));
        tile.setPaddingRelative(hPad, vPad, Math.round(14 * density), vPad);
        FluidMotion.installPressSpring(tile, 0.98f);
        return tile;
    }

    private static void cancelReconnect(Activity activity) {
        cancel(activity);
        if (activity instanceof com.limelight.Game) activity.finish();
    }

    public interface StreamSwitch { void apply(boolean endApplication, Runnable afterStopped); }

    private static boolean matchesSavedRoute(Activity activity, String host, String deviceId, boolean exclusive) {
        return deviceId.equalsIgnoreCase(preferences(activity).getString(key(host) + DEVICE_SUFFIX, "")) &&
                exclusive == usesPhysicalDisplayExclusively(activity, host);
    }

    public static void choose(Activity activity, String hostId, String hostAddress,
                              boolean beforeConnection, Selected selected) {
        chooseRequest(activity, hostId, hostAddress, beforeConnection, guard(activity, selected));
    }
    private static void chooseRequest(Activity activity, String hostId, String hostAddress,
                                      boolean beforeConnection, Selected selected) {
        loadChoices(activity, hostId, hostAddress, beforeConnection, selected, false, null, null);
    }

    public interface StreamMode {
        boolean supports(int width, int height, int fps);
        void applied(int fps);
        default void resolutionApplied(DisplayInventoryClient.Mode desktop, boolean virtual, String revision) {}
        default void superScreenSwitched(boolean superScreen, int width, int height, int fps) {}
    }

    public interface CaptureChanged { void move(int width, int height); }

    public interface StreamDisplaySelected {
        void accept(int index, int width, int height, int fps, String requestId, boolean superScreen);
    }

    public interface StreamDisplayAttachment extends AutoCloseable {
        void revealMonitors();
        @Override void close();
    }

    public static StreamDisplayAttachment attachStreamDisplays(Activity activity, String host, String address,
            String session, CaptureChanged captureChanged, StreamMode streamMode, StreamSwitch callback,
            StreamDisplaySelected onReady, LinearLayout panel) {
        GuardedSelection selection = streamSelection(activity, host, address, session, captureChanged,
                streamMode, callback, onReady, false);
        SessionDisplayControls controls = showSessionPanel(activity, host, address, selection, panel);
        return new StreamDisplayAttachment() {
            @Override public void revealMonitors() { controls.revealMonitors(); }
            @Override public void close() { controls.close(); }
        };
    }

    private static final java.util.Set<Activity> liveChanges = java.util.Collections.newSetFromMap(new java.util.WeakHashMap<>());

    public static void quickSwitchStreamDisplay(Activity activity, String host, String address, String session,
            int dx, int dy, CaptureChanged captureChanged, StreamMode streamMode, StreamSwitch callback,
            StreamDisplaySelected onReady, Runnable revealMonitors) {
        if (liveChanges.contains(activity)) return;
        GuardedSelection selection = streamSelection(activity, host, address, session, captureChanged,
                streamMode, callback, onReady, true);
        DesktopLayout.Direction direction = dx < 0 ? DesktopLayout.Direction.LEFT : dx > 0 ? DesktopLayout.Direction.RIGHT :
                dy < 0 ? DesktopLayout.Direction.UP : dy > 0 ? DesktopLayout.Direction.DOWN : null;
        loadChoices(activity, host, address, false, selection, true, direction, revealMonitors);
    }

    private static GuardedSelection streamSelection(Activity activity, String host, String address, String session,
            CaptureChanged captureChanged, StreamMode streamMode, StreamSwitch callback, StreamDisplaySelected onReady,
            boolean resetSelection) {
        Selected selected = (index, width, height, fps, requestId) ->
                onReady.accept(index, width, height, fps, requestId, isSuperScreenProfile(host));
        // Closing and reopening the inline view must preserve acknowledgements from the active stream.
        GuardedSelection selection = resetSelection ? guard(activity, selected) :
                new GuardedSelection(activity, selected, generation(activity));
        selection.streamDisplaySelected = onReady;
        selection.address = address;
        selection.streamSwitch = callback;
        selection.session = session;
        selection.captureChanged = captureChanged;
        selection.streamMode = streamMode;
        return selection;
    }

    private static void loadChoices(Activity activity, String hostId, String hostAddress, boolean beforeConnection,
            Selected selected, boolean quick, DesktopLayout.Direction direction, Runnable revealMonitors) {
        ReminderNotifications.Progress loading = quick ? null : ReminderNotifications.progress(activity,
                R.string.screen_connecting, activity.getText(R.string.monitor_select_title),
                activity.getText(R.string.monitor_loading), () -> {
                    if (beforeConnection) cancelReconnect(activity);
                    else cancel(activity);
                });
        new Thread(() -> {
            DisplayInventoryClient.Inventory inventory = null;
            try {
                String uuid = baseDisplayProfile(hostId);
                inventory = quick ? DisplayInventoryClient.fetchCached(activity, uuid, hostAddress) :
                        DisplayInventoryClient.fetch(activity, uuid, hostAddress);
                LimeLog.info("Loaded " + inventory.displays.size() + " named displays from " + hostAddress);
            } catch (Exception exception) {
                // The UI below offers retry and never invents monitor rows.
                LimeLog.warning("Unable to load named displays from " + hostAddress + ": " +
                        exception.getClass().getSimpleName() + ": " + exception.getMessage());
            }
            DisplayInventoryClient.Inventory result = inventory;
            activity.runOnUiThread(() -> {
                if (loading != null) loading.dismiss();
                if (activity.isFinishing() || activity.isDestroyed() || !isCurrent(activity, selected)) return;
                if (quick) {
                    if (result == null || result.displays.isEmpty()) revealMonitors.run();
                    else switchQuickDisplay(activity, hostId, (GuardedSelection)selected, result, direction, revealMonitors);
                } else if (result == null || result.displays.isEmpty()) {
                    showUnavailable(activity, hostId, hostAddress, beforeConnection, selected);
                } else {
                        showDisplays(activity, hostId, hostAddress, beforeConnection, selected, result.exclusive,
                                result.displays, result.virtualResolutions,
                                result.virtualRefreshRates);
                }
            });
        }, "PiuLink display inventory").start();
    }

    private static void switchQuickDisplay(Activity activity, String host, GuardedSelection selection,
            DisplayInventoryClient.Inventory inventory, DesktopLayout.Direction direction, Runnable revealMonitors) {
        if (!inventory.supportsSessionDisplays || inventory.exclusive || isSuperScreenProfile(host)) {
            revealMonitors.run();
            return;
        }
        List<DisplayInventoryClient.Display> screens = new ArrayList<>();
        for (DisplayInventoryClient.Display display : inventory.displays)
            if (!display.isSuperScreenTarget() && display.isActive()) screens.add(display);
        int current = currentScreen(activity, host, screens);
        if (direction != null && current >= 0 && screens.get(current).bounds != null) {
            int next = DesktopLayout.neighbor(screens, current, direction);
            if (next >= 0) switchTo(activity, host, selection, screens.get(next), null);
            else android.widget.Toast.makeText(activity, R.string.no_screen_direction, android.widget.Toast.LENGTH_SHORT).show();
            return;
        }
        int other = DesktopLayout.onlyOtherActive(screens, current);
        if (direction == null && other >= 0) {
            switchTo(activity, host, selection, screens.get(other), null);
            return;
        }
        revealMonitors.run();
    }

    private static int currentScreen(Activity activity, String host, List<DisplayInventoryClient.Display> screens) {
        String saved = preferences(activity).getString(key(host) + DEVICE_SUFFIX, "");
        int savedIndex = -1, primary = -1;
        for (int i = 0; i < screens.size(); i++) {
            DisplayInventoryClient.Display display = screens.get(i);
            if (display.selected) return i;
            if (display.deviceId.equalsIgnoreCase(saved)) savedIndex = i;
            if (display.primary) primary = i;
        }
        return savedIndex >= 0 ? savedIndex : primary;
    }

    private static void switchTo(Activity activity, String host, GuardedSelection selection,
            DisplayInventoryClient.Display target, Runnable onCaptured) {
        switchTo(activity, host, selection, target, onCaptured, true);
    }

    private static void switchTo(Activity activity, String host, GuardedSelection selection,
            DisplayInventoryClient.Display target, Runnable onCaptured, boolean remember) {
        if (liveChanges.contains(activity)) return;
        liveChanges.add(activity);
        new Thread(() -> {
            String failure = null;
            DisplayInventoryClient.Display confirmed = null;
            try {
                String uuid = baseDisplayProfile(host);
                DisplayInventoryClient.Inventory inventory = DisplayInventoryClient.fetch(activity, uuid, selection.address);
                confirmed = DisplayInventoryClient.confirmSessionCapture(inventory, target,
                        device -> DisplayInventoryClient.sessionDisplays(activity, selection.address, selection.session,
                                device == null ? "list" : "capture", device, -1, false));
            } catch (DisplayInventoryClient.SessionError error) { failure = error.reason; }
            catch (Exception error) { failure = "unavailable"; }
            String result = failure;
            DisplayInventoryClient.Display acknowledged = confirmed;
            activity.runOnUiThread(() -> {
                liveChanges.remove(activity);
                if (activity.isFinishing() || activity.isDestroyed() || !isCurrent(activity, selection)) return;
                if (result != null) {
                    int message = "invalid_request".equals(result) || "unsupported".equals(result)
                            ? R.string.screen_live_update : R.string.screen_live_failed;
                    android.widget.Toast.makeText(activity, message, android.widget.Toast.LENGTH_LONG).show();
                    return;
                }
                selection.captureChanged.move(acknowledged.width, acknowledged.height);
                if (remember) {
                    preferences(activity).edit().putString(key(host) + DEVICE_SUFFIX, acknowledged.deviceId)
                            .putBoolean(key(host) + ":virtual", acknowledged.virtual)
                            .putBoolean(key(host) + EXCLUSIVE_SUFFIX, false)
                            .putBoolean(key(baseDisplayProfile(host)) + PREFER_SUPER_SCREEN_SUFFIX,
                                    acknowledged.virtual && isSuperScreenProfile(host))
                            .apply();
                }
                android.widget.Toast.makeText(activity, acknowledged.name, android.widget.Toast.LENGTH_SHORT).show();
                if (onCaptured != null) onCaptured.run();
            });
        }, "PiuLink live capture").start();
    }

    private static SessionDisplayControls showSessionPanel(Activity activity, String host, String address,
            GuardedSelection selection, LinearLayout parent) {
        final String physicalProfile = baseDisplayProfile(host);
        final String superProfile = displayProfile(physicalProfile, true);
        final boolean[] liveSuperScreen = { isSuperScreenProfile(host) };
        StreamMode streamMode = new StreamMode() {
            @Override public boolean supports(int width, int height, int fps) {
                return selection.streamMode.supports(width, height, fps);
            }
            @Override public void applied(int fps) {
                rememberStreamFps(activity, host, liveSuperScreen[0], fps,
                        PreferenceConfiguration.displaySettingsRevision(activity));
                selection.streamMode.applied(fps);
            }
            @Override public void resolutionApplied(DisplayInventoryClient.Mode desktop, boolean virtual, String revision) {
                if (!isCurrent(activity, selection)) return;
                selection.captureChanged.move(desktop.width, desktop.height);
                if (virtual) {
                    SharedPreferences.Editor editor = preferences(activity).edit()
                            .putString(key(superProfile) + RESOLUTION_SUFFIX, desktop.resolution())
                            .putInt(key(superProfile) + REFRESH_RATE_SUFFIX, desktop.fps);
                    if (isSuperScreenProfile(host) && !superProfile.equals(host)) {
                        editor.putString(key(host) + RESOLUTION_SUFFIX, desktop.resolution())
                                .putInt(key(host) + REFRESH_RATE_SUFFIX, desktop.fps);
                    }
                    editor.apply();
                } else {
                    rememberPhysicalResolution(activity, physicalProfile, desktop.width, desktop.height, revision);
                }
            }
            @Override public void superScreenSwitched(boolean superScreen, int width, int height, int fps) {
                if (!isCurrent(activity, selection)) return;
                liveSuperScreen[0] = superScreen;
                setSuperScreenPreferred(activity, physicalProfile, superScreen);
                selection.streamMode.superScreenSwitched(superScreen, width, height, fps);
            }
        };
        return SessionDisplayControls.open(activity, address, selection.session, streamMode, (panel, inventory) -> {
            String activeProfile = liveSuperScreen[0] ? superProfile : physicalProfile;
            int currentIndex = currentScreen(activity, activeProfile, inventory.displays);
            DisplayInventoryClient.Display current = currentIndex < 0 ? null : inventory.displays.get(currentIndex);
            String savedPhysical = preferences(activity).getString(key(physicalProfile) + DEVICE_SUFFIX, "");
            String savedVirtual = preferences(activity).getString(key(superProfile) + DEVICE_SUFFIX, "");
            DisplayInventoryClient.Display virtual = DisplayInventoryClient.defaultDisplay(inventory, savedVirtual, true);
            boolean superScreen = current != null && current.virtual && inventory.exclusive;
            liveSuperScreen[0] = superScreen;
            boolean canPrepare = selection.session != null && !selection.session.isEmpty();
            DisplayInventoryClient.Display physical = physicalReturnTarget(inventory.displays, savedPhysical);
            Runnable useSuperScreen = null;
            if (virtual != null && MoonBridge.rustDisplayRouteAction(true, superScreen, inventory.exclusive,
                    superScreen, virtual.isActive(), inventory.supportsSessionDisplays,
                    canPrepare) == PREPARE_TOPOLOGY) {
                Runnable fallback = () -> panel.trackConfirmation(
                        changeStreamTopology(activity, activeProfile, selection, virtual, true));
                if (inventory.supportsSessionDisplays && canPrepare) {
                    DisplayInventoryClient.Mode targetSuperMode =
                            preferredLiveSuperScreenMode(activity, superProfile, virtual, selection.streamMode);
                    useSuperScreen = () -> panel.switchSuperScreen(true, virtual.deviceId, targetSuperMode, fallback);
                } else {
                    useSuperScreen = fallback;
                }
            }
            if (canPrepare && superScreen) {
                Runnable fallback = () -> panel.trackConfirmation(
                        changeStreamTopology(activity, activeProfile, selection, physical, false));
                if (inventory.supportsSessionDisplays) {
                    DisplayInventoryClient.Mode savedPhysMode = savedPhysicalSessionMode(activity, physicalProfile);
                    String targetPhysId = physical == null ? null : physical.deviceId;
                    useSuperScreen = () -> panel.switchSuperScreen(false, targetPhysId, savedPhysMode, fallback);
                } else {
                    useSuperScreen = fallback;
                }
            }
            panel.addSuperScreen(superScreen, virtual != null, useSuperScreen);
            panel.addVirtualExtension(inventory, target -> switchTo(activity, activeProfile, selection, target, panel::refresh, false));

            for (DisplayInventoryClient.Display display : inventory.displays) {
                if (display.isSuperScreenTarget()) continue;
                boolean captured = display == current;
                int action = MoonBridge.rustDisplayRouteAction(false, captured, inventory.exclusive,
                        superScreen, display.isActive(), inventory.supportsSessionDisplays, canPrepare);
                Runnable select = switch (action) {
                    case CAPTURE_LIVE -> () -> switchTo(activity, physicalProfile, selection, display, panel::refresh);
                    case PREPARE_TOPOLOGY -> {
                        Runnable fallback = () -> panel.trackConfirmation(
                                changeStreamTopology(activity, activeProfile, selection, display, false));
                        if (superScreen && inventory.supportsSessionDisplays && canPrepare) {
                            DisplayInventoryClient.Mode savedPhysMode = savedPhysicalSessionMode(activity, physicalProfile);
                            yield () -> {
                                preferences(activity).edit()
                                        .putString(key(physicalProfile) + DEVICE_SUFFIX, display.deviceId)
                                        .putBoolean(key(physicalProfile) + ":virtual", false)
                                        .putBoolean(key(physicalProfile) + EXCLUSIVE_SUFFIX, false)
                                        .apply();
                                panel.switchSuperScreen(false, display.deviceId, savedPhysMode, fallback);
                            };
                        }
                        yield fallback;
                    }
                    default -> null;
                };
                panel.addTarget(display, captured, select, !inventory.exclusive);
                if (action == TOGGLE_EXCLUSIVE && display.supportsExclusiveCapture) {
                    panel.addSingleDisplayOption(inventory.exclusive, () -> panel.trackConfirmation(
                            changeStreamTopology(activity, physicalProfile, selection, display, !inventory.exclusive)));
                }
            }
        }, parent);
    }

    private static DisplayInventoryClient.Mode savedPhysicalSessionMode(Activity activity, String physicalProfile) {
        SharedPreferences saved = preferences(activity);
        String key = key(physicalProfile) + STREAM_RESOLUTION_SUFFIX;
        String revision = PreferenceConfiguration.displaySettingsRevision(activity);
        String savedRevision = saved.getString(key + "revision", null);
        if (savedRevision != null && !revision.equals(savedRevision) && !saved.getBoolean(key + "explicit", false)) {
            return null;
        }
        int width = saved.getInt(key + "width", 0);
        int height = saved.getInt(key + "height", 0);
        String savedFpsRevision = saved.getString(key + "fps_revision", null);
        int fps = (savedFpsRevision == null || revision.equals(savedFpsRevision))
                ? saved.getInt(key + "fps", 0) : 0;
        if (width > 0 && height > 0) {
            return new DisplayInventoryClient.Mode(width, height, fps);
        }
        return null;
    }

    private static DisplayInventoryClient.Mode preferredLiveSuperScreenMode(Activity activity, String superProfile,
            DisplayInventoryClient.Display virtual, StreamMode streamMode) {
        List<DisplayInventoryClient.Mode> advertised = supportedModes(activity, virtual);
        if (!advertised.isEmpty()) {
            DisplayInventoryClient.Mode chosen = preferredMode(activity, superProfile, advertised);
            if (chosen != null) return chosen;
        }
        SharedPreferences saved = preferences(activity);
        String savedRes = saved.getString(key(superProfile) + RESOLUTION_SUFFIX, null);
        int savedFps = saved.getInt(key(superProfile) + REFRESH_RATE_SUFFIX, 0);
        if (savedRes != null && savedRes.contains("x")) {
            String[] parts = savedRes.split("x");
            if (parts.length == 2) {
                try {
                    int w = Integer.parseInt(parts[0].trim());
                    int h = Integer.parseInt(parts[1].trim());
                    int fps = savedFps > 0 ? savedFps : 60;
                    if (w >= 640 && h >= 360 && (streamMode == null || streamMode.supports(w, h, fps))) {
                        return new DisplayInventoryClient.Mode(w, h, fps);
                    }
                } catch (NumberFormatException ignored) {}
            }
        }
        // Default to the client panel's native landscape geometry when entering Super Screen for the first time.
        Display defaultDisplay = activity.getWindowManager().getDefaultDisplay();
        android.graphics.Point size = new android.graphics.Point();
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.M) {
            Display.Mode current = defaultDisplay.getMode();
            size.set(current.getPhysicalWidth(), current.getPhysicalHeight());
        } else {
            defaultDisplay.getRealSize(size);
        }
        int rawW = Math.max(size.x, size.y) & ~1;
        int rawH = Math.min(size.x, size.y) & ~1;
        int maxHz = maximumPanelFps(activity);
        int targetFps = maxHz >= 120 ? 120 : (maxHz >= 90 ? 90 : 60);
        if (rawW >= 1280 && rawH >= 720 && rawW <= 4096 && rawH <= 2560) {
            if (streamMode == null || streamMode.supports(rawW, rawH, targetFps)) {
                return new DisplayInventoryClient.Mode(rawW, rawH, targetFps);
            }
            if (streamMode.supports(rawW, rawH, 60)) {
                return new DisplayInventoryClient.Mode(rawW, rawH, 60);
            }
        }
        return new DisplayInventoryClient.Mode(1920, 1080, 60);
    }

    private static DisplayInventoryClient.Display physicalReturnTarget(
            List<DisplayInventoryClient.Display> displays, String saved) {
        DisplayInventoryClient.Display first = null, primary = null;
        for (DisplayInventoryClient.Display display : displays) {
            if (display.virtual) continue;
            if (display.deviceId.equalsIgnoreCase(saved)) return display;
            if (first == null) first = display;
            if (display.primary) primary = display;
        }
        return primary != null ? primary : first;
    }

    private static AlertDialog changeStreamTopology(Activity activity, String currentProfile, GuardedSelection current,
            DisplayInventoryClient.Display target, boolean exclusive) {
        if (!isCurrent(activity, current) || activity.isFinishing() || activity.isDestroyed() ||
                current.streamSwitch == null) return null;

        boolean superScreen = target != null && target.virtual && exclusive;
        String nextProfile = displayProfile(baseDisplayProfile(currentProfile), superScreen);
        DisplayInventoryClient.Mode preferred = target == null ? null : target.virtual
                ? preferredMode(activity, nextProfile, supportedModes(activity, target))
                : physicalMode(activity, nextProfile, current.address, target);
        // Legacy inventory may omit virtual modes or the inactive physical screens.
        // With no explicit mode the Host chooses the Windows mode after restoring the original desktop.
        DisplayInventoryClient.Mode mode = preferred == null ? new DisplayInventoryClient.Mode(0, 0, 0) : preferred;

        int title = superScreen ? R.string.stream_enable_super_screen :
                exclusive ? R.string.stream_only_display : R.string.stream_restore_displays;
        int message = superScreen ? R.string.stream_super_screen_transition :
                exclusive ? R.string.stream_only_display_transition : R.string.stream_restore_displays_transition;
        AlertDialog confirmation = new TouchDialog(activity)
                .setTitle(title)
                .setMessage(message)
                .setNegativeButton(android.R.string.cancel, null)
                .setPositiveButton(R.string.stream_switch_display_now, (dialog, which) -> {
                    if (!isCurrent(activity, current) || activity.isFinishing() || activity.isDestroyed() ||
                            current.streamSwitch == null) return;
                    GuardedSelection next = new GuardedSelection(activity, (index, width, height, fps, requestId) ->
                            current.streamDisplaySelected.accept(index, width, height, fps, requestId, superScreen),
                            current.generation);
                    next.gatherDraft = false;
                    next.preserveSavedDisplay = target == null;
                    StreamSwitch switcher = current.streamSwitch;
                    current.streamSwitch = null;
                    // The protected Host lease cannot change topology while its old application is retained.
                    switcher.apply(true, () -> {
                        if (isCurrent(activity, next) && !activity.isFinishing() && !activity.isDestroyed())
                            prepareAndAccept(activity, nextProfile, current.address, next, target, exclusive,
                                    mode.width, mode.height, mode.fps, 0);
                    });
                }).show();
        TouchDialog.positionOnStreamLeft(confirmation, activity);
        return confirmation;
    }

    private static void showDisplays(Activity activity, String hostId, String hostAddress,
                                     boolean beforeConnection, Selected selected, boolean hostExclusive,
                                     List<DisplayInventoryClient.Display> displays,
                                     List<DisplayInventoryClient.Resolution> virtualResolutions,
                                     List<Integer> virtualRefreshRates) {
        SharedPreferences preferences = preferences(activity);
        String savedDevice = preferences.getString(key(hostId) + DEVICE_SUFFIX, "");
        List<DisplayInventoryClient.Display> choices = new ArrayList<>();
        boolean superScreen = isSuperScreenProfile(hostId);
        for (DisplayInventoryClient.Display display : displays) {
            if (superScreen ? display.isSuperScreenTarget() : !display.virtual || display.isActive()) choices.add(display);
        }
        if (choices.isEmpty()) {
            showUnavailable(activity, hostId, hostAddress, beforeConnection, selected);
            return;
        }

        int selectedRow = -1;
        int configuredRow = -1;
        int primaryPhysicalRow = -1;
        String[] rows = new String[choices.size()];
        for (int i = 0; i < choices.size(); i++) {
            DisplayInventoryClient.Display display = choices.get(i);
            rows[i] = display.virtual && superScreen ? formatMerge(activity, display) : format(activity, display);
            if (display.deviceId.equalsIgnoreCase(savedDevice)) selectedRow = i;
            if (display.selected) configuredRow = i;
            if (!display.virtual && display.primary) primaryPhysicalRow = i;
        }
        // A removed/reordered monitor must never silently turn into the first row, which is
        // normally the exclusive virtual desktop. Prefer the Host's current target, then the
        // Windows primary physical display, and only then the first available row.
        if (selectedRow < 0) selectedRow = configuredRow;
        if (selectedRow < 0) selectedRow = primaryPhysicalRow;
        if (selectedRow < 0) selectedRow = 0;
        final int[] choice = {selectedRow};
        int padding = Math.round(18 * activity.getResources().getDisplayMetrics().density);
        android.widget.CheckBox gather = styleCreativeToggleTile(activity,
                R.string.monitor_gather_physical, gathersWindows(activity, hostId));

        DisplayInventoryClient.Display initiallySelected = choices.get(selectedRow);
        android.widget.CheckBox physicalExclusive = styleCreativeToggleTile(activity,
                R.string.monitor_physical_exclusive,
                !initiallySelected.virtual && usesPhysicalDisplayExclusively(activity, hostId));

        TextView summary = new TextView(activity);
        summary.setText(R.string.monitor_selection_summary);
        summary.setTextColor(ContextCompat.getColor(activity, R.color.piulink_text_secondary));
        summary.setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 13.5f);

        TextView virtualGatherHint = new TextView(activity);
        virtualGatherHint.setText(R.string.monitor_virtual_gather_hint);
        virtualGatherHint.setTextColor(ContextCompat.getColor(activity, R.color.piulink_text_secondary));
        virtualGatherHint.setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 12.5f);
        virtualGatherHint.setPadding(0, padding / 2, 0, 0);

        Button refreshButton = new Button(activity);
        refreshButton.setText(R.string.monitor_refresh);
        refreshButton.setAllCaps(false);
        refreshButton.setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 13f);
        refreshButton.setTextColor(ContextCompat.getColor(activity, R.color.piulink_text_primary));
        refreshButton.setMinHeight(0);
        refreshButton.setMinimumHeight(0);
        refreshButton.setMinWidth(0);
        refreshButton.setMinimumWidth(0);
        refreshButton.setPadding(padding * 2 / 3, padding / 4, padding * 2 / 3, padding / 4);
        android.graphics.drawable.GradientDrawable refreshPill = new android.graphics.drawable.GradientDrawable();
        refreshPill.setColor(ContextCompat.getColor(activity, R.color.piulink_surface_secondary));
        refreshPill.setCornerRadius(padding);
        refreshPill.setStroke(Math.max(1, Math.round(activity.getResources().getDisplayMetrics().density)),
                ContextCompat.getColor(activity, R.color.airbuddy_input_rim));
        refreshButton.setBackground(refreshPill);
        FluidMotion.installPressSpring(refreshButton);

        LinearLayout summaryRow = new LinearLayout(activity);
        summaryRow.setOrientation(LinearLayout.HORIZONTAL);
        summaryRow.setGravity(android.view.Gravity.CENTER_VERTICAL);
        summaryRow.setPadding(0, 0, 0, padding / 2);
        LinearLayout.LayoutParams summaryParams = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
        summaryParams.setMarginEnd(padding / 2);
        summaryRow.addView(summary, summaryParams);
        summaryRow.addView(refreshButton, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));

        // Some landscape Android builds collapse AlertDialog's positive action while
        // retaining the negative action. Keep the primary action inside the page so
        // it remains visible with every dialog-button policy.
        Button applyButton = stylePrimaryDialogAction(activity,
                beforeConnection ? R.string.monitor_connect : R.string.monitor_apply_reconnect);

        ListView displayList = new ListView(activity);
        displayList.setChoiceMode(ListView.CHOICE_MODE_SINGLE);
        displayList.setSelector(android.R.color.transparent);
        displayList.setDivider(new android.graphics.drawable.ColorDrawable(android.graphics.Color.TRANSPARENT));
        displayList.setDividerHeight(Math.max(1, padding / 3));
        displayList.setBackgroundColor(android.graphics.Color.TRANSPARENT);
        displayList.setPadding(0, 0, 0, 0);
        displayList.setClipToPadding(false);
        displayList.setAdapter(new ArrayAdapter<>(activity,
                R.layout.detail_sheet_option, rows));
        displayList.setItemChecked(selectedRow, true);
        FluidMotion.installListRowSprings(displayList);

        LinearLayout virtualOptions = new LinearLayout(activity);
        virtualOptions.setOrientation(LinearLayout.VERTICAL);
        virtualOptions.setPadding(padding, 0, 0, 0);
        TextView scaleLabel = new TextView(activity);
        scaleLabel.setText(R.string.monitor_scale_label);
        scaleLabel.setTextColor(ContextCompat.getColor(activity, R.color.piulink_text_primary));
        scaleLabel.setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 13.5f);
        scaleLabel.setTypeface(android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL));
        scaleLabel.setPadding(0, padding / 2, 0, padding / 3);
        final int[] scaleSelection = {0};
        HorizontalScrollView scaleScroll = new HorizontalScrollView(activity);
        scaleScroll.setHorizontalScrollBarEnabled(false);
        LinearLayout scaleChips = new LinearLayout(activity);
        scaleChips.setOrientation(LinearLayout.HORIZONTAL);
        scaleScroll.addView(scaleChips);
        TextView scaleHint = new TextView(activity);
        scaleHint.setText(R.string.monitor_scale_summary);
        scaleHint.setTextColor(ContextCompat.getColor(activity, R.color.piulink_text_secondary));
        scaleHint.setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 12.5f);
        scaleHint.setPadding(0, padding / 3, 0, 0);
        virtualOptions.addView(scaleLabel);
        virtualOptions.addView(scaleScroll, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        virtualOptions.addView(scaleHint);

        LinearLayout selectors = new LinearLayout(activity);
        android.util.DisplayMetrics windowMetrics = activity.getResources().getDisplayMetrics();
        boolean compactWidth = windowMetrics.widthPixels / windowMetrics.density < 600;
        selectors.setOrientation(compactWidth ? LinearLayout.VERTICAL : LinearLayout.HORIZONTAL);
        int displayListHeight = Math.max(Math.round((compactWidth ? 176 : 220) * windowMetrics.density),
                Math.min(Math.round((compactWidth ? 300 : 420) * windowMetrics.density),
                        Math.round(windowMetrics.heightPixels * (compactWidth ? 0.34f : 0.48f))));
        int optionsWidth = Math.max(Math.round(180 * windowMetrics.density),
                Math.min(Math.round(300 * windowMetrics.density),
                        Math.round(windowMetrics.widthPixels * 0.28f)));
        if (compactWidth) {
            selectors.addView(displayList, new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, displayListHeight));
            virtualOptions.setPadding(0, padding / 2, 0, 0);
            selectors.addView(virtualOptions, new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        }
        else {
            selectors.addView(displayList, new LinearLayout.LayoutParams(0, displayListHeight, 1f));
            selectors.addView(virtualOptions, new LinearLayout.LayoutParams(
                    optionsWidth, ViewGroup.LayoutParams.WRAP_CONTENT));
        }

        LinearLayout content = new LinearLayout(activity);
        content.setOrientation(LinearLayout.VERTICAL);
        content.setPadding(padding, padding / 4, padding, padding);
        content.addView(summaryRow);
        content.addView(selectors);
        content.addView(virtualGatherHint);
        LinearLayout.LayoutParams exclParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        exclParams.topMargin = padding / 2;
        content.addView(physicalExclusive, exclParams);
        LinearLayout.LayoutParams gatherParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        gatherParams.topMargin = padding / 3;
        content.addView(gather, gatherParams);
        LinearLayout.LayoutParams applyParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        applyParams.topMargin = padding * 3 / 4;
        content.addView(applyButton, applyParams);

        Runnable updateOptions = () -> {
            DisplayInventoryClient.Display display = choices.get(choice[0]);
            boolean exclusive = physicalExclusive.isChecked();
            virtualOptions.setVisibility(display.virtual ? View.GONE : View.VISIBLE);
            virtualGatherHint.setVisibility(display.virtual && superScreen ? View.VISIBLE : View.GONE);
            physicalExclusive.setVisibility(!display.virtual && display.supportsExclusiveCapture ? View.VISIBLE : View.GONE);
            gather.setVisibility(!display.virtual && !exclusive ? View.VISIBLE : View.GONE);
            boolean canScale = !display.scaleOptions.isEmpty();
            scaleLabel.setVisibility(canScale ? View.VISIBLE : View.GONE);
            scaleScroll.setVisibility(canScale ? View.VISIBLE : View.GONE);
            scaleHint.setVisibility(canScale ? View.VISIBLE : View.GONE);
            if (canScale && !display.deviceId.equals(scaleScroll.getTag())) {
                configureScaleChips(activity, preferences, hostId, display, scaleChips, scaleSelection);
                scaleScroll.setTag(display.deviceId);
            }
        };
        displayList.setOnItemClickListener((parent, view, position, id) -> {
            choice[0] = position;
            displayList.setItemChecked(position, true);
            updateOptions.run();
        });
        physicalExclusive.setOnCheckedChangeListener((button, checked) -> updateOptions.run());
        updateOptions.run();

        final AlertDialog[] dialogReference = new AlertDialog[1];
        applyButton.setOnClickListener(view -> {
            DisplayInventoryClient.Display display = choices.get(choice[0]);
            if (display.virtual && superScreen) {
                if (dialogReference[0] != null) dialogReference[0].dismiss();
                showVirtualResolution(activity, hostId, hostAddress, selected, display,
                    virtualResolutions, virtualRefreshRates, beforeConnection); return;
            }
            boolean exclusive = !display.virtual && display.supportsExclusiveCapture && physicalExclusive.isChecked();
            if (selected instanceof GuardedSelection)
                ((GuardedSelection) selected).gatherDraft = gather.isChecked();
            DisplayInventoryClient.Mode mode = physicalMode(activity, hostId, hostAddress, display);
            int rate = mode.fps;
            int scalePercent = selectedScale(choices.get(choice[0]), scaleSelection[0]);
            if (dialogReference[0] != null) dialogReference[0].dismiss();
            if (beforeConnection) prepareAndAccept(activity, hostId, hostAddress,
                    selected, display, exclusive, mode.width, mode.height, rate, scalePercent);
            else saveAndAccept(activity, hostId, selected, display,
                    exclusive, mode.width, mode.height, rate, scalePercent);
        });

        ScrollView scrollContent = new ScrollView(activity);
        scrollContent.setFillViewport(true);
        scrollContent.addView(content);
        AlertDialog alertDialog = connectionDialog(activity, beforeConnection)
                .setTitle(R.string.monitor_select_title)
                .setView(scrollContent)
                .create();
        dialogReference[0] = alertDialog;
        refreshButton.setOnClickListener(view -> {
            alertDialog.dismiss();
            chooseRequest(activity, hostId, hostAddress, beforeConnection, selected);
        });
        installTvDialogNavigation(alertDialog, displayList, -1);
        alertDialog.show();
    }

    private static List<DisplayInventoryClient.Mode> panelModes(Activity activity) {
        Display panel = activity.getWindowManager().getDefaultDisplay();
        List<DisplayInventoryClient.Mode> available = new ArrayList<>();
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.M) {
            for (Display.Mode mode : panel.getSupportedModes())
                available.add(new DisplayInventoryClient.Mode(mode.getPhysicalWidth(), mode.getPhysicalHeight(),
                        Math.round(mode.getRefreshRate())));
        } else {
            android.graphics.Point size = new android.graphics.Point();
            panel.getRealSize(size);
            available.add(new DisplayInventoryClient.Mode(size.x, size.y, Math.round(panel.getRefreshRate())));
            for (float hz : panel.getSupportedRefreshRates())
                available.add(new DisplayInventoryClient.Mode(size.x, size.y, Math.round(hz)));
        }
        return available;
    }

    private static int maximumPanelFps(Activity activity) {
        int maximum = Math.round(activity.getWindowManager().getDefaultDisplay().getRefreshRate());
        for (DisplayInventoryClient.Mode mode : panelModes(activity)) maximum = Math.max(maximum, mode.fps);
        return maximum;
    }

    private static List<DisplayInventoryClient.Mode> supportedModes(Activity activity, DisplayInventoryClient.Display display) {
        int maximum = maximumPanelFps(activity);
        List<DisplayInventoryClient.Mode> result = new ArrayList<>();
        for (DisplayInventoryClient.Mode mode : display.modes)
            if (mode.fps <= maximum) result.add(mode);
        return result;
    }

    private static DisplayInventoryClient.Mode preferredMode(Activity activity, String host, List<DisplayInventoryClient.Mode> modes) {
        String superProfile = displayProfile(baseDisplayProfile(host), true);
        SharedPreferences saved = preferences(activity);
        String resolution = saved.getString(key(host) + RESOLUTION_SUFFIX,
                saved.getString(key(superProfile) + RESOLUTION_SUFFIX, "1920x1080"));
        int fps = saved.getInt(key(host) + REFRESH_RATE_SUFFIX,
                saved.getInt(key(superProfile) + REFRESH_RATE_SUFFIX, 60));
        return selectPreferredVirtualMode(resolution, fps, modes);
    }

    static DisplayInventoryClient.Mode selectPreferredVirtualMode(String resolution, int fps,
                                                                  List<DisplayInventoryClient.Mode> modes) {
        if (modes == null || modes.isEmpty()) return null;
        for (DisplayInventoryClient.Mode mode : modes) {
            if (mode.resolution().equals(resolution) && mode.fps == fps) return mode;
        }
        DisplayInventoryClient.Mode sameResolution = null;
        int bestDelta = Integer.MAX_VALUE;
        for (DisplayInventoryClient.Mode mode : modes) {
            if (!mode.resolution().equals(resolution)) continue;
            int delta = Math.abs(mode.fps - fps);
            if (sameResolution == null || delta < bestDelta || (delta == bestDelta && mode.fps > sameResolution.fps)) {
                sameResolution = mode;
                bestDelta = delta;
            }
        }
        if (sameResolution != null) return sameResolution;
        for (DisplayInventoryClient.Mode mode : modes) {
            if (mode.resolution().equals("1920x1080") && mode.fps == 60) return mode;
        }
        for (DisplayInventoryClient.Mode mode : modes) {
            if (mode.resolution().equals("1920x1080")) return mode;
        }
        return modes.get(0);
    }

    private static void showVirtualResolution(Activity activity, String hostId, String hostAddress,
            Selected selected, DisplayInventoryClient.Display display,
            List<DisplayInventoryClient.Resolution> ignoredSizes, List<Integer> ignoredRates, boolean beforeConnection) {
        List<DisplayInventoryClient.Mode> modes = supportedModes(activity, display);
        if (modes.isEmpty()) {
            // A powered-down managed adapter has no Windows mode list until it is attached.
            if (display.managedVirtual) {
                if (beforeConnection) prepareAndAccept(activity, hostId, hostAddress, selected, display, true, 0, 0, 0, 0);
                else saveAndAccept(activity, hostId, selected, display, true, 0, 0, 0, 0);
            } else {
                com.limelight.utils.Dialog.displayTip(activity, R.string.reminder_screen,
                        R.string.monitor_resolution_title, R.string.monitor_resolution_unavailable, () -> {});
            }
            return;
        }
        final int[] chosen = {modes.indexOf(preferredMode(activity, hostId, modes))};
        String[] labels = new String[modes.size()];
        for (int index = 0; index < modes.size(); index++) labels[index] = modes.get(index).toString();

        int padding = Math.round(18 * activity.getResources().getDisplayMetrics().density);
        ListView modeList = new ListView(activity);
        modeList.setChoiceMode(ListView.CHOICE_MODE_SINGLE);
        modeList.setSelector(android.R.color.transparent);
        modeList.setDivider(new android.graphics.drawable.ColorDrawable(android.graphics.Color.TRANSPARENT));
        modeList.setDividerHeight(Math.max(1, padding / 3));
        modeList.setBackgroundColor(android.graphics.Color.TRANSPARENT);
        modeList.setPadding(0, 0, 0, 0);
        modeList.setClipToPadding(false);
        modeList.setAdapter(new ArrayAdapter<>(activity,
                R.layout.detail_sheet_option, labels));
        modeList.setItemChecked(chosen[0], true);
        modeList.setSelection(chosen[0]);
        modeList.setOnItemClickListener((parent, view, position, id) -> {
            chosen[0] = position;
            modeList.setItemChecked(position, true);
        });
        FluidMotion.installListRowSprings(modeList);

        final int[] scaleSelection = {0};
        HorizontalScrollView scaleChoice = new HorizontalScrollView(activity);
        scaleChoice.setHorizontalScrollBarEnabled(false);
        LinearLayout scaleChips = new LinearLayout(activity);
        scaleChips.setOrientation(LinearLayout.HORIZONTAL);
        scaleChoice.addView(scaleChips);
        configureScaleChips(activity, preferences(activity), hostId, display, scaleChips, scaleSelection);

        TextView scaleLabel = new TextView(activity);
        scaleLabel.setText(R.string.monitor_scale_label);
        scaleLabel.setTextColor(ContextCompat.getColor(activity, R.color.piulink_text_primary));
        scaleLabel.setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 13.5f);
        scaleLabel.setTypeface(android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL));
        scaleLabel.setPadding(0, padding * 2 / 3, 0, padding / 3);
        TextView scaleHint = new TextView(activity);
        scaleHint.setText(R.string.monitor_scale_summary);
        scaleHint.setTextColor(ContextCompat.getColor(activity, R.color.piulink_text_secondary));
        scaleHint.setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 12.5f);
        scaleHint.setPadding(0, padding / 3, 0, 0);
        boolean canScale = !display.scaleOptions.isEmpty();
        scaleLabel.setVisibility(canScale ? View.VISIBLE : View.GONE);
        scaleChoice.setVisibility(canScale ? View.VISIBLE : View.GONE);
        scaleHint.setVisibility(canScale ? View.VISIBLE : View.GONE);

        Button applyButton = stylePrimaryDialogAction(activity,
                beforeConnection ? R.string.monitor_connect : R.string.monitor_apply_reconnect);

        LinearLayout content = new LinearLayout(activity);
        content.setOrientation(LinearLayout.VERTICAL);
        content.setPadding(padding, padding / 3, padding, padding);
        int listHeight = Math.max(Math.round(180 * activity.getResources().getDisplayMetrics().density),
                Math.min(Math.round(360 * activity.getResources().getDisplayMetrics().density),
                        Math.round(activity.getResources().getDisplayMetrics().heightPixels * 0.42f)));
        content.addView(modeList, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, listHeight));
        content.addView(scaleLabel);
        content.addView(scaleChoice, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        content.addView(scaleHint);
        LinearLayout.LayoutParams applyParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        applyParams.topMargin = padding * 3 / 4;
        content.addView(applyButton, applyParams);

        ScrollView scrollContent = new ScrollView(activity);
        scrollContent.setFillViewport(true);
        scrollContent.addView(content, new ScrollView.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));

        AlertDialog dialog = connectionDialog(activity, beforeConnection)
                .setTitle(R.string.stream_super_screen)
                .setView(scrollContent)
                .create();
        applyButton.setOnClickListener(view -> {
            DisplayInventoryClient.Mode mode = modes.get(chosen[0]);
            int scale = selectedScale(display, scaleSelection[0]);
            dialog.dismiss();
            if (beforeConnection) prepareAndAccept(activity, hostId, hostAddress, selected,
                    display, true, mode.width, mode.height, mode.fps, scale);
            else saveAndAccept(activity, hostId, selected, display, true,
                    mode.width, mode.height, mode.fps, scale);
        });
        installTvDialogNavigation(dialog, modeList, chosen[0]);
        dialog.show();
    }
    /** Makes system dialogs predictable and visibly navigable with TV remotes and gamepads. */
    private static void installTvDialogNavigation(AlertDialog dialog, View initialFocus,
                                                  int selectedListRow) {
        final long[] suppressFallbackUntil = {0};
        dialog.setOnKeyListener((ignored, keyCode, event) -> {
            long now = SystemClock.uptimeMillis();
            if ((keyCode == KeyEvent.KEYCODE_DPAD_CENTER || keyCode == KeyEvent.KEYCODE_BACK) &&
                    now < suppressFallbackUntil[0]) {
                return true;
            }
            if (keyCode == KeyEvent.KEYCODE_BUTTON_A) {
                if (event.getAction() == KeyEvent.ACTION_DOWN && event.getRepeatCount() == 0) {
                    View focused = dialog.getCurrentFocus();
                    if (focused instanceof ListView) {
                        ListView list = (ListView) focused;
                        int position = list.getSelectedItemPosition();
                        int childIndex = position - list.getFirstVisiblePosition();
                        View row = childIndex >= 0 && childIndex < list.getChildCount()
                                ? list.getChildAt(childIndex) : null;
                        if (position >= 0) list.performItemClick(row, position,
                                list.getAdapter().getItemId(position));
                    }
                    else if (focused != null) focused.performClick();
                    suppressFallbackUntil[0] = now + 750;
                }
                return true;
            }
            if (keyCode == KeyEvent.KEYCODE_BUTTON_B) {
                if (event.getAction() == KeyEvent.ACTION_DOWN && event.getRepeatCount() == 0) {
                    dialog.cancel();
                    suppressFallbackUntil[0] = now + 750;
                }
                return true;
            }
            return false;
        });
        dialog.setOnShowListener(ignored -> {
            ListView list = dialog.getListView();
            if (list != null) {
                list.setSelector(R.drawable.bg_dialog_choice);
                list.setDrawSelectorOnTop(false);
                if (selectedListRow >= 0) list.setSelection(selectedListRow);
                list.setOnKeyListener((view, keyCode, event) -> {
                    if (event.getAction() == KeyEvent.ACTION_DOWN &&
                            keyCode == KeyEvent.KEYCODE_DPAD_DOWN &&
                            list.getSelectedItemPosition() >= list.getCount() - 1) {
                        Button positive = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
                        return positive != null && positive.requestFocus();
                    }
                    return false;
                });
            }
            int[] buttonIds = {AlertDialog.BUTTON_POSITIVE, AlertDialog.BUTTON_NEGATIVE,
                    AlertDialog.BUTTON_NEUTRAL};
            for (int buttonId : buttonIds) {
                Button button = dialog.getButton(buttonId);
                if (button != null) {
                    button.setFocusable(true);
                    button.setBackgroundResource(R.drawable.bg_dialog_choice);
                }
            }
            View target = initialFocus != null ? initialFocus : list;
            if (target != null) target.post(target::requestFocus);
        });
    }

    private static void showUnavailable(Activity activity, String hostId, String hostAddress,
                                        boolean beforeConnection, Selected selected) {
        ReminderPreferences.retryNotice(activity, R.string.monitor_unavailable, R.string.monitor_select_title,
                activity.getString(R.string.monitor_unavailable), R.string.monitor_refresh,
                () -> chooseRequest(activity, hostId, hostAddress, beforeConnection, selected),
                () -> { if (beforeConnection) cancelReconnect(activity); });
    }

    private static void prepareAndAccept(Activity activity, String hostId, String hostAddress,
                                         Selected selected, DisplayInventoryClient.Display display,
                                         boolean exclusive, int width, int height) {
        prepareAndAccept(activity, hostId, hostAddress, selected, display,
                exclusive, width, height, 0);
    }

    private static void prepareAndAccept(Activity activity, String hostId, String hostAddress,
                                         Selected selected, DisplayInventoryClient.Display display,
                                         boolean exclusive, int width, int height, int fps) {
        prepareAndAccept(activity, hostId, hostAddress, selected, display,
                exclusive, width, height, fps, 0);
    }

    private static void prepareAndAccept(Activity activity, String hostId, String hostAddress,
                                         Selected selected, DisplayInventoryClient.Display display,
                                         boolean exclusive, int width, int height, int fps,
                                         int scalePercent) {
        prepareAndAccept(activity, hostId, hostAddress, selected, display, exclusive, width, height, fps, scalePercent, null, false);
    }

    private static void prepareAndAccept(Activity activity, String hostId, String hostAddress,
                                         Selected selected, DisplayInventoryClient.Display display,
                                         boolean exclusive, int width, int height, int fps,
                                         int scalePercent, String accessPassword, boolean askOwner) {
        String uuid = baseDisplayProfile(hostId);
        final DisplayPreparationState lease;
        GuardedSelection guarded = (GuardedSelection) selected;
        synchronized (MonitorSelection.class) {
            if (!isCurrent(activity, selected)) {
                if (guarded.progress != null && guarded.progress.isActive()) guarded.progress.dismiss();
                guarded.progress = null;
                return;
            }
            lease = preparations.start(activity, hostAddress, uuid);
        }
        final ReminderNotifications.Progress preparing;
        if (guarded.progress != null && guarded.progress.isActive()) {
            preparing = guarded.progress;
            preparing.setMessage(activity.getString(R.string.monitor_preparing));
        } else {
            preparing = ReminderNotifications.connectionProgress(activity, R.string.screen_connecting,
                    activity.getText(R.string.screen_connecting), activity.getText(R.string.monitor_preparing),
                    () -> cancelReconnect(activity));
        }
        guarded.progress = null;
        new Thread(() -> {
            long preparationStarted = android.os.SystemClock.elapsedRealtime();
            Exception failure = null;
            DisplayInventoryClient.Mode startupMode = new DisplayInventoryClient.Mode(width, height, fps);
            try {
                if (!isCurrent(activity, selected)) throw new java.io.IOException("Display request cancelled");
                if (display != null && !display.virtual && !exclusive && desiredGather(activity, hostId, selected) &&
                        !DisplayInventoryClient.fetchCached(activity, uuid, hostAddress).supportsWindowGathering)
                    throw new java.io.IOException("请更新 Host，以使用集中窗口功能。");
                int shownWaitReason = 0;
                String permit = null;
                long permitIssued = 0;
                long busySince = 0;
                for (;;) {
                    if (!isCurrent(activity, selected)) throw new java.io.IOException("Display request cancelled");
                    try {
                        // Resolution and FPS always reach the Android stream. Only a virtual
                        // display accepts a Host-side desktop mode; physical displays keep
                        // their Windows mode even when they are the only active display.
                        if (permit == null) {
                            permit = com.limelight.piulink.access.DeviceAccessFlow.launchPermit(activity, uuid,
                                    hostAddress, accessPassword, askOwner);
                            permitIssued = android.os.SystemClock.elapsedRealtime();
                        }
                        if (guarded.confirmedRunningAppId > 0 && guarded.takeover != null) {
                            int expectedApp = guarded.confirmedRunningAppId;
                            guarded.confirmedRunningAppId = 0;
                            guarded.takeoverOffered = true;
                            endExistingStream(activity, selected, preparing, guarded.takeover.call(), expectedApp);
                        }
                        DisplayInventoryClient.select(activity, uuid, hostAddress,
                                display == null ? null : display.deviceId, exclusive,
                                display != null && exclusive ? width : 0,
                                display != null && exclusive ? height : 0,
                                display != null && !display.virtual && !exclusive &&
                                        desiredGather(activity, hostId, selected), scalePercent, fps, lease.requestId, permit);
                        if (!isCurrent(activity, selected)) {
                            release(activity, lease.hostId, hostAddress, lease.requestId);
                            throw new java.io.IOException("Display request cancelled");
                        }
                        break;
                    } catch (DisplayInventoryClient.StreamActiveException busy) {
                        if (!busy.retrySamePermit) permit = null;
                        if (!busy.recovering && guarded.takeover != null && !guarded.takeoverOffered) {
                            guarded.takeoverOffered = true;
                            com.limelight.nvstream.http.NvHTTP http = guarded.takeover.call();
                            int running = http.getPairedCurrentGame();
                            if (running > 0 && confirmTakeover(activity, selected)) {
                                if (!busy.retrySamePermit || android.os.SystemClock.elapsedRealtime() - permitIssued >= 30_000) {
                                    permit = com.limelight.piulink.access.DeviceAccessFlow.launchPermit(activity, uuid,
                                            hostAddress, accessPassword, askOwner);
                                    permitIssued = android.os.SystemClock.elapsedRealtime();
                                }
                                endExistingStream(activity, selected, preparing, http, running);
                                busySince = 0;
                                continue;
                            }
                        }
                        int reason = busy.recovering ? R.string.screen_wait_restore : R.string.screen_wait_active;
                        if (reason != shownWaitReason) {
                            shownWaitReason = reason;
                            activity.runOnUiThread(() -> {
                                if (isCurrent(activity, selected))
                                    preparing.setMessage(activity.getString(reason));
                            });
                        }
                        long now = android.os.SystemClock.elapsedRealtime();
                        if (busySince == 0) busySince = now;
                        long waiting = now - busySince;
                        if (waiting >= 20_000) throw busy;
                        Thread.sleep(busy.recovering && waiting < 1_200 ? 150 : 500);
                    }
                }
                if (display != null && display.managedVirtual && exclusive && width == 0)
                    startupMode = DisplayInventoryClient.preparedManagedMode(activity, uuid, hostAddress, display.deviceId);
                LimeLog.info("PiuLink display prepared in " +
                        (android.os.SystemClock.elapsedRealtime() - preparationStarted) + " ms");
            } catch (Exception exception) {
                if (!(exception instanceof DisplayInventoryClient.StreamActiveException))
                    DisplayInventoryClient.invalidate(hostAddress);
                failure = exception;
            }
            Exception result = failure;
            DisplayInventoryClient.Mode preparedMode = startupMode;
            activity.runOnUiThread(() -> {
                preparing.dismiss();
                synchronized (MonitorSelection.class) {
                    if (!preparations.handOff(activity, lease)) return;
                }
                if (activity.isFinishing() || activity.isDestroyed() || !isCurrent(activity, selected) || result != null)
                    release(activity, lease.hostId, hostAddress, lease.requestId);
                if (activity.isFinishing() || activity.isDestroyed() || !isCurrent(activity, selected)) return;
                if (result == null) {
                    ((GuardedSelection) selected).preparedId = lease.requestId;
                    saveAndAccept(activity, hostId, selected, display, exclusive,
                            preparedMode.width, preparedMode.height, preparedMode.fps, scalePercent);
                } else if (result instanceof com.limelight.piulink.access.DeviceAccessFlow.AuthRequired) {
                    String status = ((com.limelight.piulink.access.DeviceAccessFlow.AuthRequired) result).status;
                    int prompt = com.limelight.piulink.access.DeviceAccessFlow.passwordPrompt(status);
                    if (prompt != 0) {
                        promptConnectionPassword(activity, prompt,
                                password -> prepareAndAccept(activity, hostId, hostAddress, selected, display,
                                        exclusive, width, height, fps, scalePercent, password, false),
                                () -> prepareAndAccept(activity, hostId, hostAddress, selected, display,
                                        exclusive, width, height, fps, scalePercent, null, true));
                    } else {
                        int message;
                        switch (status) {
                            case "RateLimited": message = R.string.device_access_rate_limited; break;
                            case "Declined": message = R.string.device_owner_declined; break;
                            case "RouteDisabled": message = R.string.invite_public_entry_closed; break;
                            case "InviteRequired": message = R.string.device_access_invite_first; break;
                            default: message = R.string.device_access_unavailable;
                        }
                        new TouchDialog(activity).setMessage(message).setPositiveButton(android.R.string.ok, null).show();
                    }
                } else {
                    LimeLog.warning("Unable to prepare display: " + result.getMessage());
                    ReminderPreferences.retryNotice(activity, R.string.monitor_prepare_failed_title,
                            R.string.monitor_prepare_failed_title, preparationError(activity, result),
                            result instanceof DisplayInventoryClient.StreamActiveException ?
                                    R.string.screen_retry_connection : R.string.monitor_refresh, () -> {
                                DisplayInventoryClient.invalidate(hostAddress);
                                if (result instanceof DisplayInventoryClient.StreamActiveException) {
                                    prepareAndAccept(activity, hostId, hostAddress, selected, display, exclusive,
                                            width, height, fps, scalePercent);
                                } else {
                                    chooseRequest(activity, hostId, hostAddress, true, selected);
                                }
                            }, () -> cancelReconnect(activity));
                }
            });
        }, "PiuLink display preparation").start();
    }

    private static boolean confirmTakeover(Activity activity, Selected selected) throws Exception {
        java.util.concurrent.CompletableFuture<Boolean> choice = new java.util.concurrent.CompletableFuture<>();
        activity.runOnUiThread(() -> {
            if (!isCurrent(activity, selected) || activity.isFinishing() || activity.isDestroyed()) {
                choice.completeExceptionally(new java.util.concurrent.CancellationException());
                return;
            }
            Runnable cancel = () -> {
                cancelReconnect(activity);
                choice.completeExceptionally(new java.util.concurrent.CancellationException());
            };
            new TouchDialog(activity).setTitle(R.string.stream_takeover_title)
                    .setMessage(R.string.stream_takeover_message)
                    .setPositiveButton(R.string.stream_takeover_end, (dialog, button) -> choice.complete(true))
                    .setNeutralButton(R.string.stream_takeover_wait, (dialog, button) -> choice.complete(false))
                    .setNegativeButton(android.R.string.cancel, (dialog, button) -> cancel.run())
                    .setOnCancelListener(dialog -> cancel.run()).show();
        });
        while (isCurrent(activity, selected) && !activity.isFinishing() && !activity.isDestroyed()) {
            try { return choice.get(250, java.util.concurrent.TimeUnit.MILLISECONDS); }
            catch (java.util.concurrent.TimeoutException waiting) { }
        }
        throw new java.util.concurrent.CancellationException();
    }

    private static void endExistingStream(Activity activity, Selected selected, ReminderNotifications.Progress progress,
                                          com.limelight.nvstream.http.NvHTTP http, int expectedApp) throws Exception {
        if (!isCurrent(activity, selected)) throw new java.util.concurrent.CancellationException();
        int current = http.getPairedCurrentGame();
        if (current == 0) return;
        if (current != expectedApp) throw new java.io.IOException(activity.getString(R.string.stream_running_app_changed));
        activity.runOnUiThread(() -> progress.setMessage(activity.getText(R.string.stream_takeover_stopping)));
        if (!isCurrent(activity, selected)) throw new java.util.concurrent.CancellationException();
        long started = android.os.SystemClock.elapsedRealtime();
        if (!http.quitApp(true)) throw new java.io.IOException(activity.getString(R.string.stream_takeover_failed));
        LimeLog.info("PiuLink previous stream ended in " + (android.os.SystemClock.elapsedRealtime() - started) + " ms");
        activity.runOnUiThread(() -> progress.setMessage(activity.getText(R.string.monitor_preparing)));
    }

    static AlertDialog promptConnectionPassword(Activity activity, int prompt,
                                                 java.util.function.Consumer<String> submit, Runnable askOwner) {
        android.widget.EditText input = new android.widget.EditText(activity);
        input.setSingleLine();
        input.setInputType(android.text.InputType.TYPE_CLASS_TEXT | android.text.InputType.TYPE_TEXT_VARIATION_PASSWORD);
        input.setFilters(new android.text.InputFilter[] { new android.text.InputFilter.LengthFilter(128) });
        input.setSaveEnabled(false);
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.O) {
            input.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        }
        input.setHint(R.string.device_access_password);
        if (prompt == R.string.device_access_password_wrong) input.setError(activity.getText(prompt));
        android.app.AlertDialog.Builder dialog = new TouchDialog(activity).setTitle(R.string.device_access_password).setView(input);
        if (prompt == R.string.device_approval_timeout || prompt == R.string.device_approval_no_reply) {
            dialog.setMessage(prompt);
        }
        return dialog.setNeutralButton(R.string.device_request_owner, (d, which) -> askOwner.run())
                .setNegativeButton(android.R.string.cancel, (d, which) -> cancelReconnect(activity))
                .setPositiveButton(android.R.string.ok, (d, which) -> {
                    String password = input.getText().toString();
                    input.setText("");
                    if (!password.isEmpty()) submit.accept(password);
                }).show();
    }

    private static String format(Activity activity, DisplayInventoryClient.Display display) {
        if (display.isSuperScreenTarget()) return formatMerge(activity, display);
        String kind = activity.getString(display.virtual ? R.string.monitor_virtual : R.string.monitor_physical);
        String badges = display.primary
                ? kind + " · " + activity.getString(R.string.monitor_primary)
                : kind;
        if (display.selected) badges += " · " + activity.getString(R.string.monitor_current);
        if (display.width > 0 && display.height > 0) {
            return activity.getString(R.string.monitor_named_with_resolution,
                    display.name, display.width, display.height, badges);
        }
        return activity.getString(R.string.monitor_named, display.name, badges);
    }
    private static String preparationError(Activity activity, Exception error) {
        if (error instanceof DisplayInventoryClient.StreamActiveException)
            return activity.getString(((DisplayInventoryClient.StreamActiveException) error).recovering ?
                    R.string.screen_restore_timeout : R.string.screen_active_timeout);
        if (error instanceof java.net.SocketTimeoutException)
            return "准备屏幕超时。请确认电脑在线、网络可达，然后重试。未开始串流的屏幕改动会由 Host 恢复。";
        if (error instanceof java.net.ConnectException || error instanceof java.net.UnknownHostException)
            return "无法连接电脑的屏幕服务。请打开 PiuLink Host，并检查网络或 Tailscale 连接。";
        if (error.getMessage() != null && error.getMessage().contains("请更新 Host")) return error.getMessage();
        return activity.getString(R.string.monitor_prepare_failed) + "\n\n" +
                (error.getMessage() == null ? "电脑未确认屏幕就绪，请检查 Host 的显示器状态。" : error.getMessage());
    }

    private static String formatMerge(Activity activity, DisplayInventoryClient.Display display) {
        String current = display.selected
                ? " · " + activity.getString(R.string.monitor_current)
                : "";
        return activity.getString(R.string.stream_super_screen) + current;
    }

    private static void saveAndAccept(Activity activity, String host, Selected selected,
                                      DisplayInventoryClient.Display display) {
        saveAndAccept(activity, host, selected, display, false, 0, 0, 0);
    }

    private static void saveAndAccept(Activity activity, String host, Selected selected,
                                      DisplayInventoryClient.Display display,
                                      boolean exclusive, int width, int height, int fps) {
        saveAndAccept(activity, host, selected, display, exclusive, width, height, fps, 0);
    }

    private static void saveAndAccept(Activity activity, String host, Selected selected,
                                      DisplayInventoryClient.Display display,
                                      boolean exclusive, int width, int height, int fps,
                                      int scalePercent) {
        if (activity.isFinishing() || activity.isDestroyed() || !isCurrent(activity, selected)) return;
        GuardedSelection guarded = (GuardedSelection) selected;
        if (guarded.streamSwitch != null && display != null) {
            boolean routeChanged = !matchesSavedRoute(activity, host, display.deviceId, exclusive);
            boolean sameMode = !display.virtual ||
                    ((width + "x" + height).equals(preferences(activity).getString(key(host) + RESOLUTION_SUFFIX, "")) &&
                     fps == preferences(activity).getInt(key(host) + REFRESH_RATE_SUFFIX, 60));
            boolean sameGather = display.virtual || exclusive || desiredGather(activity, host, selected) == gathersWindows(activity, host);
            boolean wasExclusive = preferences(activity).getBoolean(key(host) + EXCLUSIVE_SUFFIX, false);
            if (routeChanged && !wasExclusive && display.isActive() && !display.isSuperScreenTarget() && !exclusive &&
                    !desiredGather(activity, host, selected) && (scalePercent == 0 || scalePercent == display.scalePercent)) {
                switchTo(activity, host, guarded, display, null);
                return;
            }
            if (!routeChanged && sameMode && sameGather && scalePercent == preferredScale(activity, host, display) &&
                    (scalePercent == 0 || scalePercent == display.scalePercent)) {
                android.widget.Toast.makeText(activity, R.string.screen_unchanged, android.widget.Toast.LENGTH_SHORT).show();
                return;
            }
            Runnable change = () -> {
                if (!isCurrent(activity, selected)) return;
                StreamSwitch switcher = guarded.streamSwitch;
                guarded.streamSwitch = null;
                switcher.apply(routeChanged, () -> {
                    if (isCurrent(activity, selected) && !activity.isFinishing() && !activity.isDestroyed())
                        prepareAndAccept(activity, host, guarded.address, selected, display, exclusive, width, height, fps, scalePercent);
                });
            };
            if (routeChanged) {
                ReminderPreferences.confirm(activity, R.string.monitor_end_and_switch, null,
                        activity.getText(R.string.monitor_confirm_end_application), R.string.monitor_end_and_switch,
                        android.R.string.cancel, change, null);
            } else change.run();
            return;
        }
        String preparedId = guarded.preparedId;
        if (guarded.preserveSavedDisplay) {
            selected.accept(-1, 0, 0, 0, preparedId);
            return;
        }
        SharedPreferences.Editor editor = preferences(activity).edit();
        editor.putBoolean(key(host) + ":gather_windows", desiredGather(activity, host, selected));
        if (display != null && display.isSuperScreenTarget() && width > 0 && height > 0 && fps > 0) {
            String superProfile = displayProfile(baseDisplayProfile(host), true);
            editor.putString(key(host) + RESOLUTION_SUFFIX, width + "x" + height)
                    .putInt(key(host) + REFRESH_RATE_SUFFIX, fps)
                    .putString(key(superProfile) + RESOLUTION_SUFFIX, width + "x" + height)
                    .putInt(key(superProfile) + REFRESH_RATE_SUFFIX, fps);
        }
        if (display == null) {
            editor.remove(key(host)).remove(key(host) + DEVICE_SUFFIX).remove(key(host) + ":virtual")
                    .remove(key(host) + ":label").remove(key(host) + ":exclusive")
                    .remove(key(baseDisplayProfile(host)) + PREFER_SUPER_SCREEN_SUFFIX);
            editor.apply();
            selected.accept(-1, 0, 0, 0, preparedId);
        } else {
            if (scalePercent > 0) {
                editor.putInt(scaleKey(host, display.deviceId), scalePercent);
            } else {
                editor.remove(scaleKey(host, display.deviceId));
            }
            editor.remove(key(host)).remove(key(host) + ":label")
                    .putString(key(host) + DEVICE_SUFFIX, display.deviceId)
                    .putBoolean(key(host) + ":virtual", display.virtual)
                    .putBoolean(key(host) + EXCLUSIVE_SUFFIX, exclusive)
                    .putBoolean(key(baseDisplayProfile(host)) + PREFER_SUPER_SCREEN_SUFFIX,
                            display.virtual && exclusive)
                    .apply();
            selected.accept(display.captureIndex, width, height, fps, preparedId);
        }
    }

    private static SharedPreferences preferences(Activity activity) {
        return activity.getSharedPreferences(PREFERENCES, 0);
    }

    public static String displayProfile(String host, boolean superScreen) {
        return superScreen ? host + SUPER_SCREEN_SUFFIX : host;
    }

    private static boolean isSuperScreenProfile(String profile) {
        return profile != null && profile.endsWith(SUPER_SCREEN_SUFFIX);
    }

    static String baseDisplayProfile(String profile) {
        return isSuperScreenProfile(profile)
                ? profile.substring(0, profile.length() - SUPER_SCREEN_SUFFIX.length()) : profile;
    }

    private static String key(String host) { return host == null ? "" : host; }
    private static String scaleKey(String host, String deviceId) {
        return key(host) + SCALE_SUFFIX + deviceId;
    }

    private static int preferredScale(Activity activity, String host,
                                      DisplayInventoryClient.Display display) {
        int saved = preferences(activity).getInt(scaleKey(host, display.deviceId), 0);
        return display.scaleOptions.contains(saved) ? saved : 0;
    }

    private static void configureScaleChips(Activity activity, SharedPreferences preferences,
                                            String host, DisplayInventoryClient.Display display,
                                            LinearLayout chipRow, int[] selectedOut) {
        chipRow.removeAllViews();
        List<String> rows = new ArrayList<>();
        rows.add(display.scalePercent > 0
                ? activity.getString(R.string.monitor_scale_keep_current_value, display.scalePercent)
                : activity.getString(R.string.monitor_scale_keep_current));
        for (int option : display.scaleOptions) {
            rows.add(activity.getString(R.string.monitor_scale_value, option));
        }
        int saved = preferences.getInt(scaleKey(host, display.deviceId), 0);
        int found = display.scaleOptions.indexOf(saved);
        selectedOut[0] = found < 0 ? 0 : found + 1;

        float density = activity.getResources().getDisplayMetrics().density;
        int hPad = Math.round(14 * density);
        int gap = Math.round(7 * density);
        final Button[] chips = new Button[rows.size()];
        Runnable refreshSelection = () -> {
            for (int i = 0; i < chips.length; i++) {
                boolean active = i == selectedOut[0];
                Button chip = chips[i];
                chip.setSelected(active);
                android.graphics.drawable.GradientDrawable bg = new android.graphics.drawable.GradientDrawable();
                bg.setCornerRadius(999 * density);
                if (active) {
                    bg.setColor(ContextCompat.getColor(activity, R.color.piulink_blue));
                } else {
                    bg.setColor(ContextCompat.getColor(activity, R.color.piulink_surface_secondary));
                    bg.setStroke(Math.max(1, Math.round(density)), ContextCompat.getColor(activity, R.color.airbuddy_input_rim));
                }
                chip.setBackground(bg);
                chip.setTextColor(ContextCompat.getColor(activity, active ? R.color.piulink_on_accent : R.color.piulink_text_primary));
            }
        };
        for (int i = 0; i < rows.size(); i++) {
            final int index = i;
            Button chip = new Button(activity);
            chip.setText(rows.get(i));
            chip.setAllCaps(false);
            chip.setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 13f);
            chip.setTypeface(android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL));
            chip.setMinWidth(0);
            chip.setMinimumWidth(0);
            chip.setMinHeight(Math.round(38 * density));
            chip.setMinimumHeight(Math.round(38 * density));
            chip.setPadding(hPad, 0, hPad, 0);
            chip.setStateListAnimator(null);
            FluidMotion.installPressSpring(chip);
            chip.setOnClickListener(v -> {
                selectedOut[0] = index;
                refreshSelection.run();
            });
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            if (i > 0) lp.setMarginStart(gap);
            chipRow.addView(chip, lp);
            chips[i] = chip;
        }
        refreshSelection.run();
    }

    private static int selectedScale(DisplayInventoryClient.Display display, int position) {
        return position <= 0 || position > display.scaleOptions.size()
                ? 0 : display.scaleOptions.get(position - 1);
    }
}
