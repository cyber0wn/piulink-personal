package com.limelight.utils;

import androidx.core.content.ContextCompat;

import android.annotation.SuppressLint;
import android.app.Activity;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.res.ColorStateList;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.text.TextUtils;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;
import androidx.core.app.NotificationCompat;
import androidx.core.app.NotificationManagerCompat;
import com.limelight.R;
import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.atomic.AtomicInteger;

/** System notifications for optional notices and ongoing work. All progress handles run on the UI thread. */
public final class ReminderNotifications {
    private static final String CHANNEL = "piulink_reminders";
    private static final String MUTE = "mute";
    private static final String CANCEL = "cancel";
    private static final String ID = "id";
    private static final String TOPIC = "topic";
    private static final long PROGRESS_LIFETIME_MS = 120_000;
    private static final AtomicInteger nextId = new AtomicInteger(new java.security.SecureRandom().nextInt(1 << 29));
    private static final Map<Integer, Progress> ongoing = new HashMap<>();

    private ReminderNotifications() {}

    public static boolean show(Activity activity, int topic, CharSequence title, CharSequence text, boolean help) {
        return ReminderPreferences.shouldShow(activity, topic) &&
                post(activity, topic, topic, title, text, false, false, help);
    }

    public static Progress progress(Activity activity, int topic, CharSequence title, CharSequence text, Runnable cancel) {
        return new Progress(activity, topic, title, text, cancel, false);
    }

    public static Progress connectionProgress(Activity activity, int topic, CharSequence title,
                                              CharSequence text, Runnable cancel) {
        return new Progress(activity, topic, title, text, cancel, true);
    }

    @SuppressLint("MissingPermission")
    private static boolean post(Context context, int id, int topic, CharSequence title, CharSequence text,
                                boolean progress, boolean cancel, boolean help) {
        NotificationManager manager = (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        if (manager == null || !NotificationManagerCompat.from(context).areNotificationsEnabled()) return false;
        if (Build.VERSION.SDK_INT >= 33 && context.checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) !=
                android.content.pm.PackageManager.PERMISSION_GRANTED) return false;
        if (Build.VERSION.SDK_INT >= 26) {
            NotificationChannel channel = new NotificationChannel(CHANNEL,
                    context.getText(R.string.reminder_notification_channel), NotificationManager.IMPORTANCE_LOW);
            channel.setShowBadge(false);
            manager.createNotificationChannel(channel);
            NotificationChannel registered = manager.getNotificationChannel(CHANNEL);
            if (registered == null || registered.getImportance() == NotificationManager.IMPORTANCE_NONE) return false;
        }
        NotificationCompat.Builder notice = new NotificationCompat.Builder(context, CHANNEL)
                .setSmallIcon(R.mipmap.ic_launcher)
                .setContentTitle(title)
                .setContentText(text)
                .setStyle(new NotificationCompat.BigTextStyle().bigText(text))
                .setPriority(NotificationCompat.PRIORITY_LOW)
                .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
                .setLocalOnly(true)
                .setOnlyAlertOnce(true)
                .setShowWhen(false)
                .addAction(0, context.getText(R.string.dialog_dont_show_again), action(context, MUTE, id, topic));
        if (progress) {
            notice.setProgress(0, 0, true).setTimeoutAfter(PROGRESS_LIFETIME_MS);
            if (cancel) notice.addAction(0, context.getText(android.R.string.cancel), action(context, CANCEL, id, topic));
        } else {
            notice.setAutoCancel(true).setTimeoutAfter(10 * 60_000L);
            if (help) {
                Intent troubleshooting = new Intent(context, com.limelight.piulink.BeginnerGuideActivity.class)
                        .putExtra("troubleshooting", true);
                notice.setContentIntent(PendingIntent.getActivity(context, id, troubleshooting,
                        PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE));
            }
        }
        try {
            manager.notify(CHANNEL, id, notice.build());
            return true;
        } catch (SecurityException permissionChanged) {
            return false;
        }
    }

    private static PendingIntent action(Context context, String action, int id, int topic) {
        Intent intent = new Intent(context, Actions.class).setAction(action).putExtra(ID, id).putExtra(TOPIC, topic);
        return PendingIntent.getBroadcast(context, id, intent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    private static void dismissNotification(Context context, int id) {
        NotificationManager manager = (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        if (manager != null) manager.cancel(CHANNEL, id);
    }

    public static void openSystemSettings(Activity activity) {
        if (Build.VERSION.SDK_INT >= 26) {
            try {
                activity.startActivity(new Intent(android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                        .putExtra(android.provider.Settings.EXTRA_APP_PACKAGE, activity.getPackageName()));
                return;
            } catch (android.content.ActivityNotFoundException ignored) {
                // Some system images only expose per-app settings.
            }
        }
        activity.startActivity(new Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                android.net.Uri.fromParts("package", activity.getPackageName(), null)));
    }

    public static final class Actions extends BroadcastReceiver {
        @Override public void onReceive(Context context, Intent intent) {
            int id = intent.getIntExtra(ID, 0);
            int topic = intent.getIntExtra(TOPIC, 0);
            if (id == 0 || topic == 0) return;
            if (MUTE.equals(intent.getAction())) {
                ReminderPreferences.suppress(context, topic);
                dismissNotification(context, id);
            } else if (CANCEL.equals(intent.getAction())) {
                Progress progress = ongoing.get(id);
                if (progress != null) progress.cancel();
            }
        }
    }

    public static final class Progress {
        private final Activity owner;
        private final int topic;
        private final int id = nextId.incrementAndGet();
        private final CharSequence title;
        private final Runnable onCancel;
        private final Handler handler = new Handler(Looper.getMainLooper());
        private final Runnable present = this::render;
        private final Runnable expire = this::dismiss;
        private final Runnable tick = this::updateElapsed;
        private final boolean inPage;
        private final long started = android.os.SystemClock.elapsedRealtime();
        private volatile CharSequence text;
        private LinearLayout inline;
        private TextView label;
        private volatile boolean active = true;
        private boolean presented;

        private Progress(Activity activity, int topic, CharSequence title, CharSequence text, Runnable cancel, boolean inPage) {
            owner = activity;
            this.topic = topic;
            this.title = title;
            this.text = text;
            onCancel = cancel;
            this.inPage = inPage;
            handler.postDelayed(present, inPage ? 160 : 400);
            handler.postDelayed(expire, PROGRESS_LIFETIME_MS);
        }

        public void setMessage(CharSequence text) {
            this.text = text;
            if (Looper.myLooper() == Looper.getMainLooper()) {
                if (presented) render();
            } else {
                handler.post(() -> { if (presented) render(); });
            }
        }

        public boolean isActive() { return active; }

        private void render() {
            if (!active) return;
            if (owner.isFinishing() || owner.isDestroyed()) {
                dismiss();
                return;
            }
            if (inPage && owner.findViewById(R.id.connectionStatusHost) != null) {
                presented = true;
                showInline();
                return;
            }
            if (!ReminderPreferences.shouldShow(owner, topic)) return;
            presented = true;
            if (inPage) {
                showInline();
                return;
            }
            if (post(owner, id, topic, title, text, true, onCancel != null, false)) {
                if (onCancel != null) ongoing.put(id, this);
                removeInline();
            } else {
                showInline();
            }
        }

        private void showInline() {
            FrameLayout hostSlot = inPage ? owner.findViewById(R.id.connectionStatusHost) : null;
            boolean floatingCard = hostSlot == null;
            FrameLayout content = floatingCard ? owner.findViewById(android.R.id.content) : hostSlot;
            if (content == null) return;
            if (inline != null && inline.getParent() != content) removeInline();
            if (inline == null) {
                inline = floatingCard ? buildFloatingCard() : buildBannerCard();
                FrameLayout.LayoutParams position;
                if (floatingCard) {
                    int screenWidth = owner.getResources().getDisplayMetrics().widthPixels;
                    int width = Math.min(TouchDialog.dp(owner, 344), Math.max(TouchDialog.dp(owner, 240), screenWidth - TouchDialog.dp(owner, 40)));
                    position = new FrameLayout.LayoutParams(width, FrameLayout.LayoutParams.WRAP_CONTENT, Gravity.CENTER);
                } else {
                    position = new FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.WRAP_CONTENT, Gravity.TOP);
                    position.setMargins(TouchDialog.dp(owner, 14), TouchDialog.dp(owner, 6), TouchDialog.dp(owner, 14), TouchDialog.dp(owner, 8));
                }
                content.addView(inline, position);
            }
            updateElapsed();
        }

        private LinearLayout buildFloatingCard() {
            LinearLayout card = new LinearLayout(owner);
            card.setOrientation(LinearLayout.VERTICAL);
            GradientDrawable bg = new GradientDrawable(GradientDrawable.Orientation.TL_BR,
                    new int[] {0xEE23252A, 0xF0181A1E});
            bg.setCornerRadius(TouchDialog.dp(owner, 24));
            bg.setStroke(Math.max(1, TouchDialog.dp(owner, 1)), 0xFF34363C);
            card.setBackground(bg);
            card.setElevation(TouchDialog.dp(owner, 18));
            int pad = TouchDialog.dp(owner, 20);
            card.setPadding(pad, pad, pad, pad);

            LinearLayout topRow = new LinearLayout(owner);
            topRow.setOrientation(LinearLayout.HORIZONTAL);
            topRow.setGravity(Gravity.CENTER_VERTICAL);

            ProgressBar indicator = new ProgressBar(owner);
            indicator.setIndeterminate(true);
            indicator.setIndeterminateTintList(ColorStateList.valueOf(ContextCompat.getColor(owner, R.color.piulink_success)));
            int spinnerSize = TouchDialog.dp(owner, 26);
            LinearLayout.LayoutParams spinnerParams = new LinearLayout.LayoutParams(spinnerSize, spinnerSize);
            spinnerParams.setMarginEnd(TouchDialog.dp(owner, 14));
            topRow.addView(indicator, spinnerParams);

            LinearLayout textColumn = new LinearLayout(owner);
            textColumn.setOrientation(LinearLayout.VERTICAL);
            if (!TextUtils.isEmpty(title)) {
                TextView heading = new TextView(owner);
                heading.setText(title);
                heading.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
                heading.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
                heading.setTextColor(0xFFF4F4F6);
                heading.setMaxLines(1);
                heading.setEllipsize(TextUtils.TruncateAt.END);
                textColumn.addView(heading);
            }
            label = new TextView(owner);
            label.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13.5f);
            label.setTextColor(0xFF9E9FA7);
            label.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
            if (!TextUtils.isEmpty(title)) {
                LinearLayout.LayoutParams subParams = new LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
                subParams.topMargin = TouchDialog.dp(owner, 3);
                textColumn.addView(label, subParams);
            } else {
                textColumn.addView(label);
            }
            topRow.addView(textColumn, new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
            card.addView(topRow);

            if (onCancel != null) {
                Button cancel = styledCancelButton(36, 18, true);
                LinearLayout.LayoutParams cancelParams = new LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.WRAP_CONTENT, TouchDialog.dp(owner, 36));
                cancelParams.gravity = Gravity.END;
                cancelParams.topMargin = TouchDialog.dp(owner, 16);
                card.addView(cancel, cancelParams);
            }
            return card;
        }

        private LinearLayout buildBannerCard() {
            LinearLayout card = new LinearLayout(owner);
            card.setOrientation(LinearLayout.HORIZONTAL);
            card.setGravity(Gravity.CENTER_VERTICAL);
            GradientDrawable bg = new GradientDrawable(GradientDrawable.Orientation.TL_BR,
                    new int[] {ContextCompat.getColor(owner, R.color.airbuddy_glass_top), ContextCompat.getColor(owner, R.color.airbuddy_glass_bottom)});
            bg.setCornerRadius(TouchDialog.dp(owner, 20));
            bg.setStroke(Math.max(1, TouchDialog.dp(owner, 1)), ContextCompat.getColor(owner, R.color.airbuddy_glass_rim));
            card.setBackground(bg);
            card.setElevation(TouchDialog.dp(owner, 6));
            card.setPadding(TouchDialog.dp(owner, 15), TouchDialog.dp(owner, 11),
                    TouchDialog.dp(owner, 13), TouchDialog.dp(owner, 11));

            ProgressBar indicator = new ProgressBar(owner);
            indicator.setIndeterminate(true);
            indicator.setIndeterminateTintList(ColorStateList.valueOf(ContextCompat.getColor(owner, R.color.piulink_success)));
            int spinnerSize = TouchDialog.dp(owner, 20);
            LinearLayout.LayoutParams spinnerParams = new LinearLayout.LayoutParams(spinnerSize, spinnerSize);
            spinnerParams.setMarginEnd(TouchDialog.dp(owner, 12));
            card.addView(indicator, spinnerParams);

            LinearLayout textColumn = new LinearLayout(owner);
            textColumn.setOrientation(LinearLayout.VERTICAL);
            if (!TextUtils.isEmpty(title)) {
                TextView heading = new TextView(owner);
                heading.setText(title);
                heading.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
                heading.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
                heading.setTextColor(ContextCompat.getColor(owner, R.color.piulink_text_primary));
                heading.setMaxLines(1);
                heading.setEllipsize(TextUtils.TruncateAt.END);
                textColumn.addView(heading);
            }
            label = new TextView(owner);
            label.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f);
            label.setTextColor(ContextCompat.getColor(owner, R.color.piulink_text_secondary));
            label.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
            textColumn.addView(label);
            card.addView(textColumn, new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));

            if (onCancel != null) {
                Button cancel = styledCancelButton(34, 15, false);
                LinearLayout.LayoutParams cancelParams = new LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.WRAP_CONTENT, TouchDialog.dp(owner, 34));
                cancelParams.setMarginStart(TouchDialog.dp(owner, 10));
                card.addView(cancel, cancelParams);
            }
            return card;
        }

        private Button styledCancelButton(int heightDp, int hPadDp, boolean darkGlass) {
            Button cancel = new Button(owner);
            cancel.setText(android.R.string.cancel);
            cancel.setAllCaps(false);
            cancel.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13.5f);
            cancel.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
            cancel.setTextColor(darkGlass ? 0xFFF4F4F6 : ContextCompat.getColor(owner, R.color.piulink_text_primary));
            cancel.setMinHeight(0);
            cancel.setMinimumHeight(0);
            cancel.setMinWidth(0);
            cancel.setMinimumWidth(0);
            cancel.setStateListAnimator(null);
            int hPad = TouchDialog.dp(owner, hPadDp);
            cancel.setPadding(hPad, 0, hPad, 0);
            GradientDrawable pill = new GradientDrawable();
            pill.setColor(darkGlass ? 0xFF2A2C32 : ContextCompat.getColor(owner, R.color.piulink_surface_secondary));
            pill.setCornerRadius(TouchDialog.dp(owner, heightDp / 2 + 2));
            pill.setStroke(Math.max(1, TouchDialog.dp(owner, 1)),
                    darkGlass ? 0xFF383B43 : ContextCompat.getColor(owner, R.color.airbuddy_input_rim));
            cancel.setBackground(pill);
            cancel.setOnClickListener(v -> cancel());
            return cancel;
        }

        private void updateElapsed() {
            handler.removeCallbacks(tick);
            if (!active || owner.isFinishing() || owner.isDestroyed()) {
                dismiss();
                return;
            }
            if (label == null) return;
            if (inPage) {
                long seconds = (android.os.SystemClock.elapsedRealtime() - started) / 1000;
                label.setText(seconds == 0 ? text : owner.getString(R.string.connection_progress_elapsed, text, seconds));
                handler.postDelayed(tick, 1_000);
            } else {
                label.setText(text);
            }
        }

        private void removeInline() {
            if (inline == null) return;
            if (inline.getParent() instanceof FrameLayout) ((FrameLayout) inline.getParent()).removeView(inline);
            inline = null;
            label = null;
            handler.removeCallbacks(tick);
        }

        private void cancel() {
            if (!active || onCancel == null) return;
            dismiss();
            onCancel.run();
        }

        public void dismiss() {
            if (!active) return;
            active = false;
            if (Looper.myLooper() == Looper.getMainLooper()) {
                finishDismissOnMain();
            } else {
                handler.post(this::finishDismissOnMain);
            }
        }

        private void finishDismissOnMain() {
            handler.removeCallbacks(present);
            handler.removeCallbacks(expire);
            ongoing.remove(id);
            dismissNotification(owner, id);
            removeInline();
        }
    }
}
