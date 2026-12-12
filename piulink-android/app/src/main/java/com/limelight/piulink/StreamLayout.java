package com.limelight.piulink;

import android.content.SharedPreferences;
import java.util.Locale;

/** Numeric overlay preferences shared by Settings and Game. */
public enum StreamLayout {
    BAR_WIDTH(0, 45, 100, 100, "%"),
    SINGLE_HEIGHT(0, 22, 48, 30, "dp"),
    DOUBLE_HEIGHT(0, 22, 48, 34, "dp"),
    BAR_FONT(0, 9, 20, 13, "sp"),
    DOUBLE_FONT(0, 9, 20, 15, "sp"),
    BAR_GAP(0, 0, 5, 1, "dp"),
    BAR_BOTTOM(0, 0, 24, 2, "dp"),
    KB_WIDTH(1, 60, 100, 100, "%"),
    KB_KEY_HEIGHT(1, 18, 40, 30, "dp"),
    KB_GAP(1, 0, 3, 1, "dp"),
    KB_FONT(1, 9, 20, 14, "sp"),
    LEFT_WIDTH(2, 24, 72, 48, "dp"),
    LEFT_HEIGHT(2, 32, 112, 80, "dp"),
    LEFT_Y(2, 0, 100, 50, "%"),
    LEFT_INSET(2, 0, 24, 0, "dp"),
    RIGHT_WIDTH(3, 24, 72, 48, "dp"),
    RIGHT_HEIGHT(3, 24, 72, 48, "dp"),
    RIGHT_Y(3, 0, 100, 50, "%"),
    RIGHT_INSET(3, 0, 24, 4, "dp"),
    CURSOR_SIZE(4, 75, 200, 100, "%");

    public static final String BAR = "stream.drawer.shortcuts";
    public static final String TWO_ROWS = "stream.shortcuts.twoRows";
    public static final String PC = "stream.keyboard.pcLayout";
    public static final String HIDE_BAR = "stream.layout.hideBarWithKeyboard";
    public static final String FUNCTION_ROW = "stream.layout.functionRow";
    public static final String LOCK_MODS = "stream.layout.lockModifiers";

    final int group, min, max, standard;
    final String unit;
    StreamLayout(int group, int min, int max, int standard, String unit) {
        this.group = group;
        this.min = min;
        this.max = max;
        this.standard = standard;
        this.unit = unit;
    }

    String key() {
        return this == CURSOR_SIZE ? "stream.cursor.percent" : "stream.layout." + name().toLowerCase(Locale.ROOT);
    }

    public int read(SharedPreferences prefs) {
        return Math.max(min, Math.min(max, prefs.getInt(key(), standard)));
    }

    public static boolean barEnabled(SharedPreferences prefs) {
        return prefs.getBoolean(BAR, !"off".equals(prefs.getString("bottom_shortcut_mode", "auto")));
    }
}
