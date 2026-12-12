package com.limelight.piulink;

import androidx.core.content.ContextCompat;

import android.content.Context;
import android.graphics.Rect;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.preference.Preference;
import android.util.AttributeSet;
import android.view.Gravity;
import android.view.View;
import android.view.ViewParent;
import android.view.ViewGroup;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.PopupWindow;
import android.widget.ScrollView;
import android.widget.TextView;
import com.limelight.R;

/** A focusable help bubble anchored to the setting that opened it. */
public final class SettingHelpButton extends TextView {
    public SettingHelpButton(Context context, AttributeSet attrs) {
        super(context, attrs);
        setText("?");
        setTextSize(15);
        setGravity(Gravity.CENTER);
        setContentDescription(context.getString(R.string.setting_help_label));
        setFocusable(false); // The enclosing Preference still handles row and keyboard activation.
        setOnClickListener(v -> {
            ViewParent parent = getParent();
            while (parent instanceof View && !(parent instanceof ListView)) parent = parent.getParent();
            if (!(parent instanceof ListView)) return;
            ListView list = (ListView)parent;
            int position = list.getPositionForView(this);
            if (position == ListView.INVALID_POSITION) return;
            Object entry = list.getItemAtPosition(position);
            if (!(entry instanceof Preference)) return;
            Preference setting = (Preference)entry;
            int message = SettingExplanations.forKey(setting.getKey());
            if (message != 0) show(this, setting.getTitle(), message);
        });
    }

    static void show(View anchor, CharSequence title, int message) {
        Context context = anchor.getContext();
        float density = context.getResources().getDisplayMetrics().density;
        Rect frame = new Rect();
        anchor.getWindowVisibleDisplayFrame(frame);
        int inset = Math.round(16 * density);
        int width = Math.min(Math.round(286 * density), frame.width() - 2 * inset);
        if (width <= 0 || !anchor.isAttachedToWindow()) return;

        LinearLayout content = new LinearLayout(context);
        content.setOrientation(LinearLayout.VERTICAL);
        content.setPadding(inset, inset, inset, inset);
        TextView caption = new TextView(context);
        caption.setText(title);
        caption.setTextSize(15);
        caption.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        caption.setTextColor(ContextCompat.getColor(context, R.color.piulink_text_primary));
        content.addView(caption);
        TextView body = new TextView(context);
        body.setText(message);
        body.setTextSize(14);
        body.setLineSpacing(2 * density, 1);
        body.setPadding(0, Math.round(6 * density), 0, 0);
        body.setTextColor(ContextCompat.getColor(context, R.color.piulink_text_secondary));
        content.addView(body);

        GradientDrawable surface = new GradientDrawable();
        surface.setColor(ContextCompat.getColor(context, R.color.piulink_surface_secondary));
        surface.setCornerRadius(12 * density);
        surface.setStroke(Math.max(1, Math.round(density)), ContextCompat.getColor(context, R.color.piulink_divider));
        ScrollView scroll = new ScrollView(context);
        scroll.addView(content);
        PopupWindow popup = new PopupWindow(scroll, width, ViewGroup.LayoutParams.WRAP_CONTENT, true);
        popup.setBackgroundDrawable(surface);
        popup.setElevation(6 * density);
        popup.setOutsideTouchable(true);
        popup.setInputMethodMode(PopupWindow.INPUT_METHOD_NOT_NEEDED);
        content.measure(MeasureSpec.makeMeasureSpec(width, MeasureSpec.EXACTLY), MeasureSpec.UNSPECIFIED);
        popup.setHeight(Math.min(content.getMeasuredHeight(), Math.max(inset, popup.getMaxAvailableHeight(anchor) - inset)));
        popup.showAsDropDown(anchor, 0, 0, Gravity.END);
        body.announceForAccessibility(title + "。 " + body.getText());
    }
}
