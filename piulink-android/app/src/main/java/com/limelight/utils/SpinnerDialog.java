package com.limelight.utils;

import android.app.Activity;
import java.util.ArrayList;

public final class SpinnerDialog {
    // These are accessed only on the Android UI thread, including calls from stream workers.
    private static final ArrayList<SpinnerDialog> active = new ArrayList<>();
    private final Activity owner;
    private ReminderNotifications.Progress progress;

    private SpinnerDialog(Activity owner) { this.owner = owner; }

    public static SpinnerDialog displayDialog(Activity owner, int title, String message, boolean finish) {
        return display(owner, title, message, finish, false);
    }

    public static SpinnerDialog displayConnection(Activity owner, int title, String message, boolean finish) {
        return display(owner, title, message, finish, true);
    }

    private static SpinnerDialog display(Activity owner, int title, String message, boolean finish, boolean connection) {
        SpinnerDialog spinner = new SpinnerDialog(owner);
        owner.runOnUiThread(() -> {
            if (owner.isFinishing() || owner.isDestroyed()) return;
            Runnable cancel = () -> {
                spinner.dismiss();
                if (finish) owner.finish();
            };
            spinner.progress = connection
                    ? ReminderNotifications.connectionProgress(owner, title, owner.getText(title), message, cancel)
                    : ReminderNotifications.progress(owner, title, owner.getText(title), message, cancel);
            active.add(spinner);
        });
        return spinner;
    }

    public static void closeDialogs(Activity owner) {
        owner.runOnUiThread(() -> {
            for (SpinnerDialog spinner : new ArrayList<>(active)) {
                if (spinner.owner == owner) spinner.dismiss();
            }
        });
    }

    public void dismiss() {
        owner.runOnUiThread(() -> {
            active.remove(this);
            if (progress != null) {
                progress.dismiss();
                progress = null;
            }
        });
    }

    public void setMessage(String message) {
        owner.runOnUiThread(() -> { if (progress != null) progress.setMessage(message); });
    }
}
