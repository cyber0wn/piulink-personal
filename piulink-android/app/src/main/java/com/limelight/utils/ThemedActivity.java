package com.limelight.utils;

import android.app.Activity;
import android.content.Context;
import android.content.res.Configuration;

public abstract class ThemedActivity extends Activity {
    @Override
    protected void attachBaseContext(Context base) {
        super.attachBaseContext(base);
        applyOverrideConfiguration(UiHelper.themeOverride(base));
    }

    @Override
    protected void onResume() {
        super.onResume();
        int displayed = getResources().getConfiguration().uiMode & Configuration.UI_MODE_NIGHT_MASK;
        if (displayed != UiHelper.preferredNightMode(this)) recreate();
    }
}
