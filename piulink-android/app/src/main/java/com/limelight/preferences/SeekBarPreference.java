package com.limelight.preferences;

import androidx.core.content.ContextCompat;

import android.app.AlertDialog;
import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.os.Bundle;
import android.preference.DialogPreference;
import android.util.AttributeSet;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.View.OnClickListener;
import android.widget.Button;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;
import android.widget.SeekBar;
import android.widget.TextView;

import com.limelight.R;
import com.limelight.utils.FluidMotion;

import java.util.Locale;

public class SeekBarPreference extends DialogPreference
{
    private static final String ANDROID_SCHEMA_URL = "http://schemas.android.com/apk/res/android";
    private static final String SEEKBAR_SCHEMA_URL = "http://schemas.moonlight-stream.com/apk/res/seekbar";

    private SeekBar seekBar;
    private TextView valueText;
    private final Context context;

    private final String dialogMessage;
    private final String suffix;
    private final int defaultValue;
    private final int maxValue;
    private final int minValue;
    private final int stepSize;
    private final int keyStepSize;
    private final int divisor;
    private int currentValue;

    public SeekBarPreference(Context context, AttributeSet attrs) {
        super(context, attrs);
        this.context = context;

        int dialogMessageId = attrs.getAttributeResourceValue(ANDROID_SCHEMA_URL, "dialogMessage", 0);
        if (dialogMessageId == 0) {
            dialogMessage = attrs.getAttributeValue(ANDROID_SCHEMA_URL, "dialogMessage");
        }
        else {
            dialogMessage = context.getString(dialogMessageId);
        }

        int suffixId = attrs.getAttributeResourceValue(ANDROID_SCHEMA_URL, "text", 0);
        if (suffixId == 0) {
            suffix = attrs.getAttributeValue(ANDROID_SCHEMA_URL, "text");
        }
        else {
            suffix = context.getString(suffixId);
        }

        defaultValue = attrs.getAttributeIntValue(ANDROID_SCHEMA_URL, "defaultValue", PreferenceConfiguration.getDefaultBitrate(context));
        maxValue = attrs.getAttributeIntValue(ANDROID_SCHEMA_URL, "max", 100);
        minValue = attrs.getAttributeIntValue(SEEKBAR_SCHEMA_URL, "min", 1);
        stepSize = attrs.getAttributeIntValue(SEEKBAR_SCHEMA_URL, "step", 1);
        divisor = attrs.getAttributeIntValue(SEEKBAR_SCHEMA_URL, "divisor", 1);
        keyStepSize = attrs.getAttributeIntValue(SEEKBAR_SCHEMA_URL, "keyStep", 0);
        currentValue = defaultValue;
    }

    private int committedValue() {
        if (!shouldPersist()) return currentValue;
        if (PreferenceConfiguration.BITRATE_PREF_STRING.equals(getKey())) {
            int stored = getPersistedInt(0);
            return stored > 0 ? stored : PreferenceConfiguration.readPreferences(context).bitrate;
        }
        return getPersistedInt(currentValue);
    }

    @Override
    protected View onCreateDialogView() {
        currentValue = committedValue();
        LinearLayout layout = new LinearLayout(context);
        layout.setOrientation(LinearLayout.VERTICAL);
        float density = context.getResources().getDisplayMetrics().density;
        boolean touch = com.limelight.utils.UiHelper.isTouchscreenClient(context);
        int inset = touch ? Math.round(20 * density) : 6;
        layout.setPadding(inset, touch ? Math.round(8 * density) : 6, inset, touch ? Math.round(12 * density) : 6);

        if (dialogMessage != null && !dialogMessage.isEmpty()) {
            TextView splashText = new TextView(context);
            if (touch) {
                splashText.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13.5f);
                splashText.setLineSpacing(2 * density, 1f);
                splashText.setTextColor(ContextCompat.getColor(context, R.color.piulink_text_secondary));
                splashText.setPadding(0, 0, 0, Math.round(12 * density));
            } else {
                splashText.setPadding(30, 10, 30, 10);
            }
            splashText.setText(dialogMessage);
            layout.addView(splashText);
        }

        LinearLayout sliderContainer = touch ? new LinearLayout(context) : layout;
        if (touch) {
            sliderContainer.setOrientation(LinearLayout.VERTICAL);
            GradientDrawable cardBg = new GradientDrawable();
            cardBg.setColor(ContextCompat.getColor(context, R.color.airbuddy_input_fill));
            cardBg.setCornerRadius(Math.round(18 * density));
            cardBg.setStroke(Math.max(1, Math.round(density)), ContextCompat.getColor(context, R.color.airbuddy_input_rim));
            sliderContainer.setBackground(cardBg);
            int pad = Math.round(16 * density);
            sliderContainer.setPadding(pad, Math.round(14 * density), pad, Math.round(14 * density));
            layout.addView(sliderContainer, new LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT));
        }

        valueText = new TextView(context);
        valueText.setGravity(touch ? Gravity.START : Gravity.CENTER_HORIZONTAL);
        valueText.setTextSize(TypedValue.COMPLEX_UNIT_SP, touch ? 34f : 32f);
        valueText.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        valueText.setFontFeatureSettings("tnum");
        valueText.setTextColor(ContextCompat.getColor(context, R.color.piulink_text_primary));
        if (touch) valueText.setPadding(0, 0, 0, Math.round(8 * density));
        valueText.setText(formatted(currentValue));
        sliderContainer.addView(valueText, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT));

        seekBar = new SeekBar(context);
        if (touch) {
            seekBar.setProgressTintList(ColorStateList.valueOf(ContextCompat.getColor(context, R.color.piulink_success)));
            seekBar.setThumbTintList(ColorStateList.valueOf(ContextCompat.getColor(context, R.color.piulink_blue)));
            seekBar.setProgressBackgroundTintList(ColorStateList.valueOf(ContextCompat.getColor(context, R.color.piulink_surface_pressed)));
            seekBar.setSplitTrack(false);
        }

        final Runnable[] syncChips = new Runnable[1];
        seekBar.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override
            public void onProgressChanged(SeekBar seekBar, int value, boolean b) {
                if (value < minValue) {
                    seekBar.setProgress(minValue);
                    return;
                }

                int roundedValue = ((value + (stepSize - 1)) / stepSize) * stepSize;
                if (roundedValue != value) {
                    seekBar.setProgress(roundedValue);
                    return;
                }

                valueText.setText(formatted(roundedValue));
                if (syncChips[0] != null) syncChips[0].run();
            }

            @Override
            public void onStartTrackingTouch(SeekBar seekBar) {}

            @Override
            public void onStopTrackingTouch(SeekBar seekBar) {}
        });

        sliderContainer.addView(seekBar, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT));

        if (touch) {
            int[] presets = buildPresets();
            if (presets.length > 0) {
                HorizontalScrollView presetScroll = new HorizontalScrollView(context);
                presetScroll.setHorizontalScrollBarEnabled(false);
                LinearLayout presetRow = new LinearLayout(context);
                presetRow.setOrientation(LinearLayout.HORIZONTAL);
                presetScroll.addView(presetRow);
                LinearLayout.LayoutParams pLp = new LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
                pLp.topMargin = Math.round(12 * density);
                layout.addView(presetScroll, pLp);

                final Button[] chips = new Button[presets.length];
                syncChips[0] = () -> {
                    int progress = seekBar.getProgress();
                    for (int i = 0; i < presets.length; i++) {
                        boolean active = Math.abs(progress - presets[i]) <= Math.max(1, stepSize);
                        GradientDrawable bg = new GradientDrawable();
                        bg.setCornerRadius(999 * density);
                        if (active) {
                            bg.setColor(ContextCompat.getColor(context, R.color.piulink_blue));
                        } else {
                            bg.setColor(ContextCompat.getColor(context, R.color.piulink_surface_secondary));
                            bg.setStroke(Math.max(1, Math.round(density)), ContextCompat.getColor(context, R.color.airbuddy_input_rim));
                        }
                        chips[i].setBackground(bg);
                        chips[i].setTextColor(ContextCompat.getColor(context, active ? R.color.piulink_on_accent : R.color.piulink_text_primary));
                    }
                };

                for (int i = 0; i < presets.length; i++) {
                    final int targetVal = presets[i];
                    Button chip = new Button(context);
                    chip.setText(formatted(targetVal));
                    chip.setAllCaps(false);
                    chip.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f);
                    chip.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
                    chip.setMinWidth(0);
                    chip.setMinimumWidth(0);
                    chip.setMinHeight(Math.round(34 * density));
                    chip.setMinimumHeight(Math.round(34 * density));
                    chip.setPadding(Math.round(12 * density), 0, Math.round(12 * density), 0);
                    chip.setStateListAnimator(null);
                    FluidMotion.installPressSpring(chip);
                    chip.setOnClickListener(v -> seekBar.setProgress(targetVal));
                    LinearLayout.LayoutParams cLp = new LinearLayout.LayoutParams(-2, -2);
                    if (i > 0) cLp.setMarginStart(Math.round(6 * density));
                    presetRow.addView(chip, cLp);
                    chips[i] = chip;
                }
            }
        }

        seekBar.setMax(maxValue);
        if (keyStepSize != 0) {
            seekBar.setKeyProgressIncrement(keyStepSize);
        }
        seekBar.setProgress(currentValue);
        if (syncChips[0] != null) syncChips[0].run();

        return layout;
    }

    private int[] buildPresets() {
        if (PreferenceConfiguration.BITRATE_PREF_STRING.equals(getKey())) {
            return new int[]{10_000, 20_000, 35_000, 60_000, 100_000};
        }
        int span = maxValue - minValue;
        if (span <= 0) return new int[0];
        int[] candidates = {
                minValue + Math.round(span * 0.25f / stepSize) * stepSize,
                minValue + Math.round(span * 0.50f / stepSize) * stepSize,
                minValue + Math.round(span * 0.75f / stepSize) * stepSize,
                maxValue
        };
        return candidates;
    }

    @Override
    protected void onBindDialogView(View v) {
        super.onBindDialogView(v);
        seekBar.setMax(maxValue);
        if (keyStepSize != 0) {
            seekBar.setKeyProgressIncrement(keyStepSize);
        }
        seekBar.setProgress(currentValue);
    }

    @Override
    protected void onSetInitialValue(boolean restore, Object defaultValue)
    {
        super.onSetInitialValue(restore, defaultValue);
        if (restore) {
            currentValue = getPersistedInt(this.defaultValue);
        }
        else {
            currentValue = defaultValue instanceof Integer ? (Integer) defaultValue : this.defaultValue;
        }
    }

    public void setProgress(int progress) {
        this.currentValue = progress;
        if (seekBar != null) {
            seekBar.setProgress(progress);
        }
    }
    public int getProgress() {
        return currentValue;
    }

    private String formatted(int value) {
        String number = divisor == 1 ? Integer.toString(value) : String.format((Locale) null, "%.1f", value / (float) divisor);
        return suffix == null ? number : number + (suffix.length() > 1 ? " " : "") + suffix;
    }

    @Override protected void onBindView(View row) {
        super.onBindView(row);
        MobilePreferenceSheet.value(row, formatted(committedValue()));
        if (row != null) {
            FluidMotion.installPressSpring(row, 0.985f);
        }
    }

    @Override
    public void showDialog(Bundle state) {
        super.showDialog(state);
        AlertDialog dialog = (AlertDialog) getDialog();
        MobilePreferenceSheet.show(dialog);

        Button positiveButton = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
        FluidMotion.installPressSpring(positiveButton);
        positiveButton.setOnClickListener(new OnClickListener() {
            @Override
            public void onClick(View view) {
                int selected = seekBar.getProgress();
                if (callChangeListener(selected)) {
                    currentValue = selected;
                    persistInt(selected);
                    notifyChanged();
                }

                getDialog().dismiss();
            }
        });
    }
    @Override protected void onPrepareDialogBuilder(android.app.AlertDialog.Builder builder) {
        super.onPrepareDialogBuilder(builder);
        com.limelight.utils.TouchDialog.preferenceHeader(builder, this);
    }
}
