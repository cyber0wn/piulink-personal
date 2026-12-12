package com.limelight.piulink;

import androidx.core.content.ContextCompat;

import android.app.Activity;
import android.content.Intent;
import android.content.SharedPreferences;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.os.Build;
import android.preference.PreferenceManager;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.HorizontalScrollView;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.Space;
import android.widget.TextView;

import com.limelight.R;
import com.limelight.preferences.LogActivity;
import com.limelight.preferences.PreferenceConfiguration;
import com.limelight.preferences.UpdateActivity;
import com.limelight.utils.FluidMotion;
import com.limelight.utils.TailscaleLauncher;

import java.text.NumberFormat;
import java.util.Arrays;
import java.util.function.IntConsumer;

/**
 * AirBuddy / iPadOS Control-Center Bento Settings Overview:
 * combines an interactive Quality Studio card, live-illuminating quick toggle tiles,
 * inline quick-flip mode tiles, a 2x2 spatial category Bento grid, and a quick-launch pill dock.
 */
final class MobileSettingsOverview extends LinearLayout {
    private final Activity activity;
    private final LinearLayout features, categories;
    private final QualityModeBar modes;
    private final View quality, presetRow;
    private final HorizontalScrollView fixedPresetScroll;
    private final LinearLayout fixedPresetRow;
    private final TextView bitrate, resChip, fpsChip;
    private final TextView soundValue, touchValue, gamepadValue, codecValue, themeValue, hwPadValue;
    private final View perfTile, pipTile;
    private final ImageView perfIcon, pipIcon;
    private final TextView perfState, pipState;
    private final String[] modeValues;
    private static final int[] QUICK_BITRATES_KBPS = {10_000, 20_000, 35_000, 60_000, 100_000};
    private final Button[] quickBitrateChips = new Button[QUICK_BITRATES_KBPS.length];
    private int columns;

    MobileSettingsOverview(Activity activity, IntConsumer open, View[] sections) {
        super(activity);
        this.activity = activity;
        setOrientation(VERTICAL);
        setGravity(Gravity.TOP);
        setPadding(0, 0, 0, dp(24));
        features = column();
        categories = column();
        addView(features);
        addView(categories);

        // 1. Hero Quality & Frame Rate Studio Bento Card (section 0)
        LinearLayout studioCard = (LinearLayout) activity.getLayoutInflater()
                .inflate(R.layout.settings_quality_card, features, false);
        features.addView(studioCard);
        quality = sections[0] = studioCard.findViewById(R.id.settingsQualityEntry);
        bitrate = studioCard.findViewById(R.id.settingsBitrateValue);
        resChip = studioCard.findViewById(R.id.settingsResolutionChip);
        fpsChip = studioCard.findViewById(R.id.settingsFpsChip);
        modes = studioCard.findViewById(R.id.settingsModes);
        presetRow = studioCard.findViewById(R.id.settingsPresetRow);
        View presetHelp = studioCard.findViewById(R.id.settingsPresetHelp);
        if (presetHelp != null) {
            presetHelp.setVisibility(GONE);
        }
        FluidMotion.installPressSpring(quality, 0.982f);
        quality.setOnClickListener(v -> open.accept(0));

        modeValues = getResources().getStringArray(R.array.auto_bitrate_mode_values);
        String[] names = getResources().getStringArray(R.array.auto_bitrate_mode_names);
        for (int i = 0; i < modeValues.length; i++) {
            Button choice = new Button(activity);
            String value = modeValues[i];
            choice.setText(names[i]);
            choice.setTextSize(13.5f);
            choice.setAllCaps(false);
            choice.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
            choice.setMinWidth(0);
            choice.setMinimumWidth(0);
            choice.setMinimumHeight(dp(40));
            choice.setPadding(dp(4), 0, dp(4), 0);
            choice.setStateListAnimator(null);
            choice.setTextColor(ContextCompat.getColorStateList(activity, R.color.settings_mode_text));
            choice.setBackgroundResource(R.drawable.bg_settings_mode);
            FluidMotion.installPressSpring(choice);
            choice.setOnClickListener(v -> {
                PreferenceConfiguration.setAutomaticBitrateMode(activity, value);
                refresh(true);
            });
            modes.addView(choice, new LayoutParams(0, -2, 1));
        }

        // Inline Fixed-Bitrate Preset Chips (visible when Auto Bitrate is OFF, avoiding slider popup!)
        fixedPresetScroll = new HorizontalScrollView(activity);
        fixedPresetScroll.setHorizontalScrollBarEnabled(false);
        fixedPresetScroll.setPaddingRelative(dp(16), dp(2), dp(16), dp(4));
        fixedPresetScroll.setClipToPadding(false);
        fixedPresetRow = new LinearLayout(activity);
        fixedPresetRow.setOrientation(HORIZONTAL);
        fixedPresetScroll.addView(fixedPresetRow);
        for (int i = 0; i < QUICK_BITRATES_KBPS.length; i++) {
            final int kbps = QUICK_BITRATES_KBPS[i];
            Button chip = new Button(activity);
            chip.setText((kbps / 1000) + " Mbps");
            chip.setAllCaps(false);
            chip.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f);
            chip.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
            chip.setMinWidth(0);
            chip.setMinimumWidth(0);
            chip.setMinHeight(dp(34));
            chip.setMinimumHeight(dp(34));
            chip.setPadding(dp(12), 0, dp(12), 0);
            chip.setStateListAnimator(null);
            FluidMotion.installPressSpring(chip);
            chip.setOnClickListener(v -> {
                PreferenceManager.getDefaultSharedPreferences(activity).edit()
                        .putInt("seekbar_bitrate_kbps", kbps)
                        .apply();
                refresh(true);
            });
            LayoutParams lp = new LayoutParams(-2, -2);
            if (i > 0) lp.setMarginStart(dp(6));
            fixedPresetRow.addView(chip, lp);
            quickBitrateChips[i] = chip;
        }
        studioCard.addView(fixedPresetScroll, new LayoutParams(-1, -2));

        // 2. Bento Row 1: Interactive Touch & Audio Mode Tiles (with inline quick-cycle pills!)
        LinearLayout modePair = bentoPairRow(features, 12);
        touchValue = bentoFeatureTile(modePair, R.drawable.ic_settings_touch,
                R.string.settings_touch, 3, open, sections, this::flipTouchMode);
        modePair.addView(new Space(activity), new LayoutParams(dp(10), dp(1)));
        soundValue = bentoFeatureTile(modePair, R.drawable.ic_settings_sound,
                R.string.settings_sound, 1, open, sections, this::cycleAudioMode);

        // 3. Bento Row 2: Live Control-Center Quick Toggles (Instant Apple Emerald Illumination!)
        LinearLayout liveTogglePair = bentoPairRow(features, 10);
        ImageView[] perfIconOut = new ImageView[1];
        TextView[] perfStateOut = new TextView[1];
        perfTile = liveToggleTile(liveTogglePair, R.drawable.ic_stream_stats,
                R.string.title_enable_perf_overlay, "checkbox_enable_perf_overlay", false, perfIconOut, perfStateOut);
        perfIcon = perfIconOut[0];
        perfState = perfStateOut[0];

        liveTogglePair.addView(new Space(activity), new LayoutParams(dp(10), dp(1)));

        ImageView[] pipIconOut = new ImageView[1];
        TextView[] pipStateOut = new TextView[1];
        pipTile = liveToggleTile(liveTogglePair, R.drawable.ic_stream_pip,
                R.string.detail_pip, "checkbox_enable_pip", true, pipIconOut, pipStateOut);
        pipIcon = pipIconOut[0];
        pipState = pipStateOut[0];

        // 4. Spatial Category Bento Grid (Right / Bottom Column)
        addSectionHeading(categories, R.string.settings_display_group, true);
        LinearLayout displayPair = bentoPairRow(categories, 0);
        codecValue = bentoCategoryTile(displayPair, R.drawable.ic_computer,
                R.string.settings_advanced_label, 7, open, sections);
        displayPair.addView(new Space(activity), new LayoutParams(dp(10), dp(1)));
        themeValue = bentoCategoryTile(displayPair, R.drawable.ic_settings,
                R.string.settings_appearance, 6, open, sections);

        addSectionHeading(categories, R.string.settings_devices_group, false);
        LinearLayout controllerPair = bentoPairRow(categories, 0);
        hwPadValue = bentoCategoryTile(controllerPair, R.drawable.ic_play,
                R.string.settings_hardware_pad, 2, open, sections);
        controllerPair.addView(new Space(activity), new LayoutParams(dp(10), dp(1)));
        gamepadValue = bentoCategoryTile(controllerPair, R.drawable.ic_shortcut_keys,
                R.string.settings_overlay_pad, 4, open, sections);

        // 5. Host, Key-Mapping & Diagnostics Compact Grouped Card
        addSectionHeading(categories, R.string.settings_client_group, false);
        View hostRow = insetActionRow(R.string.settings_host_label, R.drawable.bg_detail_row_first, true, () -> open.accept(5));
        sections[5] = hostRow;
        categories.addView(hostRow, new LayoutParams(-1, -2));
        categories.addView(insetActionRow(R.string.edit_key_mapping, R.drawable.bg_detail_row_middle, true,
                () -> new KeyMappingEditor(activity).show()), new LayoutParams(-1, -2));
        categories.addView(insetActionRow(R.string.view_logs_title, R.drawable.bg_detail_row_last, false,
                () -> activity.startActivity(new Intent(activity, LogActivity.class))), new LayoutParams(-1, -2));

        // 6. Tactile 2x2 Quick-Launch Pill Dock
        LinearLayout dockRow1 = bentoPairRow(categories, 12);
        dockRow1.addView(dockPill(R.string.check_for_update,
                () -> activity.startActivity(new Intent(activity, UpdateActivity.class))), new LayoutParams(0, -2, 1));
        dockRow1.addView(new Space(activity), new LayoutParams(dp(10), dp(1)));
        dockRow1.addView(dockPill(R.string.open_tailscale,
                () -> TailscaleLauncher.openAppOrPlayStore(activity)), new LayoutParams(0, -2, 1));

        LinearLayout dockRow2 = bentoPairRow(categories, 8);
        dockRow2.addView(dockPill(R.string.settings_connection_guide,
                () -> activity.startActivity(new Intent(activity, SetupActivity.class))), new LayoutParams(0, -2, 1));
        dockRow2.addView(new Space(activity), new LayoutParams(dp(10), dp(1)));
        dockRow2.addView(dockPill(R.string.beginner_guide,
                () -> activity.startActivity(new Intent(activity, BeginnerGuideActivity.class))), new LayoutParams(0, -2, 1));
    }

    private void flipTouchMode() {
        SharedPreferences prefs = PreferenceManager.getDefaultSharedPreferences(activity);
        boolean next = !prefs.getBoolean("checkbox_touchscreen_trackpad", true);
        prefs.edit().putBoolean("checkbox_touchscreen_trackpad", next).apply();
        refresh(true);
    }

    private void cycleAudioMode() {
        SharedPreferences prefs = PreferenceManager.getDefaultSharedPreferences(activity);
        String current = prefs.getString("list_audio_config", "2");
        String next = "2".equals(current) ? "51" : ("51".equals(current) ? "71" : "2");
        prefs.edit().putString("list_audio_config", next).apply();
        refresh(true);
    }

    void refresh() {
        refresh(false);
    }

    private void refresh(boolean animate) {
        PreferenceConfiguration prefs = PreferenceConfiguration.readPreferences(activity);
        SharedPreferences store = PreferenceManager.getDefaultSharedPreferences(activity);
        NumberFormat number = NumberFormat.getNumberInstance();
        number.setMaximumFractionDigits(2);
        String current = prefs.autoBitrate ? activity.getString(R.string.settings_quality_auto)
                : activity.getString(R.string.settings_quality_manual, number.format(prefs.bitrate / 1000.0));
        bitrate.setText(current);
        if (resChip != null) {
            boolean smart = store.getBoolean("checkbox_smart_display", true);
            resChip.setText(smart ? activity.getString(R.string.settings_chip_smart_res)
                    : prefs.width + " × " + prefs.height);
        }
        if (fpsChip != null) {
            fpsChip.setText(prefs.fps + " FPS");
        }
        String mode = prefs.autoBitrate ? current : activity.getString(R.string.settings_quality_fixed) + " · " + current;
        quality.setContentDescription(activity.getString(R.string.settings_quality) + " · " + mode);

        presetRow.setVisibility(prefs.autoBitrate ? VISIBLE : GONE);
        modes.setVisibility(prefs.autoBitrate ? VISIBLE : GONE);
        fixedPresetScroll.setVisibility(prefs.autoBitrate ? GONE : VISIBLE);

        int selectedMode = Arrays.asList(modeValues).indexOf(prefs.autoBitrateMode);
        modes.select(selectedMode >= 0 ? selectedMode : Arrays.asList(modeValues).indexOf("balanced"), animate);

        float density = getResources().getDisplayMetrics().density;
        for (int i = 0; i < QUICK_BITRATES_KBPS.length; i++) {
            boolean active = !prefs.autoBitrate && Math.abs(prefs.bitrate - QUICK_BITRATES_KBPS[i]) < 500;
            GradientDrawable bg = new GradientDrawable();
            bg.setCornerRadius(999 * density);
            if (active) {
                bg.setColor(ContextCompat.getColor(activity, R.color.piulink_blue));
            } else {
                bg.setColor(ContextCompat.getColor(activity, R.color.piulink_surface_secondary));
                bg.setStroke(Math.max(1, Math.round(density)), ContextCompat.getColor(activity, R.color.airbuddy_input_rim));
            }
            quickBitrateChips[i].setBackground(bg);
            quickBitrateChips[i].setTextColor(ContextCompat.getColor(activity, active ? R.color.piulink_on_accent : R.color.piulink_text_primary));
        }

        soundValue.setText(PreferenceConfiguration.getAudioConfigurationLabel(activity));
        touchValue.setText(prefs.touchscreenTrackpad ? R.string.settings_touch_trackpad : R.string.settings_touch_direct);
        gamepadValue.setText(prefs.onscreenController ? R.string.settings_on_state : R.string.settings_off_state);
        hwPadValue.setText(prefs.multiController ? R.string.detail_separate_pads : R.string.detail_one_pad);

        String rawCodec = store.getString("video_format", "auto");
        codecValue.setText(MobileSettingsSection.ADVANCED.option(activity, rawCodec, activity.getText(R.string.detail_auto)));

        String rawTheme = store.getString("display_theme", "dark");
        String[] themeNames = getResources().getStringArray(R.array.display_theme_names);
        String[] themeValues = getResources().getStringArray(R.array.display_theme_values);
        int themeIdx = Arrays.asList(themeValues).indexOf(rawTheme);
        themeValue.setText(themeIdx >= 0 && themeIdx < themeNames.length ? themeNames[themeIdx] : rawTheme);

        bindLiveToggleState(perfTile, perfIcon, perfState, store.getBoolean("checkbox_enable_perf_overlay", false));
        bindLiveToggleState(pipTile, pipIcon, pipState, store.getBoolean("checkbox_enable_pip", true));
    }

    private void bindLiveToggleState(View tile, ImageView icon, TextView state, boolean on) {
        tile.setActivated(on);
        GradientDrawable surface = new GradientDrawable();
        surface.setCornerRadius(dp(18));
        surface.setColor(ContextCompat.getColor(activity, on ? R.color.piulink_surface_secondary : R.color.piulink_surface));
        surface.setStroke(Math.max(1, dp(1)),
                ContextCompat.getColor(activity, on ? R.color.airbuddy_input_rim : R.color.airbuddy_glass_rim_subtle));
        tile.setBackground(surface);

        state.setText(on ? R.string.settings_on_state : R.string.settings_off_state);
        state.setTextColor(ContextCompat.getColor(activity, on ? R.color.piulink_text_primary : R.color.piulink_text_secondary));
        icon.setColorFilter(ContextCompat.getColor(activity, on ? R.color.piulink_on_accent : R.color.piulink_text_secondary));
        GradientDrawable badge = new GradientDrawable();
        badge.setCornerRadius(dp(11));
        badge.setColor(ContextCompat.getColor(activity, on ? R.color.piulink_blue : R.color.piulink_surface_secondary));
        badge.setStroke(Math.max(1, dp(1)),
                ContextCompat.getColor(activity, on ? R.color.piulink_blue : R.color.airbuddy_input_rim));
        icon.setBackground(badge);
    }

    private LinearLayout bentoPairRow(LinearLayout parent, int topMarginDp) {
        LinearLayout row = new LinearLayout(activity);
        row.setOrientation(HORIZONTAL);
        row.setGravity(Gravity.TOP);
        row.setBaselineAligned(false);
        LayoutParams lp = new LayoutParams(-1, -2);
        lp.topMargin = dp(topMarginDp);
        parent.addView(row, lp);
        return row;
    }

    private TextView bentoFeatureTile(LinearLayout parent, int icon, int title, int index,
                                      IntConsumer open, View[] sections, Runnable quickCycle) {
        LinearLayout entry = column();
        entry.setMinimumHeight(dp(102));
        entry.setGravity(Gravity.TOP | Gravity.START);
        entry.setPaddingRelative(dp(15), dp(14), dp(13), dp(14));
        entry.setBackgroundResource(R.drawable.bg_detail_row_single);
        entry.setClipToOutline(true);
        applyRippleForeground(entry);
        entry.setFocusable(true);
        FluidMotion.installPressSpring(entry, 0.972f);
        entry.setOnClickListener(v -> open.accept(index));

        LinearLayout topRow = new LinearLayout(activity);
        topRow.setOrientation(HORIZONTAL);
        topRow.setGravity(Gravity.CENTER_VERTICAL);

        ImageView glyph = squircleGlyph(icon, R.color.piulink_blue);
        topRow.addView(glyph, new LayoutParams(dp(34), dp(34)));
        topRow.addView(new Space(activity), new LayoutParams(0, dp(1), 1));

        TextView flipChip = label(11.5f, R.color.piulink_text_secondary);
        flipChip.setText("⇄");
        flipChip.setGravity(Gravity.CENTER);
        flipChip.setBackgroundResource(R.drawable.bg_frosted_action_pill);
        flipChip.setMinWidth(dp(30));
        flipChip.setMinHeight(dp(26));
        flipChip.setPadding(dp(8), dp(2), dp(8), dp(2));
        flipChip.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        FluidMotion.installPressSpring(flipChip);
        flipChip.setOnClickListener(v -> quickCycle.run());
        topRow.addView(flipChip, new LayoutParams(-2, -2));

        entry.addView(topRow, new LayoutParams(-1, -2));

        TextView name = label(15f, R.color.piulink_text_primary);
        name.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        name.setText(title);
        name.setMaxLines(1);
        name.setEllipsize(android.text.TextUtils.TruncateAt.END);
        name.setPadding(0, dp(10), 0, 0);
        entry.addView(name);

        TextView value = label(12.5f, R.color.piulink_text_secondary);
        value.setMaxLines(1);
        value.setEllipsize(android.text.TextUtils.TruncateAt.END);
        value.setPadding(0, dp(2), 0, 0);
        entry.addView(value);

        parent.addView(entry, new LayoutParams(0, -2, 1));
        sections[index] = entry;
        return value;
    }

    private View liveToggleTile(LinearLayout parent, int icon, int titleRes, String prefKey,
                                boolean defaultVal, ImageView[] iconOut, TextView[] stateOut) {
        LinearLayout tile = column();
        tile.setMinimumHeight(dp(94));
        tile.setGravity(Gravity.TOP | Gravity.START);
        tile.setPaddingRelative(dp(15), dp(13), dp(13), dp(13));
        tile.setBackgroundResource(R.drawable.bg_detail_row_single);
        tile.setClipToOutline(true);
        applyRippleForeground(tile);
        tile.setFocusable(true);
        FluidMotion.installPressSpring(tile, 0.968f);

        ImageView glyph = squircleGlyph(icon, R.color.piulink_text_secondary);
        int pad = dp(8);
        glyph.setPadding(pad, pad, pad, pad);
        tile.addView(glyph, new LayoutParams(dp(34), dp(34)));

        TextView name = label(14.5f, R.color.piulink_text_primary);
        name.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        name.setText(activity.getString(titleRes).trim());
        name.setMaxLines(1);
        name.setEllipsize(android.text.TextUtils.TruncateAt.END);
        name.setPadding(0, dp(9), 0, 0);
        tile.addView(name);

        TextView state = label(12f, R.color.piulink_text_secondary);
        state.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        state.setPadding(0, dp(2), 0, 0);
        tile.addView(state);

        tile.setOnClickListener(v -> {
            SharedPreferences store = PreferenceManager.getDefaultSharedPreferences(activity);
            boolean next = !store.getBoolean(prefKey, defaultVal);
            store.edit().putBoolean(prefKey, next).apply();
            refresh(true);
        });

        iconOut[0] = glyph;
        stateOut[0] = state;
        parent.addView(tile, new LayoutParams(0, -2, 1));
        return tile;
    }

    private TextView bentoCategoryTile(LinearLayout parent, int icon, int titleRes, int sectionIndex,
                                       IntConsumer open, View[] sections) {
        LinearLayout tile = column();
        tile.setMinimumHeight(dp(94));
        tile.setGravity(Gravity.TOP | Gravity.START);
        tile.setPaddingRelative(dp(15), dp(13), dp(13), dp(13));
        tile.setBackgroundResource(R.drawable.bg_detail_row_single);
        tile.setClipToOutline(true);
        applyRippleForeground(tile);
        tile.setFocusable(true);
        FluidMotion.installPressSpring(tile, 0.972f);
        tile.setOnClickListener(v -> open.accept(sectionIndex));

        LinearLayout top = new LinearLayout(activity);
        top.setGravity(Gravity.CENTER_VERTICAL);
        ImageView glyph = squircleGlyph(icon, R.color.piulink_text_primary);
        top.addView(glyph, new LayoutParams(dp(32), dp(32)));
        top.addView(new Space(activity), new LayoutParams(0, dp(1), 1));
        ImageView arrow = new ImageView(activity);
        arrow.setImageResource(R.drawable.ic_section_next);
        arrow.setColorFilter(ContextCompat.getColor(activity, R.color.piulink_text_secondary));
        arrow.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        top.addView(arrow, new LayoutParams(dp(12), dp(12)));
        tile.addView(top, new LayoutParams(-1, -2));

        TextView name = label(14.5f, R.color.piulink_text_primary);
        name.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        name.setText(titleRes);
        name.setMaxLines(1);
        name.setEllipsize(android.text.TextUtils.TruncateAt.END);
        name.setPadding(0, dp(9), 0, 0);
        tile.addView(name);

        TextView value = label(12f, R.color.piulink_text_secondary);
        value.setMaxLines(1);
        value.setEllipsize(android.text.TextUtils.TruncateAt.END);
        value.setPadding(0, dp(2), 0, 0);
        tile.addView(value);

        parent.addView(tile, new LayoutParams(0, -2, 1));
        sections[sectionIndex] = tile;
        return value;
    }

    private ImageView squircleGlyph(int iconRes, int tintColorRes) {
        ImageView glyph = new ImageView(activity);
        glyph.setImageResource(iconRes);
        glyph.setColorFilter(ContextCompat.getColor(activity, tintColorRes));
        GradientDrawable bg = new GradientDrawable();
        bg.setCornerRadius(dp(10));
        bg.setColor(ContextCompat.getColor(activity, R.color.piulink_surface_secondary));
        bg.setStroke(Math.max(1, dp(1)), ContextCompat.getColor(activity, R.color.airbuddy_input_rim));
        glyph.setBackground(bg);
        int pad = dp(7);
        glyph.setPadding(pad, pad, pad, pad);
        glyph.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        return glyph;
    }

    private void addSectionHeading(LinearLayout parent, int titleRes, boolean first) {
        TextView heading = label(12.5f, R.color.piulink_text_secondary);
        heading.setText(titleRes);
        heading.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        if (Build.VERSION.SDK_INT >= 28) heading.setAccessibilityHeading(true);
        LayoutParams lp = new LayoutParams(-1, -2);
        lp.topMargin = first ? dp(2) : dp(16);
        heading.setPaddingRelative(dp(8), dp(2), dp(8), dp(8));
        parent.addView(heading, lp);
    }

    private View insetActionRow(int titleRes, int bgRes, boolean showBottomDivider, Runnable action) {
        LinearLayout wrapper = column();
        wrapper.setBackgroundResource(bgRes);
        wrapper.setClipToOutline(true);
        applyRippleForeground(wrapper);
        wrapper.setFocusable(true);
        FluidMotion.installPressSpring(wrapper, 0.98f);
        wrapper.setOnClickListener(v -> action.run());

        LinearLayout line = new LinearLayout(activity);
        line.setGravity(Gravity.CENTER_VERTICAL);
        line.setMinimumHeight(dp(50));
        line.setPaddingRelative(dp(16), dp(12), dp(14), dp(12));

        TextView name = label(15f, R.color.piulink_text_primary);
        name.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        name.setText(titleRes);
        line.addView(name, new LayoutParams(0, -2, 1));

        ImageView arrow = new ImageView(activity);
        arrow.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        arrow.setImageResource(R.drawable.ic_section_next);
        arrow.setColorFilter(ContextCompat.getColor(activity, R.color.piulink_text_secondary));
        line.addView(arrow, new LayoutParams(dp(13), dp(13)));

        wrapper.addView(line, new LayoutParams(-1, -2));

        if (showBottomDivider) {
            View divider = new View(activity);
            divider.setBackgroundColor(ContextCompat.getColor(activity, R.color.airbuddy_inner_divider));
            LayoutParams divParams = new LayoutParams(-1, 1);
            divParams.setMarginStart(dp(16));
            divParams.setMarginEnd(dp(16));
            wrapper.addView(divider, divParams);
        }
        return wrapper;
    }

    private Button dockPill(int titleRes, Runnable action) {
        Button pill = new Button(activity);
        pill.setText(titleRes);
        pill.setAllCaps(false);
        pill.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13.5f);
        pill.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        pill.setTextColor(ContextCompat.getColor(activity, R.color.piulink_text_primary));
        pill.setBackgroundResource(R.drawable.bg_frosted_action_pill);
        pill.setMinHeight(dp(44));
        pill.setMinimumHeight(dp(44));
        pill.setPaddingRelative(dp(12), dp(6), dp(12), dp(6));
        pill.setSingleLine(true);
        pill.setEllipsize(android.text.TextUtils.TruncateAt.END);
        pill.setStateListAnimator(null);
        FluidMotion.installPressSpring(pill);
        pill.setOnClickListener(v -> action.run());
        return pill;
    }

    private void applyRippleForeground(View view) {
        TypedValue ripple = new TypedValue();
        activity.getTheme().resolveAttribute(android.R.attr.selectableItemBackground, ripple, true);
        if (Build.VERSION.SDK_INT >= 23 && ripple.resourceId != 0) {
            view.setForeground(activity.getDrawable(ripple.resourceId));
        }
    }

    private TextView label(float size, int color) {
        TextView text = new TextView(activity);
        text.setTextSize(size);
        text.setTextColor(ContextCompat.getColor(activity, color));
        return text;
    }

    private LinearLayout column() {
        LinearLayout view = new LinearLayout(activity);
        view.setOrientation(VERTICAL);
        return view;
    }

    @Override protected void onMeasure(int width, int height) {
        boolean wide = MeasureSpec.getSize(width) >= dp(660);
        int count = wide ? 2 : 1;
        if (count != columns) {
            columns = count;
            setOrientation(wide ? HORIZONTAL : VERTICAL);
            features.setLayoutParams(new LayoutParams(wide ? 0 : -1, -2, wide ? 1 : 0));
            LayoutParams right = new LayoutParams(wide ? 0 : -1, -2, wide ? 1 : 0);
            right.setMarginStart(wide ? dp(22) : 0);
            right.topMargin = wide ? 0 : dp(16);
            categories.setLayoutParams(right);
        }
        super.onMeasure(width, height);
    }

    private int dp(int value) { return Math.round(value * getResources().getDisplayMetrics().density); }
}
