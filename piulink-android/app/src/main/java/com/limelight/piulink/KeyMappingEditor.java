package com.limelight.piulink;

import androidx.core.content.ContextCompat;

import android.app.AlertDialog;
import android.content.Context;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.preference.PreferenceManager;
import android.text.Editable;
import android.text.TextWatcher;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.widget.ArrayAdapter;
import android.widget.Button;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.TextView;

import com.limelight.R;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.function.IntConsumer;

final class KeyMappingEditor {
    private final Context context;
    private final KeyboardCustomization config;
    private final ArrayAdapter<Integer> mappings;
    private FrameLayout mappingBody;

    KeyMappingEditor(Context context) {
        this.context = context;
        config = new KeyboardCustomization(PreferenceManager.getDefaultSharedPreferences(context));
        mappings = new ArrayAdapter<Integer>(context, android.R.layout.simple_list_item_1) {
            @Override public View getView(int position, View convertView, ViewGroup parent) {
                LinearLayout row = new LinearLayout(context);
                row.setGravity(Gravity.CENTER_VERTICAL);
                row.setPadding(dp(8), dp(7), dp(8), dp(7));
                row.setMinimumHeight(dp(50));
                int source = getItem(position);
                row.addView(keyCap(source), new LinearLayout.LayoutParams(0, -2, 1));
                TextView arrow = text("→");
                arrow.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
                arrow.setPadding(dp(10), 0, dp(10), 0);
                row.addView(arrow);
                row.addView(keyCap(config.target(source)), new LinearLayout.LayoutParams(0, -2, 1));
                row.setContentDescription(context.getString(R.string.mapping_row_description,
                        KeyboardCustomization.label(source), KeyboardCustomization.label(config.target(source))));
                return row;
            }
        };
    }

    void show() {
        LinearLayout content = column();
        mappingBody = new FrameLayout(context);
        ListView list = new ListView(context);
        list.setAdapter(mappings);
        list.setOnItemClickListener((parent, row, position, id) -> edit(mappings.getItem(position)));
        mappingBody.addView(list, new FrameLayout.LayoutParams(-1, -1));
        TextView empty = text(context.getString(R.string.mapping_empty));
        empty.setGravity(Gravity.CENTER);
        empty.setPadding(dp(16), 0, dp(16), 0);
        mappingBody.addView(empty, new FrameLayout.LayoutParams(-1, -1));
        list.setEmptyView(empty);
        content.addView(mappingBody, new LinearLayout.LayoutParams(-1, -2));
        refresh();
        AlertDialog dialog = new com.limelight.utils.TouchDialog(context)
                .setTitle(R.string.edit_key_mapping)
                .setView(content)
                .setNegativeButton(android.R.string.cancel, null)
                .setPositiveButton(R.string.mapping_add, null)
                .create();
        dialog.setOnShowListener(ignored ->
                dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> edit(KeyEvent.KEYCODE_UNKNOWN)));
        dialog.show();
    }

    private void refresh() {
        mappings.clear();
        mappings.addAll(config.mappedKeys());
        float scale = context.getResources().getConfiguration().fontScale;
        int rows = mappings.getCount();
        int height = rows == 0 ? dp(84) : dp(Math.round(rows * 54 * Math.max(1f, scale)));
        ViewGroup.LayoutParams params = mappingBody.getLayoutParams();
        params.height = Math.min(height, listHeight());
        mappingBody.setLayoutParams(params);
    }

    private void edit(int original) {
        boolean adding = original == KeyEvent.KEYCODE_UNKNOWN;
        int[] selected = {original, adding ? KeyEvent.KEYCODE_UNKNOWN : config.target(original)};
        LinearLayout form = column();
        Button source = field(form, R.string.edit_local_key, selected[0]);
        Button target = field(form, R.string.edit_remote_key, selected[1]);
        TextView error = text("");
        error.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        form.addView(error);
        source.setOnClickListener(v -> pick(R.string.edit_local_key, key -> setSelection(source, selected, 0, key, error)));
        target.setOnClickListener(v -> pick(R.string.edit_remote_key, key -> setSelection(target, selected, 1, key, error)));

        AlertDialog.Builder builder = new com.limelight.utils.TouchDialog(context)
                .setTitle(adding ? R.string.mapping_add : R.string.mapping_edit)
                .setView(form)
                .setNegativeButton(android.R.string.cancel, null)
                .setPositiveButton(R.string.mapping_save, null);
        if (!adding) {
            builder.setNeutralButton(R.string.mapping_remove, (d, button) -> {
                config.saveMapping(original, original, original);
                refresh();
            });
        }
        AlertDialog dialog = builder.create();
        dialog.setOnShowListener(ignored -> dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            int from = selected[0];
            int to = selected[1];
            if (from == KeyEvent.KEYCODE_UNKNOWN || to == KeyEvent.KEYCODE_UNKNOWN) {
                error.setText(R.string.mapping_choose_both);
            } else if (from == to) {
                error.setText(R.string.mapping_same_key);
            } else if (from != original && config.target(from) != from) {
                error.setText(R.string.mapping_already_set);
            } else {
                config.saveMapping(original, from, to);
                refresh();
                dialog.dismiss();
            }
        }));
        dialog.show();
    }

    private void pick(int title, IntConsumer chosen) {
        LinearLayout content = column();
        EditText search = new EditText(context);
        search.setSingleLine();
        search.setHint(R.string.mapping_search);
        search.setBackgroundResource(R.drawable.bg_text_field);
        search.setTextColor(ContextCompat.getColor(context, R.color.piulink_text_primary));
        search.setHintTextColor(ContextCompat.getColor(context, R.color.piulink_text_secondary));
        search.setPadding(dp(16), dp(12), dp(16), dp(12));
        content.addView(search);
        ListView list = new ListView(context);
        list.setDivider(null);
        List<Integer> matching = new ArrayList<>(KeyboardCustomization.KEYS);
        ArrayAdapter<String> adapter = new ArrayAdapter<>(context, android.R.layout.simple_list_item_1);
        list.setAdapter(adapter);
        com.limelight.utils.FluidMotion.installListRowSprings(list);
        LinearLayout.LayoutParams listLp = new LinearLayout.LayoutParams(-1, listHeight());
        listLp.topMargin = dp(8);
        content.addView(list, listLp);
        Runnable filter = () -> {
            String query = search.getText().toString().trim().toLowerCase(Locale.ROOT);
            matching.clear();
            adapter.clear();
            for (int key : KeyboardCustomization.KEYS) {
                String label = KeyboardCustomization.label(key);
                if (label.toLowerCase(Locale.ROOT).contains(query)) {
                    matching.add(key);
                    adapter.add(label);
                }
            }
        };
        search.addTextChangedListener(new TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
            @Override public void onTextChanged(CharSequence s, int start, int before, int count) { filter.run(); }
            @Override public void afterTextChanged(Editable s) {}
        });
        filter.run();

        AlertDialog dialog = new com.limelight.utils.TouchDialog(context).setTitle(title).setView(content)
                .setNegativeButton(android.R.string.cancel, null).create();
        list.setOnItemClickListener((parent, view, position, id) -> {
            chosen.accept(matching.get(position));
            dialog.dismiss();
        });
        dialog.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN);
        dialog.show();
    }

    private Button field(LinearLayout form, int label, int selected) {
        TextView caption = text(context.getString(label));
        caption.setTypeface(null, Typeface.BOLD);
        caption.setPadding(0, dp(8), 0, 0);
        form.addView(caption);
        Button button = new Button(context);
        button.setAllCaps(false);
        button.setBackgroundResource(R.drawable.bg_text_field);
        button.setTextColor(ContextCompat.getColor(context, R.color.piulink_text_primary));
        button.setGravity(Gravity.START | Gravity.CENTER_VERTICAL);
        button.setPaddingRelative(dp(16), dp(10), dp(14), dp(10));
        button.setCompoundDrawablesRelativeWithIntrinsicBounds(0, 0, R.drawable.ic_section_next, 0);
        button.setStateListAnimator(null);
        com.limelight.utils.FluidMotion.installPressSpring(button);
        button.setId(View.generateViewId());
        caption.setLabelFor(button.getId());
        button.setText(keyLabel(selected));
        form.addView(button, new LinearLayout.LayoutParams(-1, -2));
        return button;
    }

    private void setSelection(Button button, int[] selected, int index, int key, TextView error) {
        selected[index] = key;
        button.setText(keyLabel(key));
        error.setText("");
    }

    private String keyLabel(int key) {
        return key == KeyEvent.KEYCODE_UNKNOWN ? context.getString(R.string.mapping_choose_key)
                : KeyboardCustomization.label(key);
    }

    private LinearLayout column() {
        LinearLayout layout = new LinearLayout(context);
        layout.setOrientation(LinearLayout.VERTICAL);
        layout.setPadding(dp(20), dp(8), dp(20), dp(4));
        return layout;
    }

    private TextView keyCap(int key) {
        TextView view = text(KeyboardCustomization.label(key));
        view.setPadding(dp(8), dp(6), dp(8), dp(6));
        view.setGravity(Gravity.CENTER);
        int textColor = view.getCurrentTextColor() & 0x00ffffff;
        GradientDrawable background = new GradientDrawable();
        background.setColor(0x19000000 | textColor);
        background.setCornerRadius(dp(8));
        view.setBackground(background);
        return view;
    }

    private TextView text(String value) {
        TextView view = new TextView(context);
        view.setText(value);
        view.setTextSize(15);
        return view;
    }

    private int listHeight() {
        return dp(Math.min(360, context.getResources().getConfiguration().screenHeightDp / 2));
    }

    private int dp(int value) {
        return Math.round(value * context.getResources().getDisplayMetrics().density);
    }
}
