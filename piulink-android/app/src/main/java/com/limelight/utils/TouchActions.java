package com.limelight.utils;

import androidx.core.content.ContextCompat;

import android.app.Activity;
import android.app.AlertDialog;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.view.Gravity;
import android.view.Menu;
import android.view.MenuItem;
import android.view.View;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import com.limelight.R;

import java.util.ArrayList;
import java.util.List;
import java.util.function.IntUnaryOperator;

/**
 * AirBuddy-grade frosted action sheet presenting menu items with grouped cards,
 * crisp iconography, separated destructive coral action, and 120Hz spring physics.
 */
public final class TouchActions {
    private TouchActions() {}

    public static void show(Activity activity, CharSequence title, Menu menu, IntUnaryOperator iconFor,
                            int destructiveId, Runnable onDismiss, int... primaryIds) {
        LinearLayout root = new LinearLayout(activity);
        root.setOrientation(LinearLayout.VERTICAL);
        int hPad = dp(activity, 14);
        root.setPadding(hPad, dp(activity, 4), hPad, dp(activity, 14));

        ScrollView scroll = new ScrollView(activity);
        scroll.setVerticalScrollBarEnabled(false);
        scroll.addView(root);

        AlertDialog dialog = new TouchDialog(activity).setTitle(title).setView(scroll).create();

        List<MenuItem> primaryItems = new ArrayList<>();
        List<MenuItem> extraItems = new ArrayList<>();
        List<MenuItem> destructiveItems = new ArrayList<>();

        for (int i = 0; i < menu.size(); i++) {
            MenuItem item = menu.getItem(i);
            if (!item.isVisible()) continue;
            int id = item.getItemId();
            if (id == destructiveId) {
                destructiveItems.add(item);
                continue;
            }
            boolean isPrimary = primaryIds == null || primaryIds.length == 0;
            if (!isPrimary) {
                for (int candidate : primaryIds) {
                    if (candidate == id) {
                        isPrimary = true;
                        break;
                    }
                }
            }
            if (isPrimary) primaryItems.add(item);
            else extraItems.add(item);
        }

        if (primaryItems.isEmpty() && !extraItems.isEmpty()) {
            primaryItems.addAll(extraItems);
            extraItems.clear();
        }

        LinearLayout primaryCard = frostedGroupCard(activity, false);
        for (int i = 0; i < primaryItems.size(); i++) {
            if (i > 0) primaryCard.addView(hairline(activity), -1, 1);
            primaryCard.addView(actionRow(activity, dialog, menu, primaryItems.get(i), iconFor, false));
        }

        if (!extraItems.isEmpty()) {
            if (!primaryItems.isEmpty()) {
                primaryCard.addView(hairline(activity), -1, 1);
            }
            LinearLayout extraGroup = new LinearLayout(activity);
            extraGroup.setOrientation(LinearLayout.VERTICAL);
            extraGroup.setVisibility(View.GONE);
            for (int i = 0; i < extraItems.size(); i++) {
                extraGroup.addView(hairline(activity), -1, 1);
                extraGroup.addView(actionRow(activity, dialog, menu, extraItems.get(i), iconFor, false));
            }
            TextView more = rowView(activity, activity.getText(R.string.dialog_more_actions),
                    R.drawable.ic_settings, false);
            more.setTextColor(ContextCompat.getColor(activity, R.color.piulink_text_secondary));
            more.setOnClickListener(v -> {
                boolean expand = extraGroup.getVisibility() != View.VISIBLE;
                extraGroup.setVisibility(expand ? View.VISIBLE : View.GONE);
                more.setText(expand ? R.string.dialog_fewer_actions : R.string.dialog_more_actions);
                if (expand) {
                    FluidMotion.animateReveal(extraGroup);
                } else {
                    scroll.scrollTo(0, 0);
                }
            });
            primaryCard.addView(more);
            primaryCard.addView(extraGroup);
        }

        if (primaryCard.getChildCount() > 0) {
            root.addView(primaryCard, new LinearLayout.LayoutParams(-1, -2));
        }

        for (MenuItem destructive : destructiveItems) {
            LinearLayout dangerCard = frostedGroupCard(activity, true);
            dangerCard.addView(actionRow(activity, dialog, menu, destructive, iconFor, true));
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-1, -2);
            lp.topMargin = dp(activity, root.getChildCount() > 0 ? 10 : 0);
            root.addView(dangerCard, lp);
        }

        if (onDismiss != null) dialog.setOnDismissListener(d -> onDismiss.run());
        dialog.show();
    }

    private static LinearLayout frostedGroupCard(Activity activity, boolean destructive) {
        LinearLayout card = new LinearLayout(activity);
        card.setOrientation(LinearLayout.VERTICAL);
        GradientDrawable bg = new GradientDrawable();
        bg.setColor(ContextCompat.getColor(activity, destructive ? R.color.piulink_danger_fill : R.color.airbuddy_input_fill));
        bg.setCornerRadius(dp(activity, 16));
        bg.setStroke(Math.max(1, dp(activity, 1)),
                ContextCompat.getColor(activity, destructive ? R.color.piulink_danger_rim : R.color.airbuddy_input_rim));
        card.setBackground(bg);
        card.setClipToOutline(true);
        return card;
    }

    private static View hairline(Activity activity) {
        View line = new View(activity);
        line.setBackgroundColor(ContextCompat.getColor(activity, R.color.airbuddy_inner_divider));
        return line;
    }

    private static TextView actionRow(Activity activity, AlertDialog dialog, Menu menu,
                                      MenuItem item, IntUnaryOperator iconFor, boolean destructive) {
        int id = item.getItemId();
        CharSequence label = item.getTitle();
        if (item.isCheckable()) {
            label = activity.getString(item.isChecked() ? R.string.dialog_option_on : R.string.dialog_option_off, label);
        }
        int iconRes = iconFor != null ? iconFor.applyAsInt(id) : 0;
        TextView row = rowView(activity, label, iconRes, destructive);
        row.setEnabled(item.isEnabled());
        row.setAlpha(item.isEnabled() ? 1f : 0.45f);
        row.setOnClickListener(v -> {
            dialog.dismiss();
            menu.performIdentifierAction(id, 0);
        });
        return row;
    }

    private static TextView rowView(Activity activity, CharSequence title, int icon, boolean destructive) {
        Button row = new Button(activity, null, android.R.attr.borderlessButtonStyle);
        row.setText(title);
        row.setAllCaps(false);
        row.setGravity(Gravity.START | Gravity.CENTER_VERTICAL);
        row.setTextSize(15.5f);
        row.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        int textColor = ContextCompat.getColor(activity, destructive ? R.color.piulink_danger : R.color.home_ink);
        row.setTextColor(textColor);
        row.setMinHeight(dp(activity, 52));
        row.setMinimumHeight(dp(activity, 52));
        row.setPaddingRelative(dp(activity, 16), dp(activity, 6), dp(activity, 16), dp(activity, 6));
        row.setBackgroundResource(R.drawable.bg_dialog_choice);
        row.setStateListAnimator(null);
        if (icon != 0) {
            Drawable raw = activity.getDrawable(icon);
            if (raw != null) {
                Drawable drawable = raw.mutate();
                drawable.setTint(ContextCompat.getColor(activity, destructive ? R.color.piulink_danger : R.color.piulink_text_secondary));
                drawable.setBounds(0, 0, dp(activity, 20), dp(activity, 20));
                row.setCompoundDrawablesRelative(drawable, null, null, null);
                row.setCompoundDrawablePadding(dp(activity, 14));
            }
        }
        FluidMotion.installPressSpring(row, 0.978f);
        return row;
    }

    private static int dp(Activity a, int n) { return TouchDialog.dp(a, n); }
}
