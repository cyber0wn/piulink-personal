package com.limelight.piulink;

import androidx.core.content.ContextCompat;

import android.app.AlertDialog;
import android.content.Context;
import android.graphics.Typeface;
import android.preference.Preference;
import android.preference.PreferenceManager;
import android.util.AttributeSet;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.widget.ArrayAdapter;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import com.limelight.R;
import com.limelight.utils.FluidMotion;
import com.limelight.utils.TouchDialog;

import java.util.ArrayList;
import java.util.List;
import java.util.function.IntConsumer;

public final class StreamKeysPreference extends Preference {
    public StreamKeysPreference(Context context, AttributeSet attrs) { super(context, attrs); }

    public static void editShortcuts(Context context, Runnable changed) {
        StreamKeysPreference editor = new StreamKeysPreference(context, null);
        editor.setTitle(R.string.edit_shortcuts);
        editor.showShortcutEditor(changed);
    }

    @Override protected void onClick() {
        if ("edit_shortcut_rail_chords".equals(getKey())) showShortcutEditor(() -> {});
        else new KeyMappingEditor(getContext()).show();
    }

    private void showShortcutEditor(Runnable changed) {
        Context ctx = getContext();
        KeyboardCustomization config = new KeyboardCustomization(PreferenceManager.getDefaultSharedPreferences(ctx));
        ArrayList<Integer> choices = new ArrayList<>(KeyboardCustomization.KEYS);
        choices.removeIf(key -> KeyboardCustomization.modifier(key) != 0);
        LinearLayout form = new LinearLayout(ctx);
        form.setOrientation(LinearLayout.VERTICAL);
        int inset = (int) (20 * ctx.getResources().getDisplayMetrics().density);
        form.setPadding(inset, inset / 2, inset, inset / 2);

        List<String> sources = new ArrayList<>();
        String[] names = ctx.getResources().getStringArray(R.array.edit_chord_names);
        for (int i = 0; i < names.length; i++) {
            String id = KeyboardCustomization.ACTIONS[i];
            sources.add(names[i] + " · " + KeyboardCustomization.label(config.chord(id)));
        }

        ArrayList<String> labels = new ArrayList<>();
        for (int key : choices) labels.add(KeyboardCustomization.label(key));

        ArrayList<String> positions = new ArrayList<>();
        for (int i = 1; i <= KeyboardCustomization.ACTIONS.length; i++) positions.add(String.valueOf(i));

        int[] sourceIndex = {0};
        int[] targetIndex = {0};
        int[] posIndex = {0};

        CheckBox[] modifiers = new CheckBox[4];
        String[] modifierNames = {"Ctrl", "Alt", "Shift", "Win"};
        int[] masks = {2, 4, 1, 8};

        Button[] targetButtonRef = new Button[1];
        Runnable[] refreshPosChipsRef = new Runnable[1];

        Runnable syncFromSource = () -> {
            String actionId = KeyboardCustomization.ACTIONS[sourceIndex[0]];
            posIndex[0] = Math.max(0, config.shortcutOrder().indexOf(actionId));
            ShortcutChord chord = config.chord(actionId);
            targetIndex[0] = Math.max(0, choices.indexOf(chord.getKeyCode()));
            if (targetButtonRef[0] != null) {
                targetButtonRef[0].setText(labels.get(targetIndex[0]));
            }
            if (refreshPosChipsRef[0] != null) {
                refreshPosChipsRef[0].run();
            }
            for (int i = 0; i < modifiers.length; i++) {
                modifiers[i].setChecked((chord.getModifiers() & masks[i]) != 0);
            }
        };

        selectButton(form, R.string.edit_button, sources, sourceIndex, next -> {
            sourceIndex[0] = next;
            syncFromSource.run();
        });
        targetButtonRef[0] = selectButton(form, R.string.edit_remote_key, labels, targetIndex, next -> targetIndex[0] = next);
        refreshPosChipsRef[0] = selectPositionChips(form, R.string.shortcut_position, positions, posIndex);

        addHelp(form, R.string.why_editor_mods);
        LinearLayout group = new LinearLayout(ctx);
        group.setOrientation(LinearLayout.HORIZONTAL);
        LinearLayout.LayoutParams groupLp = new LinearLayout.LayoutParams(-1, -2);
        groupLp.topMargin = dp(6);
        form.addView(group, groupLp);

        for (int i = 0; i < modifiers.length; i++) {
            CheckBox pill = new CheckBox(ctx);
            pill.setText(modifierNames[i]);
            pill.setButtonDrawable(null);
            pill.setGravity(Gravity.CENTER);
            pill.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13.5f);
            pill.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
            pill.setTextColor(ContextCompat.getColor(ctx, R.color.piulink_text_primary));
            pill.setBackgroundResource(R.drawable.bg_sheet_choice_pill);
            pill.setMinHeight(dp(42));
            FluidMotion.installPressSpring(pill);
            modifiers[i] = pill;
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, -2, 1);
            if (i > 0) lp.setMarginStart(dp(6));
            group.addView(pill, lp);
        }

        syncFromSource.run();

        ScrollView scroll = new ScrollView(ctx);
        scroll.addView(form);
        new TouchDialog(ctx).setTitle(getTitle()).setView(scroll)
            .setNegativeButton(android.R.string.cancel, null)
            .setNeutralButton(R.string.edit_restore_key, (d, w) -> {
                int index = sourceIndex[0];
                String id = KeyboardCustomization.ACTIONS[index];
                ShortcutChord original = ShortcutChord.forAction(id);
                config.setChord(id, original.getKeyCode(), original.getModifiers());
                config.moveShortcut(id, index);
                changed.run();
            })
            .setPositiveButton(android.R.string.ok, (d, w) -> {
                int index = sourceIndex[0];
                int code = choices.get(targetIndex[0]);
                byte mods = 0;
                for (int i = 0; i < modifiers.length; i++) if (modifiers[i].isChecked()) mods |= masks[i];
                config.setChord(KeyboardCustomization.ACTIONS[index], code, mods);
                config.moveShortcut(KeyboardCustomization.ACTIONS[index], posIndex[0]);
                changed.run();
            }).show();
    }

    private void addHelp(LinearLayout form, int message) {
        LinearLayout header = new LinearLayout(getContext());
        header.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-1, -2);
        lp.topMargin = dp(12);
        TextView title = new TextView(getContext());
        title.setText("Ctrl / Alt / Shift / Win");
        title.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f);
        title.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        title.setTextColor(ContextCompat.getColor(getContext(), R.color.piulink_text_secondary));
        header.addView(title);
        form.addView(header, lp);
        addHelp(header, title.getText(), message);
    }

    private void addHelp(LinearLayout header, CharSequence title, int message) {
        Button button = new Button(getContext(), null, android.R.attr.borderlessButtonStyle);
        button.setText("?");
        button.setTextColor(ContextCompat.getColor(getContext(), R.color.piulink_text_secondary));
        button.setMinWidth(0);
        button.setMinimumWidth(0);
        button.setMinHeight(dp(36));
        button.setMinimumHeight(dp(36));
        button.setPadding(dp(8), 0, dp(8), 0);
        button.setContentDescription(getContext().getString(R.string.setting_help_label));
        header.addView(button);
        button.setOnClickListener(v -> SettingHelpButton.show(v, title, message));
    }

    private Button selectButton(LinearLayout form, int title, List<String> entries, int[] selected, IntConsumer onChosen) {
        Context ctx = getContext();
        TextView label = new TextView(ctx);
        label.setText(title);
        label.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f);
        label.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        label.setTextColor(ContextCompat.getColor(ctx, R.color.piulink_text_secondary));
        LinearLayout header = new LinearLayout(ctx);
        header.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams hLp = new LinearLayout.LayoutParams(-1, -2);
        hLp.topMargin = form.getChildCount() == 0 ? 0 : dp(10);
        header.addView(label);
        form.addView(header, hLp);
        if (title != R.string.shortcut_position) {
            addHelp(header, label.getText(), title == R.string.edit_remote_key ? R.string.why_editor_target : R.string.why_editor_source);
        }

        Button selector = new Button(ctx);
        selector.setAllCaps(false);
        selector.setGravity(Gravity.START | Gravity.CENTER_VERTICAL);
        selector.setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f);
        selector.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        selector.setTextColor(ContextCompat.getColor(ctx, R.color.piulink_text_primary));
        selector.setBackgroundResource(R.drawable.bg_text_field);
        selector.setMinHeight(dp(48));
        selector.setPaddingRelative(dp(16), dp(10), dp(14), dp(10));
        selector.setCompoundDrawablesRelativeWithIntrinsicBounds(0, 0, R.drawable.ic_section_next, 0);
        selector.setContentDescription(ctx.getString(title));
        selector.setStateListAnimator(null);
        if (!entries.isEmpty()) {
            selector.setText(entries.get(Math.max(0, Math.min(selected[0], entries.size() - 1))));
        }
        FluidMotion.installPressSpring(selector);
        selector.setOnClickListener(v -> {
            ArrayAdapter<String> adapter = new ArrayAdapter<>(ctx, R.layout.detail_sheet_option, entries);
            AlertDialog sheet = new TouchDialog(ctx)
                    .setTitle(title)
                    .setSingleChoiceItems(adapter, selected[0], (d, which) -> {
                        if (which >= 0 && which < entries.size()) {
                            selected[0] = which;
                            selector.setText(entries.get(which));
                            onChosen.accept(which);
                        }
                        d.dismiss();
                    }).create();
            sheet.show();
            if (sheet.getListView() != null) {
                int gap = dp(7);
                int pad = dp(14);
                sheet.getListView().setDivider(new android.graphics.drawable.ColorDrawable(0));
                sheet.getListView().setDividerHeight(gap);
                sheet.getListView().setPadding(pad, gap / 2, pad, pad);
                sheet.getListView().setClipToPadding(false);
                FluidMotion.installListRowSprings(sheet.getListView());
            }
        });
        LinearLayout.LayoutParams bLp = new LinearLayout.LayoutParams(-1, -2);
        bLp.topMargin = dp(4);
        form.addView(selector, bLp);
        return selector;
    }

    private Runnable selectPositionChips(LinearLayout form, int title, List<String> positions, int[] selected) {
        Context ctx = getContext();
        TextView label = new TextView(ctx);
        label.setText(title);
        label.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f);
        label.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        label.setTextColor(ContextCompat.getColor(ctx, R.color.piulink_text_secondary));
        LinearLayout.LayoutParams lLp = new LinearLayout.LayoutParams(-1, -2);
        lLp.topMargin = dp(12);
        form.addView(label, lLp);

        HorizontalScrollView scroll = new HorizontalScrollView(ctx);
        scroll.setHorizontalScrollBarEnabled(false);
        LinearLayout row = new LinearLayout(ctx);
        row.setOrientation(LinearLayout.HORIZONTAL);
        scroll.addView(row);
        LinearLayout.LayoutParams sLp = new LinearLayout.LayoutParams(-1, -2);
        sLp.topMargin = dp(6);
        form.addView(scroll, sLp);

        Button[] chips = new Button[positions.size()];
        Runnable refresh = () -> {
            float density = ctx.getResources().getDisplayMetrics().density;
            for (int i = 0; i < chips.length; i++) {
                boolean active = i == selected[0];
                android.graphics.drawable.GradientDrawable bg = new android.graphics.drawable.GradientDrawable();
                bg.setCornerRadius(999 * density);
                if (active) {
                    bg.setColor(ContextCompat.getColor(ctx, R.color.piulink_blue));
                } else {
                    bg.setColor(ContextCompat.getColor(ctx, R.color.piulink_surface_secondary));
                    bg.setStroke(Math.max(1, Math.round(density)), ContextCompat.getColor(ctx, R.color.airbuddy_input_rim));
                }
                chips[i].setBackground(bg);
                chips[i].setTextColor(ContextCompat.getColor(ctx, active ? R.color.piulink_on_accent : R.color.piulink_text_primary));
            }
        };
        for (int i = 0; i < positions.size(); i++) {
            final int index = i;
            Button chip = new Button(ctx);
            chip.setText(positions.get(i));
            chip.setAllCaps(false);
            chip.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13.5f);
            chip.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
            chip.setMinWidth(dp(40));
            chip.setMinimumWidth(dp(40));
            chip.setMinHeight(dp(38));
            chip.setMinimumHeight(dp(38));
            chip.setPadding(dp(12), 0, dp(12), 0);
            chip.setStateListAnimator(null);
            FluidMotion.installPressSpring(chip);
            chip.setOnClickListener(v -> {
                selected[0] = index;
                refresh.run();
            });
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-2, -2);
            if (i > 0) lp.setMarginStart(dp(6));
            row.addView(chip, lp);
            chips[i] = chip;
        }
        refresh.run();
        return refresh;
    }

    private int dp(int n) {
        return Math.round(n * getContext().getResources().getDisplayMetrics().density);
    }
}
