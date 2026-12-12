package com.limelight.piulink;

import android.content.Context;
import android.content.SharedPreferences;

import com.limelight.nvstream.http.ComputerDetails;

public final class DeviceRemarks {
    private static final String PREFS = "piulink_device_remarks";
    public static final int MAX_LENGTH = 40;

    private DeviceRemarks() {}

    public static String get(Context context, String uuid) {
        if (context == null || uuid == null || uuid.isEmpty()) return "";
        SharedPreferences prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        return prefs.getString(uuid, "");
    }

    public static void set(Context context, String uuid, String remark) {
        if (context == null || uuid == null || uuid.isEmpty()) return;
        SharedPreferences prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        String cleaned = sanitize(remark);
        if (cleaned.isEmpty()) {
            prefs.edit().remove(uuid).apply();
        } else {
            prefs.edit().putString(uuid, cleaned).apply();
        }
    }

    public static void remove(Context context, String uuid) {
        set(context, uuid, "");
    }

    public static String displayName(Context context, ComputerDetails details) {
        if (details == null) return "";
        String remark = get(context, details.uuid);
        if (!remark.isEmpty()) return remark;
        return details.name != null ? details.name : "";
    }

    public static String sanitize(String raw) {
        if (raw == null) return "";
        StringBuilder out = new StringBuilder(Math.min(raw.length(), MAX_LENGTH));
        String trimmed = raw.trim();
        for (int i = 0; i < trimmed.length() && out.length() < MAX_LENGTH; i++) {
            char c = trimmed.charAt(i);
            if (!Character.isISOControl(c)) out.append(c);
        }
        return out.toString().trim();
    }
}
