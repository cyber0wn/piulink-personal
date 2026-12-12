package com.limelight.piulink;

import androidx.core.content.ContextCompat;

import com.limelight.utils.TouchDialog;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.res.ColorStateList;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.Switch;
import android.widget.TextView;

import com.limelight.R;
import com.limelight.nvstream.jni.AndroidSessionDisplayPolicy;
import com.limelight.nvstream.jni.MoonBridge;
import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.List;
import java.util.function.IntConsumer;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** Owns one stream's display panel. Commands update the UI only after Windows acknowledges them. */
public final class SessionDisplayControls {
    private static final long REFRESH_INTERVAL_MS = 5000;
    private final Activity activity;
    private final String host, session;
    private final LinearLayout panel, content;
    private final TextView status;
    private final LinearLayout targets, displayPage;
    private final CaptureOptions captureOptions;
    private final MonitorSelection.StreamMode streamMode;
    private final Button refreshButton;
    private AlertDialog picker;
    private boolean closed;
    private final ExecutorService requests = Executors.newSingleThreadExecutor(r ->
            new Thread(r, "PiuLink session displays"));
    private final Runnable poll = this::pollWhileVisible;
    private final Runnable resume = this::resumePolling;
    private boolean requesting;
    private int requestNumber;
    private String renderedState;
    private int inventoryGeneration;
    private DisplayInventoryClient.Inventory inventory;
    private JSONArray liveOutputs;
    private JSONObject virtualExtension;
    private final java.util.Set<String> shownKeys = new java.util.HashSet<>();

    interface CaptureOptions {
        void render(SessionDisplayControls panel, DisplayInventoryClient.Inventory inventory);
    }

    static SessionDisplayControls open(Activity activity, String host, String session,
            MonitorSelection.StreamMode streamMode, CaptureOptions captureOptions, LinearLayout parent) {
        SessionDisplayControls controls = new SessionDisplayControls(activity, host, session, streamMode, captureOptions, parent);
        controls.refresh();
        return controls;
    }

    private SessionDisplayControls(Activity activity, String host, String session,
            MonitorSelection.StreamMode streamMode, CaptureOptions captureOptions, LinearLayout parent) {
        this.activity = activity;
        this.host = host;
        this.session = session;
        this.captureOptions = captureOptions;
        this.streamMode = streamMode;
        panel = new LinearLayout(activity) {
            @Override protected void onVisibilityChanged(View changedView, int visibility) {
                super.onVisibilityChanged(changedView, visibility);
                updateInlineVisibility(visibility == View.VISIBLE);
            }

            @Override protected void onAttachedToWindow() {
                super.onAttachedToWindow();
                updateInlineVisibility(true);
            }

            @Override protected void onDetachedFromWindow() {
                super.onDetachedFromWindow();
                dispose();
            }
        };
        panel.setOrientation(LinearLayout.VERTICAL);
        status = new TextView(activity);
        status.setTextColor(ContextCompat.getColor(activity, R.color.home_muted));
        status.setTextSize(14);
        status.setPadding(0, dp(6), 0, dp(8));
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        status.setVisibility(View.GONE);
        panel.addView(status);
        displayPage = new LinearLayout(activity);
        displayPage.setOrientation(LinearLayout.VERTICAL);
        targets = new LinearLayout(activity);
        targets.setOrientation(LinearLayout.VERTICAL);
        content = new LinearLayout(activity);
        content.setOrientation(LinearLayout.VERTICAL);
        panel.addView(content);
        panel.addView(displayPage);

        LinearLayout headerRow = new LinearLayout(activity);
        headerRow.setOrientation(LinearLayout.HORIZONTAL);
        headerRow.setGravity(Gravity.CENTER_VERTICAL);
        headerRow.setPaddingRelative(dp(4), dp(8), dp(2), dp(6));
        TextView sectionLabel = new TextView(activity);
        sectionLabel.setText(activity.getString(R.string.session_displays));
        sectionLabel.setTextColor(ContextCompat.getColor(activity, R.color.home_muted));
        sectionLabel.setTextSize(12.5f);
        sectionLabel.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        headerRow.addView(sectionLabel, new LinearLayout.LayoutParams(0, -2, 1f));

        refreshButton = new Button(activity);
        refreshButton.setText(activity.getString(R.string.monitor_refresh));
        refreshButton.setAllCaps(false);
        refreshButton.setTextSize(12f);
        refreshButton.setTextColor(ContextCompat.getColor(activity, R.color.home_ink));
        refreshButton.setMinHeight(dp(28));
        refreshButton.setMinimumHeight(dp(28));
        refreshButton.setMinWidth(0);
        refreshButton.setMinimumWidth(0);
        refreshButton.setPaddingRelative(dp(11), dp(2), dp(11), dp(2));
        refreshButton.setStateListAnimator(null);
        android.graphics.drawable.GradientDrawable refreshBg = new android.graphics.drawable.GradientDrawable();
        refreshBg.setColor(0xFF1E2026);
        refreshBg.setCornerRadius(dp(999));
        refreshBg.setStroke(Math.max(1, dp(1)), 0xFF31343E);
        refreshButton.setBackground(refreshBg);
        com.limelight.utils.FluidMotion.installPressSpring(refreshButton);
        refreshButton.setOnClickListener(v -> refresh());
        headerRow.addView(refreshButton, new LinearLayout.LayoutParams(-2, -2));

        displayPage.addView(headerRow, new LinearLayout.LayoutParams(-1, -2));
        displayPage.addView(targets);
        parent.addView(panel, new LinearLayout.LayoutParams(-1, -2));
    }

    void close() {
        dispose();
        if (panel.getParent() instanceof ViewGroup) ((ViewGroup) panel.getParent()).removeView(panel);
    }

    private void dispose() {
        if (closed) return;
        closed = true;
        panel.removeCallbacks(poll);
        panel.removeCallbacks(resume);
        if (picker != null) picker.dismiss();
        requests.shutdown();
    }

    private void updateInlineVisibility(boolean shown) {
        // An ancestor tab can change visibility without detaching this panel.
        if (panel == null || closed) return;
        panel.removeCallbacks(poll);
        panel.removeCallbacks(resume);
        if (shown) {
            panel.post(resume);
        } else if (picker != null) {
            picker.dismiss();
        }
    }

    private void resumePolling() {
        if (!visible() || requesting) return;
        if (renderedState == null) refresh();
        else request("list", null, -1, null);
    }

    private void runTarget(Runnable select) {
        if (!visible() || requesting || (picker != null && picker.isShowing())) return;
        select.run();
    }

    void trackConfirmation(AlertDialog confirmation) {
        picker = confirmation;
    }

    void revealMonitors() {
        if (displayPage.isLaidOut() && !displayPage.isLayoutRequested()) {
            scrollToMonitors();
        } else {
            displayPage.addOnLayoutChangeListener(new View.OnLayoutChangeListener() {
                @Override public void onLayoutChange(View view, int left, int top, int right, int bottom,
                        int oldLeft, int oldTop, int oldRight, int oldBottom) {
                    view.removeOnLayoutChangeListener(this);
                    view.post(SessionDisplayControls.this::scrollToMonitors);
                }
            });
        }
    }

    private void scrollToMonitors() {
        if (!visible()) return;
        if (!displayPage.isInTouchMode()) {
            java.util.ArrayList<View> actions = targets.getFocusables(View.FOCUS_FORWARD);
            if (!actions.isEmpty()) actions.get(0).requestFocus();
            else if (refreshButton.isEnabled()) refreshButton.requestFocus();
        }
        // Include the heading and first available row in the parent sidebar's scroll target.
        View heading = displayPage.getChildAt(0);
        displayPage.requestRectangleOnScreen(new android.graphics.Rect(0, 0, displayPage.getWidth(),
                Math.min(displayPage.getHeight(), heading.getHeight() + dp(64))), false);
    }

    private int dp(int value) { return Math.round(value * activity.getResources().getDisplayMetrics().density); }

    void styleAction(Button button, int icon) {
        int ink = ContextCompat.getColor(activity, R.color.home_ink);
        int muted = ContextCompat.getColor(activity, R.color.home_muted);
        ColorStateList colors = new ColorStateList(new int[][] {{-android.R.attr.state_enabled}, {}}, new int[] {muted, ink});
        button.setAllCaps(false);
        button.setStateListAnimator(null);
        button.setMinHeight(dp(48));
        button.setTextSize(15);
        button.setTextColor(colors);
        button.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        button.setGravity(Gravity.START | Gravity.CENTER_VERTICAL);
        button.setPaddingRelative(dp(14), dp(6), dp(14), dp(6));
        button.setBackgroundResource(R.drawable.bg_home_add);
        Drawable glyph = activity.getDrawable(icon).mutate();
        glyph.setTintList(colors);
        button.setCompoundDrawablesRelativeWithIntrinsicBounds(glyph, null, null, null);
        button.setCompoundDrawablePadding(dp(10));
    }

    void refresh() {
        if (!visible() || requesting) return;
        request("list", null, -1, activity.getString(R.string.monitor_loading));
        loadTargets();
    }

    private void loadTargets() {
        if (host == null || !visible()) return;
        int generation = ++inventoryGeneration;
        requests.execute(() -> {
            DisplayInventoryClient.Inventory inventory = null;
            try { inventory = DisplayInventoryClient.fetch(activity, host); }
            catch (Exception ignored) { }
            final DisplayInventoryClient.Inventory result = inventory;
            activity.runOnUiThread(() -> {
                if (isOpen() && generation == inventoryGeneration) renderTargets(result);
            });
        });
    }

    private void renderTargets(DisplayInventoryClient.Inventory inventory) {
        this.inventory = inventory;
        shownKeys.clear();
        targets.removeAllViews();
        if (inventory != null && !inventory.displays.isEmpty()) {
            captureOptions.render(this, inventory);
            if (liveOutputs != null) {
                for (int i = 0; i < liveOutputs.length(); i++) {
                    JSONObject output = liveOutputs.optJSONObject(i);
                    if (output != null && !output.optBoolean("virtual") && !shownKeys.contains(output.optString("key")))
                        addScreenRow(output.optString("name"), activity.getString(R.string.monitor_physical),
                                output, output.optBoolean("capture"), R.string.screen_switch, null, !inventory.exclusive);
                }
            }
        } else {
            TextView failure = new TextView(activity);
            failure.setText(R.string.screen_targets_retry);
            targets.addView(failure);
        }
    }

    void addSuperScreen(boolean active, boolean available, Runnable select) {
        String title = activity.getString(R.string.stream_super_screen);
        String detail = activity.getString(available ? R.string.stream_super_screen_explained : R.string.super_screen_missing);
        addScreenRow(title, detail, null, active,
                active ? R.string.stream_disable_super_screen : R.string.stream_enable_super_screen, select, false);
    }

    void addVirtualExtension(DisplayInventoryClient.Inventory inventory,
            java.util.function.Consumer<DisplayInventoryClient.Display> onCapture) {
        if (virtualExtension == null) return;
        boolean active = virtualExtension.optBoolean("active");
        if (!active && !virtualExtension.optBoolean("available")) return;

        boolean capture = virtualExtension.optBoolean("capture");
        String title = activity.getString(R.string.stream_virtual_extension);
        String detail = activity.getString(capture ? R.string.stream_virtual_extension_move_to_physical
                : R.string.stream_virtual_extension_explained);
        Runnable toggle = capture ? null : () -> request(active ? "close-virtual-extension" : "extend-virtual", null, -1,
                activity.getString(active ? R.string.stream_virtual_extension_closing
                        : R.string.stream_virtual_extension_opening));
        addScreenRow(title, detail, null, capture, active ? R.string.stream_virtual_extension_close
                : R.string.stream_virtual_extension_open, toggle, false);

        if (!active || capture) return;
        String deviceId = virtualExtension.optString("deviceId");
        if (deviceId.isEmpty()) return;
        for (DisplayInventoryClient.Display display : inventory.displays) {
            if (!display.virtual || !display.isActive() || !display.deviceId.equalsIgnoreCase(deviceId)) continue;
            if (!canCapture(inventory, display, DisplayInventoryClient.findSessionOutput(inventory, display, liveOutputs), liveOutputs)) break;
            Button captureButton = new Button(activity);
            styleAction(captureButton, R.drawable.ic_computer);
            captureButton.setText(R.string.stream_virtual_extension_switch);
            captureButton.setOnClickListener(v -> runTarget(() -> onCapture.accept(display)));
            targets.addView(captureButton, new LinearLayout.LayoutParams(-1, -2));
            break;
        }
    }

    void addSingleDisplayOption(boolean checked, Runnable select) {
        CheckBox only = new CheckBox(activity);
        only.setText(R.string.stream_only_display);
        only.setChecked(checked);
        only.setButtonDrawable(null);
        only.setCompoundDrawablesRelativeWithIntrinsicBounds(0, 0, R.drawable.bg_ios_capsule_switch, 0);
        only.setCompoundDrawablePadding(dp(12));
        only.setBackgroundResource(R.drawable.bg_stream_action);
        only.setTextColor(ContextCompat.getColor(activity, R.color.home_ink));
        only.setTextSize(14f);
        only.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        only.setGravity(Gravity.START | Gravity.CENTER_VERTICAL);
        only.setMinHeight(dp(46));
        only.setPaddingRelative(dp(14), dp(8), dp(14), dp(8));
        com.limelight.utils.FluidMotion.installPressSpring(only, 0.985f);
        only.setOnClickListener(v -> {
            only.setChecked(checked);
            runTarget(select);
        });
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-1, -2);
        lp.bottomMargin = dp(6);
        targets.addView(only, lp);
    }

    void addTarget(DisplayInventoryClient.Display display, boolean current, Runnable select, boolean manageOutputs) {
        JSONObject match = DisplayInventoryClient.findSessionOutput(inventory, display, liveOutputs);
        if (match != null) shownKeys.add(match.optString("key"));
        boolean captured = match != null ? match.optBoolean("capture") : current;
        String detail = activity.getString(display.virtual ? R.string.monitor_virtual : R.string.monitor_physical);
        if (display.isActive()) detail += "  ·  " + display.width + " × " + display.height;
        addScreenRow(display.name, detail, match, captured, R.string.screen_switch,
                captured || !canCapture(inventory, display, match, liveOutputs) ? null : select, manageOutputs);
    }

    static boolean canCapture(DisplayInventoryClient.Inventory inventory, DisplayInventoryClient.Display display, JSONObject output, JSONArray outputs) {
        if (output != null) return output.optBoolean("captureAllowed", true);
        if (inventory.supportsSessionOutputKeys || !display.sessionOutputKey.isEmpty()) return false;
        // Some older hosts have no stable session key. An ambiguous name cannot grant a denied action.
        if (outputs != null) for (int i = 0; i < outputs.length(); i++) {
            JSONObject candidate = outputs.optJSONObject(i);
            if (candidate != null && display.name.equals(candidate.optString("name"))
                    && display.virtual == candidate.optBoolean("virtual") && !candidate.optBoolean("captureAllowed", true)) return false;
        }
        return true;
    }

    static boolean canToggleOutput(JSONObject output) {
        if (output == null || output.optBoolean("capture")) return false;
        if (!output.has("removeAllowed")) return true;
        return output.optBoolean("active") && output.optBoolean("removeAllowed");
    }

    private void addScreenRow(String name, String detail, JSONObject output, boolean current,
            int actionLabel, Runnable select, boolean manageOutputs) {
        LinearLayout row = new LinearLayout(activity);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.setPaddingRelative(dp(14), dp(10), dp(12), dp(10));
        android.graphics.drawable.GradientDrawable card = new android.graphics.drawable.GradientDrawable();
        card.setCornerRadius(dp(16));
        card.setColor(current ? 0xFF22252E : 0xFF17191E);
        card.setStroke(Math.max(1, dp(1)), current ? 0xFF454A58 : 0xFF282B33);
        row.setBackground(card);
        LinearLayout.LayoutParams space = new LinearLayout.LayoutParams(-1, -2);
        space.bottomMargin = dp(7);
        targets.addView(row, space);
        LinearLayout text = new LinearLayout(activity);
        text.setOrientation(LinearLayout.VERTICAL);
        text.setGravity(Gravity.CENTER_VERTICAL);
        TextView nameView = new TextView(activity);
        nameView.setText(name);
        nameView.setTextSize(15.5f);
        nameView.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        nameView.setTextColor(ContextCompat.getColor(activity, R.color.home_ink));
        TextView caption = new TextView(activity);
        caption.setText(current ? activity.getString(R.string.screen_current_caption, detail) : detail);
        caption.setTextSize(12.5f);
        caption.setPadding(0, dp(2), 0, 0);
        caption.setTextColor(current ? 0xFFD4D8E4 : ContextCompat.getColor(activity, R.color.home_muted));
        text.addView(nameView);
        text.addView(caption);
        LinearLayout.LayoutParams textLp = new LinearLayout.LayoutParams(0, -2, 1);
        textLp.setMarginEnd(dp(10));
        row.addView(text, textLp);
        if (select != null) {
            boolean primaryAction = actionLabel == R.string.stream_enable_super_screen;
            Button choose = new Button(activity);
            choose.setText(actionLabel);
            choose.setAllCaps(false);
            choose.setTextSize(13f);
            choose.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
            choose.setContentDescription(actionLabel == R.string.screen_switch ?
                    activity.getString(R.string.screen_switch_to, name) : activity.getString(actionLabel));
            choose.setTextColor(primaryAction ? 0xFF121316 : 0xFFF2F3F7);
            android.graphics.drawable.GradientDrawable pill = new android.graphics.drawable.GradientDrawable();
            pill.setCornerRadius(dp(999));
            pill.setColor(primaryAction ? 0xFFF2F3F7 : 0xFF262932);
            if (!primaryAction) pill.setStroke(Math.max(1, dp(1)), 0xFF393D49);
            choose.setBackground(pill);
            choose.setStateListAnimator(null);
            choose.setGravity(Gravity.CENTER);
            choose.setMinHeight(dp(34));
            choose.setMinimumHeight(dp(34));
            choose.setMinWidth(dp(64));
            choose.setMinimumWidth(dp(64));
            choose.setPaddingRelative(dp(14), dp(2), dp(14), dp(2));
            com.limelight.utils.FluidMotion.installPressSpring(choose, 0.96f);
            View.OnClickListener switchHere = v -> runTarget(select);
            text.setOnClickListener(switchHere);
            choose.setOnClickListener(switchHere);
            row.addView(choose, new LinearLayout.LayoutParams(-2, -2));
        }
        if (!manageOutputs || !canToggleOutput(output)) return;
        String key = output.optString("key");
        boolean active = output.optBoolean("active");
        Switch toggle = new Switch(activity);
        toggle.setContentDescription(activity.getString(R.string.screen_output_name, name,
                activity.getString(active ? R.string.screen_on : R.string.screen_off)));
        toggle.setShowText(false);
        toggle.setThumbDrawable(new android.graphics.drawable.ColorDrawable(android.graphics.Color.TRANSPARENT));
        toggle.setTrackDrawable(new android.graphics.drawable.ColorDrawable(android.graphics.Color.TRANSPARENT));
        toggle.setCompoundDrawablesRelativeWithIntrinsicBounds(0, 0, R.drawable.bg_ios_capsule_switch, 0);
        toggle.setMinHeight(dp(36));
        toggle.setMinWidth(0);
        toggle.setPaddingRelative(dp(8), 0, 0, 0);
        toggle.setChecked(active);
        toggle.setEnabled(!key.isEmpty() && canManageOutputs());
        toggle.setOnCheckedChangeListener((button, wanted) -> {
            if (wanted == active) return;
            button.setChecked(active);
            if (requesting) return;
            request(wanted ? "enable" : "disable", key, -1,
                    activity.getString(wanted ? R.string.screen_enabling : R.string.screen_disabling, name));
        });
        row.addView(toggle, new LinearLayout.LayoutParams(-2, -2));
    }

    private boolean canManageOutputs() {
        if (liveOutputs != null) for (int i = 0; i < liveOutputs.length(); i++) {
            JSONObject output = liveOutputs.optJSONObject(i);
            if (output != null && output.optBoolean("capture") && output.optBoolean("active")) return true;
        }
        return false;
    }

    private void schedulePoll() {
        panel.removeCallbacks(poll);
        if (visible()) panel.postDelayed(poll, REFRESH_INTERVAL_MS);
    }

    private void pollWhileVisible() {
        if (!visible() || requesting) return;
        if (panel.hasWindowFocus() && panel.getWindowVisibility() == View.VISIBLE) {
            request("list", null, -1, null);
        } else {
            schedulePoll();
        }
    }

    private void disablePictureActions(ViewGroup group) {
        for (int i = 0; i < group.getChildCount(); i++) {
            View child = group.getChildAt(i);
            if (child instanceof Button) child.setEnabled(false);
            else if (child instanceof ViewGroup) {
                if (child.isClickable()) child.setEnabled(false);
                disablePictureActions((ViewGroup) child);
            }
        }
    }

    void switchSuperScreen(boolean enable, String targetDeviceId, DisplayInventoryClient.Mode preferredMode,
            Runnable fallbackTopology) {
        String action = enable ? "enter-super-screen" : "exit-super-screen";
        String waiting = activity.getString(enable
                ? R.string.stream_super_screen_enabling_live
                : R.string.stream_super_screen_disabling_live);
        requestInternal(action, targetDeviceId, -1, waiting, preferredMode, fallbackTopology);
    }

    private void request(String action, String key, int count, String waiting) {
        request(action, key, count, waiting, null);
    }

    private void request(String action, String key, int count, String waiting, DisplayInventoryClient.Mode mode) {
        requestInternal(action, key, count, waiting, mode, null);
    }

    private void requestInternal(String action, String key, int count, String waiting,
            DisplayInventoryClient.Mode mode, Runnable fallbackUnsupported) {
        boolean resizing = "resize-display-stream".equals(action) || "resize-stream".equals(action);
        boolean switchingSuper = "enter-super-screen".equals(action) || "exit-super-screen".equals(action);
        String revision = resizing
                ? com.limelight.preferences.PreferenceConfiguration.displaySettingsRevision(activity) : null;
        if (requesting || !visible()) return;
        panel.removeCallbacks(poll);
        boolean automatic = waiting == null;
        int number = ++requestNumber;
        if (!automatic) {
            requesting = true;
            status.setText(waiting);
            status.setVisibility(View.VISIBLE);
            disablePictureActions(content);
            setNavigationEnabled(false);
        }
        if (DisplayInventoryClient.lastInventoryWasLegacy(host) || (inventory != null && !inventory.supportsSessionDisplays)) {
            if (fallbackUnsupported != null) {
                requesting = false;
                status.setVisibility(View.GONE);
                setNavigationEnabled(true);
                fallbackUnsupported.run();
                return;
            }
            showError("unsupported", automatic);
            return;
        }
        if (session == null || host == null) {
            showError("session_required", automatic);
            return;
        }
        // An explicit tap queues behind an ongoing read. That older reply must not undo the pending action.
        requests.execute(() -> {
            try {
                JSONObject result = DisplayInventoryClient.sessionDisplays(activity, host, session, action, key, count, automatic, mode);
                if ("stream-mode".equals(action)) {
                    JSONObject video = result.optJSONObject("encodedVideo");
                    if (video == null || video.optInt("fps") != mode.fps || video.optInt("width") != mode.width ||
                            video.optInt("height") != mode.height) throw new DisplayInventoryClient.SessionError("display_mode_unavailable");
                    activity.runOnUiThread(() -> {
                        if (!activity.isFinishing() && !activity.isDestroyed()) streamMode.applied(mode.fps);
                    });
                } else if (switchingSuper) {
                    boolean enabledSuper = "enter-super-screen".equals(action);
                    DisplayInventoryClient.Mode switched = DisplayInventoryClient.confirmedSessionSwitchMode(result, enabledSuper);
                    activity.runOnUiThread(() -> {
                        if (!activity.isFinishing() && !activity.isDestroyed()) {
                            streamMode.superScreenSwitched(enabledSuper, switched.width, switched.height, switched.fps);
                        }
                    });
                } else if (resizing) {
                    boolean virtual = isVirtualDesktopResult(result, key);
                    DisplayInventoryClient.Mode desktop = DisplayInventoryClient.confirmedDesktopMode(result, key, mode,
                            "resize-display-stream".equals(action) ? "captureDesktop" : "virtualDesktop");
                    activity.runOnUiThread(() -> {
                        if (!activity.isFinishing() && !activity.isDestroyed())
                            streamMode.resolutionApplied(desktop, virtual, revision);
                    });
                }
                activity.runOnUiThread(() -> { if (isOpen() && number == requestNumber) render(result); });
            } catch (Exception error) {
                String reason = error instanceof DisplayInventoryClient.SessionError
                        ? ((DisplayInventoryClient.SessionError) error).reason : "";
                activity.runOnUiThread(() -> {
                    if (isOpen() && number == requestNumber) {
                        if (switchingSuper && fallbackUnsupported != null
                                && ("invalid_request".equals(reason) || "unsupported".equals(reason))) {
                            requesting = false;
                            status.setVisibility(View.GONE);
                            setNavigationEnabled(true);
                            fallbackUnsupported.run();
                            return;
                        }
                        if (automatic && error instanceof java.io.IOException &&
                                !(error instanceof DisplayInventoryClient.SessionError) && content.getChildCount() > 0) {
                            // A failed poll cannot invalidate the last confirmed picture mode.
                            // Keep it readable and renew it before accepting another change.
                            renderedState = null;
                            disablePictureActions(content);
                            status.setText(R.string.screen_refresh_retry);
                            status.setVisibility(View.VISIBLE);
                            schedulePoll();
                        } else {
                            showError(reason, automatic);
                            if ((resizing || switchingSuper) && error instanceof java.io.IOException &&
                                    !(error instanceof DisplayInventoryClient.SessionError)) schedulePoll();
                        }
                    }
                });
            }
        });
    }

    static boolean isVirtualDesktopResult(JSONObject result, String key) {
        if (result == null) return false;
        JSONArray outputs = result.optJSONArray("outputs");
        if (outputs != null) {
            if (key != null && !key.isEmpty()) {
                for (int i = 0; i < outputs.length(); i++) {
                    JSONObject output = outputs.optJSONObject(i);
                    if (output != null && key.equalsIgnoreCase(output.optString("key"))) {
                        return output.optBoolean("virtual");
                    }
                }
            }
            for (int i = 0; i < outputs.length(); i++) {
                JSONObject output = outputs.optJSONObject(i);
                if (output != null && output.optBoolean("capture")) {
                    return output.optBoolean("virtual");
                }
            }
        }
        return result.optJSONObject("virtualDesktop") != null
                && result.optJSONObject("captureDesktop") == null;
    }

    private boolean isOpen() {
        return !closed && !activity.isFinishing() && !activity.isDestroyed();
    }

    private boolean visible() {
        return isOpen() && panel.isShown();
    }

    void render(JSONObject state) {
        JSONArray outputs = state.optJSONArray("outputs");
        if (outputs == null) { showError("", false); return; }
        schedulePoll();
        String current = state.toString();
        if (!requesting && current.equals(renderedState)) return;
        boolean topologyChanged = renderedState != null && !renderedState.equals(current);
        renderedState = current;
        if (topologyChanged) {
            DisplayInventoryClient.invalidate(host);
            loadTargets();
        }
        requesting = false;
        setNavigationEnabled(true);
        status.setVisibility(View.GONE);
        content.removeAllViews();
        liveOutputs = outputs;
        virtualExtension = state.optJSONObject("virtualExtension");
        boolean captured = canManageOutputs();
        if (inventory != null) renderTargets(inventory);
        if (!captured) label(activity.getString(R.string.screen_capture_unknown));
        if (captured) {
            for (int i = 0; i < outputs.length(); i++) {
                JSONObject output = outputs.optJSONObject(i);
                if (output != null && output.optBoolean("capture") && output.optBoolean("active")) {
                    String key = output.optString("key");
                    JSONObject video = state.optJSONObject("encodedVideo");
                    JSONObject desktop = state.optJSONObject("captureDesktop");
                    boolean anyDisplay = desktop != null;
                    if (!anyDisplay && output.optBoolean("virtual")) desktop = state.optJSONObject("virtualDesktop");
                    LinearLayout bentoRow = new LinearLayout(activity);
                    bentoRow.setOrientation(LinearLayout.HORIZONTAL);
                    bentoRow.setBaselineAligned(false);
                    View resTile = null;
                    if (desktop == null) {
                        label(activity.getString(R.string.screen_desktop_resize_unavailable));
                    } else {
                        resTile = buildResolutionPickerTile(key, desktop, video, anyDisplay ? "resize-display-stream" : "resize-stream");
                    }
                    View fpsTile = buildFrameRatesTile(key, video);
                    if (resTile != null && fpsTile != null) {
                        LinearLayout.LayoutParams leftLp = new LinearLayout.LayoutParams(0, -2, 1f);
                        leftLp.setMarginEnd(dp(4));
                        LinearLayout.LayoutParams rightLp = new LinearLayout.LayoutParams(0, -2, 1f);
                        rightLp.setMarginStart(dp(4));
                        bentoRow.addView(resTile, leftLp);
                        bentoRow.addView(fpsTile, rightLp);
                        LinearLayout.LayoutParams rowLp = new LinearLayout.LayoutParams(-1, -2);
                        rowLp.bottomMargin = dp(4);
                        content.addView(bentoRow, rowLp);
                    } else if (resTile != null) {
                        LinearLayout.LayoutParams rowLp = new LinearLayout.LayoutParams(-1, -2);
                        rowLp.bottomMargin = dp(4);
                        content.addView(resTile, rowLp);
                    } else if (fpsTile != null) {
                        LinearLayout.LayoutParams rowLp = new LinearLayout.LayoutParams(-1, -2);
                        rowLp.bottomMargin = dp(4);
                        content.addView(fpsTile, rowLp);
                    }
                    break;
                }
            }
        }
        if (captured && content.getChildCount() == 0) label(activity.getString(R.string.screen_video_resize_update));
    }

    private View buildResolutionPickerTile(String key, JSONObject desktop, JSONObject video, String action) {
        JSONObject current = desktop.optJSONObject("current");
        JSONArray modes = desktop.optJSONArray("modes");
        if (current == null || modes == null || video == null || video.optInt("fps") <= 0 ||
                key.length() != 64 || !key.equals(desktop.optString("key"))) return null;

        int displayHz = current.optInt("fps"), videoFps = video.optInt("fps");
        int currentWidth = current.optInt("width"), currentHeight = current.optInt("height");
        if (modes.length() == 0) {
            label(activity.getString(R.string.screen_video_resize_decoder));
            return null;
        }
        int[] candidates = new int[4 * modes.length()];
        java.util.Map<String, Integer> bestHzBySize = new java.util.HashMap<>();
        for (int i = 0; i < modes.length(); i++) {
            JSONObject item = modes.optJSONObject(i);
            if (item == null) continue;
            int width = item.optInt("width"), height = item.optInt("height"), hz = item.optInt("fps");
            if (width <= 0 || height <= 0 || hz <= 0) continue;
            String sizeKey = width + "x" + height;
            Integer existing = bestHzBySize.get(sizeKey);
            if (existing == null || Math.abs(hz - displayHz) < Math.abs(existing - displayHz)
                    || (Math.abs(hz - displayHz) == Math.abs(existing - displayHz) && hz > existing)) {
                bestHzBySize.put(sizeKey, hz);
            }
        }
        for (int i = 0; i < modes.length(); i++) {
            JSONObject item = modes.optJSONObject(i);
            if (item == null) continue;
            int width = item.optInt("width"), height = item.optInt("height"), hz = item.optInt("fps");
            int offset = 4 * i;
            candidates[offset] = width;
            candidates[offset + 1] = height;
            Integer chosenHz = bestHzBySize.get(width + "x" + height);
            boolean primaryForSize = chosenHz != null && chosenHz == hz;
            candidates[offset + 2] = primaryForSize ? displayHz : hz;
            if (width > 0 && height > 0 && primaryForSize && streamMode.supports(width, height, videoFps)) {
                candidates[offset + 3] = 1;
            }
        }
        int[] choices = AndroidSessionDisplayPolicy.resolutions(currentWidth, currentHeight, displayHz,
                video.optInt("width"), video.optInt("height"), candidates);
        if (choices.length == 1) {
            label(activity.getString(R.string.screen_video_resize_decoder));
            return null;
        }
        int checked = choices[0];
        List<String> labels = new ArrayList<>();
        for (int offset = choices.length - 2; offset > 0; offset -= 2) {
            labels.add(formatResolutionSpec(choices[offset], choices[offset + 1]));
        }
        String readout = checked < 0 ? "—" : (currentWidth + " × " + currentHeight);
        return buildBentoModeTile(R.string.stream_session_resolution, readout, R.string.stream_session_resolution_explained,
                R.drawable.ic_computer, labels, checked < 0 ? -1 : labels.size() - 1 - checked, which -> {
                    int offset = choices.length - 2 - 2 * which;
                    int nextW = choices[offset], nextH = choices[offset + 1];
                    Integer matchedHz = bestHzBySize.get(nextW + "x" + nextH);
                    request(action, key, -1, activity.getString(R.string.stream_session_resolution_changing),
                            new DisplayInventoryClient.Mode(nextW, nextH, matchedHz != null ? matchedHz : displayHz));
                });
    }

    static String formatResolutionSpec(int width, int height) {
        String base = width + " × " + height;
        String aspect = describeAspectRatio(width, height);
        return aspect.isEmpty() ? base : base + "  ·  " + aspect;
    }

    private static String describeAspectRatio(int w, int h) {
        if (w <= 0 || h <= 0) return "";
        double r = w / (double) h;
        if (Math.abs(r - 16.0 / 9.0) < 0.025) {
            if (w == 3840 && h == 2160) return "4K · 16:9";
            if (w == 2560 && h == 1440) return "2K · 16:9";
            if (w == 1920 && h == 1080) return "1080p · 16:9";
            if (w == 1280 && h == 720) return "720p · 16:9";
            return "16:9";
        }
        if (Math.abs(r - 16.0 / 10.0) < 0.025) return "16:10";
        if (Math.abs(r - 3.0 / 2.0) < 0.025) return "3:2";
        if (Math.abs(r - 4.0 / 3.0) < 0.025) return "4:3";
        if (Math.abs(r - 2388.0 / 1668.0) < 0.02) return "10:7";
        if (Math.abs(r - 21.0 / 9.0) < 0.06 || Math.abs(r - 43.0 / 18.0) < 0.04) return "21:9";
        if (Math.abs(r - 20.0 / 9.0) < 0.04) return "20:9";
        return "";
    }

    private View buildFrameRatesTile(String key, JSONObject video) {
        if (video == null || key.length() != 64) return null;
        int width = video.optInt("width"), height = video.optInt("height"), current = video.optInt("fps");
        if (width <= 0 || height <= 0 || current <= 0) return null;
        int[] modes = MoonBridge.rustStreamModeChoices(width, height, current, true);
        List<Integer> rates = new ArrayList<>();
        List<String> labels = new ArrayList<>();
        for (int offset = 2; offset < modes.length; offset += 3) {
            int fps = modes[offset];
            if (fps == current || streamMode.supports(width, height, fps)) {
                rates.add(fps);
                labels.add(activity.getString(R.string.stream_mode_fps, fps));
            }
        }
        if (rates.isEmpty()) return null;
        return buildBentoModeTile(R.string.session_fps, current + " FPS",
                R.string.stream_device_frame_rate_explained, R.drawable.ic_stream_clock, labels, rates.indexOf(current),
                which -> request("stream-mode", key, -1, activity.getString(R.string.stream_device_frame_rate_changing),
                        new DisplayInventoryClient.Mode(width, height, rates.get(which))));
    }

    private View buildBentoModeTile(int title, String readout, int description, int icon, List<String> labels,
                                    int selected, IntConsumer apply) {
        LinearLayout tile = new LinearLayout(activity);
        tile.setOrientation(LinearLayout.VERTICAL);
        tile.setPaddingRelative(dp(13), dp(11), dp(12), dp(11));
        android.graphics.drawable.GradientDrawable bg = new android.graphics.drawable.GradientDrawable();
        bg.setCornerRadius(dp(16));
        bg.setColor(0xFF1A1C22);
        bg.setStroke(Math.max(1, dp(1)), 0xFF2D303A);
        tile.setBackground(bg);
        tile.setClickable(true);
        tile.setFocusable(true);
        tile.setContentDescription(activity.getString(title) + " · " + readout);
        com.limelight.utils.FluidMotion.installPressSpring(tile, 0.97f);
        tile.setOnClickListener(v -> runTarget(() -> showModePicker(title, description, labels, selected, apply)));

        LinearLayout top = new LinearLayout(activity);
        top.setOrientation(LinearLayout.HORIZONTAL);
        top.setGravity(Gravity.CENTER_VERTICAL);
        android.widget.ImageView glyph = new android.widget.ImageView(activity);
        glyph.setImageResource(icon);
        glyph.setColorFilter(0xFFA0A5B2);
        top.addView(glyph, new LinearLayout.LayoutParams(dp(15), dp(15)));

        TextView cap = new TextView(activity);
        cap.setText(title);
        cap.setTextSize(12f);
        cap.setTextColor(0xFFA0A5B2);
        cap.setSingleLine(true);
        cap.setPaddingRelative(dp(6), 0, 0, 0);
        top.addView(cap, new LinearLayout.LayoutParams(0, -2, 1f));

        android.widget.ImageView arrow = new android.widget.ImageView(activity);
        arrow.setImageResource(R.drawable.ic_section_next);
        arrow.setColorFilter(0xFF7D8290);
        top.addView(arrow, new LinearLayout.LayoutParams(dp(11), dp(11)));
        tile.addView(top, new LinearLayout.LayoutParams(-1, -2));

        TextView val = new TextView(activity);
        val.setText(readout);
        val.setTextSize(15.5f);
        val.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        val.setTextColor(0xFFF4F5F8);
        val.setSingleLine(true);
        val.setPadding(0, dp(6), 0, 0);
        tile.addView(val, new LinearLayout.LayoutParams(-1, -2));
        return tile;
    }

    private void showModePicker(int title, int description, List<String> labels, int selected, IntConsumer apply) {
        LinearLayout body = new LinearLayout(activity);
        body.setOrientation(LinearLayout.VERTICAL);
        body.setPaddingRelative(dp(16), 0, dp(16), dp(14));

        TextView explanation = new TextView(activity);
        explanation.setText(description);
        explanation.setTextColor(ContextCompat.getColor(activity, R.color.home_muted));
        explanation.setTextSize(14);
        explanation.setPaddingRelative(dp(4), 0, dp(4), dp(10));
        body.addView(explanation, new LinearLayout.LayoutParams(-1, -2));

        ScrollView scroll = new ScrollView(activity);
        LinearLayout options = new LinearLayout(activity);
        options.setOrientation(LinearLayout.VERTICAL);
        scroll.addView(options, new ScrollView.LayoutParams(-1, -2));
        int availableHeight = activity.getWindow().getDecorView().getHeight();
        if (availableHeight <= 0) availableHeight = activity.getResources().getDisplayMetrics().heightPixels;
        int listHeight = Math.min(dp(Math.min(labels.size(), 6) * 48),
                Math.max(dp(96), availableHeight - dp(160)));
        body.addView(scroll, new LinearLayout.LayoutParams(-1, listHeight));

        TouchDialog builder = new TouchDialog(activity).setTitle(title);
        builder.setView(body);
        if (!com.limelight.utils.UiHelper.isTouchscreenClient(activity)) {
            builder.setNegativeButton(android.R.string.cancel, null);
        }
        AlertDialog dialog = builder.create();
        for (int position = 0; position < labels.size(); position++) {
            final int index = position;
            boolean current = index == selected;
            Button option = new Button(activity);
            option.setAllCaps(false);
            option.setText(labels.get(index));
            option.setTextSize(16);
            option.setTextColor(ContextCompat.getColor(activity, R.color.home_ink));
            option.setGravity(Gravity.START | Gravity.CENTER_VERTICAL);
            option.setMinHeight(dp(48));
            option.setPaddingRelative(dp(14), dp(6), dp(14), dp(6));
            option.setStateListAnimator(null);
            option.setBackgroundResource(R.drawable.bg_stream_mode_choice);
            option.setBackgroundTintList(null);
            option.setSelected(current);
            if (current) {
                option.setCompoundDrawablesRelativeWithIntrinsicBounds(0, 0, R.drawable.detail_checked_mark, 0);
            }
            option.setOnClickListener(view -> {
                dialog.dismiss();
                if (!current) apply.accept(index);
            });
            options.addView(option, new LinearLayout.LayoutParams(-1, -2));
        }
        dialog.setOnDismissListener(dismissed -> {
            if (picker == dialog) picker = null;
        });
        picker = dialog;
        dialog.show();
        dialog.getWindow().setBackgroundDrawableResource(R.drawable.bg_detail_sheet);
        TouchDialog.positionOnStreamLeft(dialog, activity);
        View initial = options.getChildAt(Math.max(selected, 0));
        if (initial != null) {
            if (!initial.isInTouchMode()) initial.requestFocus();
            else if (selected >= 0) initial.post(() -> {
                if (initial.getBottom() > scroll.getHeight())
                    scroll.scrollTo(0, initial.getBottom() - scroll.getHeight());
            });
        }
    }

    private Button choice(String text, boolean selected) {
        Button button = new Button(activity);
        button.setAllCaps(false);
        button.setMinWidth(0);
        button.setMinimumWidth(0);
        button.setMinHeight(dp(48));
        button.setTextSize(14);
        button.setText(text);
        button.setGravity(Gravity.CENTER);
        button.setStateListAnimator(null);
        button.setPadding(dp(4), dp(4), dp(4), dp(4));
        setChosen(button, selected);
        return button;
    }

    private void setChosen(Button button, boolean selected) {
        button.setSelected(selected);
        button.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        button.setTextColor(ContextCompat.getColor(activity, selected ? R.color.piulink_on_accent : R.color.home_ink));
        button.setBackgroundResource(selected ? R.drawable.bg_home_desktop : R.drawable.bg_home_add);
    }

    private void showError(String reason, boolean automatic) {
        requesting = false;
        renderedState = null;
        content.removeAllViews();
        liveOutputs = null;
        virtualExtension = null;
        if (inventory != null) renderTargets(inventory);
        int message;
        switch (reason) {
            case "display_mode_unavailable": message = R.string.screen_resize_unavailable; break;
            case "unsupported": message = R.string.screen_live_unavailable; break;
            case "session_required": message = R.string.screen_session_required; break;
            case "output_protected": message = R.string.screen_capture_unknown; break;
            case "creation_unconfirmed": message = R.string.screen_create_unconfirmed; break;
            case "outputs_changed": message = R.string.screen_changed; break;
            case "output_restore_pending": message = R.string.screen_restore_pending; break;
            default: message = automatic ? R.string.screen_refresh_retry : R.string.screen_failed;
        }
        if (!activity.getString(message).contentEquals(status.getText())) status.setText(message);
        status.setVisibility(View.VISIBLE);
        setNavigationEnabled(true);
        if (!automatic && visible()) status.post(() -> {
            if (visible() && status.isShown()) status.requestRectangleOnScreen(
                    new android.graphics.Rect(0, 0, status.getWidth(), status.getHeight()), false);
        });
        if (automatic && !"unsupported".equals(reason) && !"session_required".equals(reason)) schedulePoll();
    }

    private void setNavigationEnabled(boolean enabled) {
        for (int i = 0; i < targets.getChildCount(); i++) targets.getChildAt(i).setEnabled(enabled);
        refreshButton.setEnabled(enabled);
    }

    private void heading(LinearLayout parent, String text) {
        TextView heading = label(parent, text);
        heading.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        heading.setTextColor(ContextCompat.getColor(activity, R.color.home_ink));
        if (android.os.Build.VERSION.SDK_INT >= 28) heading.setAccessibilityHeading(true);
    }

    private TextView label(String text) {
        return label(content, text);
    }

    private TextView label(LinearLayout parent, String text) {
        TextView label = new TextView(activity);
        label.setText(text);
        label.setTextColor(ContextCompat.getColor(activity, R.color.home_muted));
        label.setTextSize(13);
        label.setPadding(dp(4), dp(6), dp(4), dp(10));
        parent.addView(label);
        return label;
    }
}
