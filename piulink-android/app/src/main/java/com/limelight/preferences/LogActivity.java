package com.limelight.preferences;

import androidx.core.content.ContextCompat;

import com.limelight.utils.TouchDialog;

import com.limelight.utils.ThemedActivity;
import android.app.AlertDialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.res.Configuration;
import android.os.Bundle;
import android.text.Editable;
import android.text.InputFilter;
import android.text.InputType;
import android.text.TextWatcher;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.inputmethod.EditorInfo;
import android.widget.Button;
import android.widget.EditText;

import com.limelight.DiagnosticReport;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import com.limelight.LimeLog;
import com.limelight.R;
import com.limelight.utils.UiHelper;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;


public final class LogActivity extends ThemedActivity {
    private static final String STATE_DESCRIPTION = "upload_description";
    private static final String STATE_FILE_INDEX = "log_file_index";
    private static final String STATE_PAGE_INDEX = "log_page_index";

    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private LinearLayout root;
    private LinearLayout controlsHost;
    private LinearLayout actions;
    private LinearLayout navigation;
    private TextView summary;
    private TextView logText;
    private Button older, newer, refresh, copy, clear, upload;
    private ScrollView scroll;
    private LogPages pages;
    private AlertDialog activeDialog;
    private int pad;
    private boolean hasUploadStatus;
    private String uploadDescription = "";
    private int restoredFileIndex = -1;
    private long restoredPageIndex = -1;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        UiHelper.setLocale(this);
        setTitle(R.string.view_logs_title);
        if (savedInstanceState != null) {
            uploadDescription = savedInstanceState.getString(STATE_DESCRIPTION, "");
            restoredFileIndex = savedInstanceState.getInt(STATE_FILE_INDEX, -1);
            restoredPageIndex = savedInstanceState.getLong(STATE_PAGE_INDEX, -1L);
        }

        pad = Math.round(16 * getResources().getDisplayMetrics().density);
        root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(pad, pad, pad, pad);
        root.setBackgroundColor(getResources().getColor(R.color.piulink_background));

        TextView title = new TextView(this);
        title.setText(R.string.view_logs_title);
        title.setTextSize(22);
        title.setTextColor(getResources().getColor(R.color.piulink_text_primary));
        LinearLayout header = new LinearLayout(this);
        header.setGravity(Gravity.CENTER_VERTICAL);
        android.widget.ImageButton back = new android.widget.ImageButton(this);
        back.setImageResource(R.drawable.ic_back);
        back.setImageTintList(android.content.res.ColorStateList.valueOf(ContextCompat.getColor(LogActivity.this, R.color.home_ink)));
        back.setContentDescription(getString(R.string.navigate_back));
        back.setBackgroundResource(R.drawable.bg_icon_button);
        int target = getResources().getDimensionPixelSize(R.dimen.piulink_touch_target);
        header.addView(back, new LinearLayout.LayoutParams(target, target));
        back.setOnClickListener(v -> finish());
        title.setPaddingRelative(pad, 0, 0, 0);
        header.addView(title);
        root.addView(header);

        summary = new TextView(this);
        summary.setText(R.string.view_logs_summary);
        summary.setTextColor(getResources().getColor(R.color.piulink_text_secondary));
        summary.setPadding(0, pad / 3, 0, pad / 2);
        root.addView(summary);

        actions = new LinearLayout(this);
        actions.setOrientation(LinearLayout.HORIZONTAL);
        refresh = new Button(this);
        refresh.setText(R.string.logs_refresh);
        refresh.setOnClickListener(v -> loadLogs());
        copy = new Button(this);
        copy.setText(R.string.logs_copy);
        copy.setOnClickListener(v -> copyLogs());
        clear = new Button(this);
        clear.setText(R.string.logs_clear);
        clear.setOnClickListener(v -> {
            dismissActiveDialog();
            AlertDialog confirmDialog = com.limelight.utils.ReminderPreferences.confirm(this, R.string.logs_clear,
                    null, getText(R.string.logs_clear_prompt), R.string.logs_clear, android.R.string.cancel, this::clearLogs, null);
            if (confirmDialog != null) trackDialog(confirmDialog);
        });
        upload = new Button(this);
        upload.setText(R.string.diag_upload);
        upload.setOnClickListener(v -> showUploadDialog());

        navigation = new LinearLayout(this);
        navigation.setOrientation(LinearLayout.HORIZONTAL);
        older = new Button(this);
        older.setText(R.string.logs_older);
        older.setOnClickListener(v -> readPage(-1, false));
        newer = new Button(this);
        newer.setText(R.string.logs_newer);
        newer.setOnClickListener(v -> readPage(1, false));

        for (Button button : new Button[]{refresh, copy, clear, upload, older, newer}) {
            button.setMinWidth(0);
            button.setTextSize(14);
            button.setAllCaps(false);
        }

        controlsHost = new LinearLayout(this);
        controlsHost.setOrientation(LinearLayout.VERTICAL);
        root.addView(controlsHost);

        logText = new TextView(this);
        logText.setTextSize(12);
        logText.setTextColor(getResources().getColor(R.color.piulink_text_primary));
        logText.setGravity(Gravity.START);
        logText.setTextIsSelectable(true);
        logText.setTypeface(android.graphics.Typeface.MONOSPACE);
        logText.setPadding(pad, pad, pad, pad);

        HorizontalScrollView horizontal = new HorizontalScrollView(this);
        horizontal.addView(logText, new HorizontalScrollView.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        scroll = new ScrollView(this);
        scroll.addView(horizontal);
        root.addView(scroll, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, 0, 1));
        setContentView(root);
        UiHelper.notifyNewRootView(this);
        applyLayoutForOrientation(getResources().getConfiguration());
        loadLogs();
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        applyLayoutForOrientation(newConfig);
    }

    @Override
    protected void onSaveInstanceState(Bundle outState) {
        super.onSaveInstanceState(outState);
        outState.putString(STATE_DESCRIPTION, uploadDescription);
        if (pages != null) {
            outState.putInt(STATE_FILE_INDEX, pages.fileIndex);
            outState.putLong(STATE_PAGE_INDEX, pages.pageIndex);
        }
    }

    private void showUploadDialog() {
        dismissActiveDialog();
        TouchDialog builder = new TouchDialog(this);
        EditText description = new EditText(builder.getContext());
        description.setHint(R.string.diag_description_hint);
        description.setContentDescription(getText(R.string.diag_description_hint));
        description.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE |
                InputType.TYPE_TEXT_FLAG_CAP_SENTENCES);
        description.setImeOptions(EditorInfo.IME_FLAG_NO_EXTRACT_UI);
        description.setGravity(Gravity.TOP | Gravity.START);
        description.setMinLines(3);
        description.setMaxLines(4);
        description.setFilters(new InputFilter[]{new InputFilter.LengthFilter(DiagnosticReport.MAX_DESCRIPTION_LENGTH)});
        description.setText(uploadDescription);
        description.addTextChangedListener(new TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
            @Override public void onTextChanged(CharSequence s, int start, int before, int count) {}
            @Override public void afterTextChanged(Editable s) {
                uploadDescription = s.toString();
            }
        });
        LinearLayout form = new LinearLayout(builder.getContext());
        form.setPadding(pad, 0, pad, 0);
        form.addView(description, new LinearLayout.LayoutParams(-1, -2));
        AlertDialog dialog = builder.setTitle(R.string.diag_upload_title)
                .setMessage(R.string.diag_description_body)
                .setView(form)
                .setNegativeButton(android.R.string.cancel, null)
                .setPositiveButton(R.string.diag_upload_confirm, (d, which) -> {
                    upload.setEnabled(false);
                    String draft = description.getText().toString();
                    uploadDescription = draft;
                    worker.execute(() -> {
                        String receipt;
                        try { receipt = DiagnosticReport.upload(getApplicationContext(), draft); }
                        catch (Exception ex) { receipt = null; }
                        final String result = receipt;
                        runOnUiThread(() -> {
                            if (isFinishing() || isDestroyed()) return;
                            if (result != null) uploadDescription = "";
                            upload.setEnabled(true);
                            hasUploadStatus = true;
                            summary.setVisibility(View.VISIBLE);
                            summary.setText(result == null ? getString(R.string.diag_upload_failed)
                                    : getString(R.string.diag_receipt) + "  " + result);
                            summary.setTextIsSelectable(true);
                        });
                    });
                }).create();
        trackDialog(dialog);
        dialog.show();
    }

    private void trackDialog(AlertDialog dialog) {
        activeDialog = dialog;
        dialog.setOnDismissListener(d -> {
            if (activeDialog == d) activeDialog = null;
        });
    }

    private void dismissActiveDialog() {
        if (activeDialog != null && activeDialog.isShowing()) {
            activeDialog.dismiss();
        }
        activeDialog = null;
    }

    private static void detach(View view) {
        if (view.getParent() instanceof ViewGroup) {
            ((ViewGroup) view.getParent()).removeView(view);
        }
    }

    private void applyLayoutForOrientation(Configuration config) {
        boolean landscape = config != null && config.orientation == Configuration.ORIENTATION_LANDSCAPE;
        root.setPadding(pad, landscape ? pad / 2 : pad, pad, landscape ? pad / 2 : pad);
        summary.setVisibility(landscape && !hasUploadStatus ? View.GONE : View.VISIBLE);

        controlsHost.removeAllViews();
        actions.removeAllViews();
        navigation.removeAllViews();
        for (View child : new View[]{refresh, copy, clear, upload, older, newer, actions, navigation}) {
            detach(child);
        }

        if (landscape) {
            LinearLayout row = new LinearLayout(this);
            row.setOrientation(LinearLayout.HORIZONTAL);
            Button[] buttons = new Button[]{refresh, copy, clear, upload, older, newer};
            for (int i = 0; i < buttons.length; i++) {
                LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
                if (i < buttons.length - 1) lp.setMarginEnd(pad / 3);
                row.addView(buttons[i], lp);
            }
            HorizontalScrollView bar = new HorizontalScrollView(this);
            bar.setHorizontalScrollBarEnabled(false);
            bar.addView(row);
            LinearLayout.LayoutParams barLp = new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            barLp.bottomMargin = pad / 3;
            controlsHost.addView(bar, barLp);
        } else {
            for (Button action : new Button[]{refresh, copy, clear}) {
                actions.addView(action, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1));
            }
            controlsHost.addView(actions);
            controlsHost.addView(upload, new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
            navigation.addView(older);
            navigation.addView(newer);
            controlsHost.addView(navigation);
        }
    }

    private void loadLogs() { readPage(0, false); }

    private void readPage(int direction, boolean truncate) {
        refresh.setEnabled(false);
        clear.setEnabled(false);
        copy.setEnabled(false);
        older.setEnabled(false);
        newer.setEnabled(false);
        worker.execute(() -> {
            String contents;
            boolean readable = false;
            try {
                if (truncate) {
                    for (File file : LimeLog.getLogFiles(this)) {
                        try (FileOutputStream output = new FileOutputStream(file, false)) { /* truncate in place */ }
                    }
                    LimeLog.info("Logs cleared by user");
                }
                if (direction == 0 || pages == null) pages = new LogPages(LimeLog.getLogFiles(this));
                if (direction == 0 && !truncate && restoredFileIndex >= 0) {
                    pages.restorePosition(restoredFileIndex, restoredPageIndex);
                    restoredFileIndex = -1;
                    restoredPageIndex = -1;
                }
                pages.move(direction);
                String body = pages.read();
                readable = !body.isEmpty();
                contents = readable ? pages.files[pages.fileIndex].getName() + " · " + (pages.pageIndex + 1) + "\n\n" + body
                        : getString(R.string.logs_empty);
            } catch (IOException error) {
                contents = getString(R.string.logs_read_failed, error.getMessage());
            }
            final String text = contents;
            final boolean canCopy = readable;
            runOnUiThread(() -> {
                if (isDestroyed() || isFinishing()) return;
                logText.setText(text);
                scroll.scrollTo(0, 0);
                refresh.setEnabled(true);
                clear.setEnabled(true);
                copy.setEnabled(canCopy);
                older.setEnabled(pages != null && pages.hasOlder());
                newer.setEnabled(pages != null && pages.hasNewer());
            });
        });
    }

    @Override protected void onDestroy() {
        dismissActiveDialog();
        worker.shutdownNow();
        super.onDestroy();
    }

    private void copyLogs() {
        ClipboardManager clipboard = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
        clipboard.setPrimaryClip(ClipData.newPlainText("PiuLink logs", logText.getText()));
        Toast.makeText(this, R.string.logs_copied, Toast.LENGTH_SHORT).show();
    }

    private void clearLogs() { readPage(0, true); }
}
