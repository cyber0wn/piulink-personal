package com.limelight.preferences;

import android.app.AlertDialog;
import android.content.Context;
import android.graphics.Typeface;
import android.preference.ListPreference;
import android.util.AttributeSet;
import android.util.TypedValue;
import android.view.View;
import android.view.ViewGroup;
import android.widget.ArrayAdapter;
import android.widget.Button;
import android.widget.CheckedTextView;
import android.widget.LinearLayout;

import androidx.core.content.ContextCompat;

import com.limelight.R;
import com.limelight.piulink.FeaturedSettingView;
import com.limelight.piulink.QualityModeBar;
import com.limelight.utils.FluidMotion;
import com.limelight.utils.UiHelper;

/**
 * A ListPreference that renders 2-5 options inline as a spring-gliding AirBuddy segmented capsule
 * (eliminating unnecessary dropdowns/modals), and uses frosted choice pills for larger lists.
 */
public class TvListPreference extends ListPreference {
    public TvListPreference(Context context, AttributeSet attrs) {
        super(context, attrs);
    }

    public TvListPreference(Context context) {
        super(context);
    }

    private boolean usesInlineSegments() {
        CharSequence[] entries = getEntries();
        CharSequence[] values = getEntryValues();
        return UiHelper.isTouchscreenClient(getContext())
                && entries != null && values != null
                && entries.length == values.length
                && entries.length >= 2 && entries.length <= 4;
    }

    @Override
    protected void onClick() {
        if (usesInlineSegments()) {
            CharSequence[] values = getEntryValues();
            if (values != null && values.length > 0) {
                int current = findIndexOfValue(getValue());
                int next = (current + 1) % values.length;
                chooseValue(values[next].toString());
            }
            return;
        }
        super.onClick();
    }

    @Override protected void onBindView(View view) {
        super.onBindView(view);
        if (view instanceof FeaturedSettingView) {
            ((FeaturedSettingView) view).bind(this);
            return;
        }
        MobilePreferenceSheet.value(view, getEntry());
        if (view != null) {
            FluidMotion.installPressSpring(view, 0.985f);
            QualityModeBar inlineBar = view.findViewById(R.id.detailInlineModes);
            if (inlineBar != null) {
                if (usesInlineSegments()) {
                    bindInlineSegments(view, inlineBar);
                } else {
                    inlineBar.setVisibility(View.GONE);
                }
            }
        }
    }

    private void bindInlineSegments(View row, QualityModeBar inlineBar) {
        CharSequence[] entries = getEntries();
        CharSequence[] values = getEntryValues();
        inlineBar.setVisibility(View.VISIBLE);
        inlineBar.setAlpha(isEnabled() ? 1f : 0.42f);

        View widgetFrame = row.findViewById(android.R.id.widget_frame);
        if (widgetFrame != null) {
            widgetFrame.setVisibility(View.GONE);
        }

        boolean needsRebuild = inlineBar.getChildCount() != entries.length;
        if (!needsRebuild) {
            for (int i = 0; i < entries.length; i++) {
                View child = inlineBar.getChildAt(i);
                if (!(child instanceof Button) || !compactLabel(entries[i]).equals(((Button) child).getText().toString())) {
                    needsRebuild = true;
                    break;
                }
            }
        }

        if (needsRebuild) {
            inlineBar.removeAllViews();
            for (int i = 0; i < entries.length; i++) {
                final String optionValue = values[i].toString();
                Button seg = new Button(getContext());
                seg.setText(compactLabel(entries[i]));
                seg.setContentDescription(entries[i]);
                seg.setAllCaps(false);
                seg.setMinWidth(0);
                seg.setMinimumWidth(0);
                seg.setMinimumHeight(dp(40));
                seg.setPadding(dp(6), dp(2), dp(6), dp(2));
                seg.setSingleLine(true);
                seg.setEllipsize(android.text.TextUtils.TruncateAt.END);
                seg.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f);
                seg.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
                seg.setTextColor(ContextCompat.getColorStateList(getContext(), R.color.settings_mode_text));
                seg.setStateListAnimator(null);
                seg.setBackgroundResource(R.drawable.bg_settings_mode);
                FluidMotion.installPressSpring(seg);
                seg.setOnClickListener(v -> {
                    if (!isEnabled()) return;
                    if (!optionValue.equals(getValue())) {
                        chooseValue(optionValue);
                    }
                });
                inlineBar.addView(seg, new LinearLayout.LayoutParams(0, -2, 1f));
            }
        }

        for (int i = 0; i < inlineBar.getChildCount(); i++) {
            inlineBar.getChildAt(i).setEnabled(isEnabled());
        }
        int selected = Math.max(0, findIndexOfValue(getValue()));
        inlineBar.select(selected, true);
    }

    private static String compactLabel(CharSequence full) {
        if (full == null) return "";
        String s = full.toString().trim();
        int paren = s.indexOf('（');
        if (paren > 0) s = s.substring(0, paren).trim();
        int asciiParen = s.indexOf(" (");
        if (asciiParen > 0) s = s.substring(0, asciiParen).trim();
        return s;
    }

    @Override protected void showDialog(android.os.Bundle state) {
        super.showDialog(state);
        MobilePreferenceSheet.show((AlertDialog) getDialog());
    }

    public void chooseValue(String value) {
        if (isEnabled() && findIndexOfValue(value) >= 0 && callChangeListener(value)) setValue(value);
    }

    @Override
    protected void onPrepareDialogBuilder(AlertDialog.Builder builder) {
        com.limelight.utils.TouchDialog.preferenceHeader(builder, this);
        CharSequence[] entries = getEntries();
        CharSequence[] values = getEntryValues();
        if (entries == null || values == null) {
            super.onPrepareDialogBuilder(builder);
            return;
        }

        boolean touch = UiHelper.isTouchscreenClient(getContext());
        ArrayAdapter<CharSequence> adapter = new ArrayAdapter<CharSequence>(
                getContext(), touch ? R.layout.detail_sheet_option : android.R.layout.select_dialog_singlechoice, entries) {
            @Override
            public View getView(int position, View convertView, ViewGroup parent) {
                CheckedTextView view = (CheckedTextView) super.getView(position, convertView, parent);
                if (touch) {
                    FluidMotion.installPressSpring(view, 0.98f);
                    return view;
                }
                view.setTextColor(ContextCompat.getColor(getContext(), R.color.piulink_text_primary));
                view.setTextSize(18);
                view.setMinHeight(dp(64));
                view.setPadding(dp(24), 0, dp(24), 0);
                view.setBackgroundResource(R.drawable.bg_dialog_choice);
                return view;
            }
        };

        int selected = findIndexOfValue(getValue());
        builder.setSingleChoiceItems(adapter, selected, (dialog, which) -> {
            if (which >= 0 && which < values.length) {
                String value = values[which].toString();
                chooseValue(value);
            }
            dialog.dismiss();
        });
        builder.setPositiveButton(null, null);
    }

    private int dp(int value) {
        return Math.round(value * getContext().getResources().getDisplayMetrics().density);
    }
}
