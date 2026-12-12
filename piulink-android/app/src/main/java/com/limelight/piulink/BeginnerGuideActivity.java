package com.limelight.piulink;

import com.limelight.utils.ThemedActivity;
import android.os.Bundle;
import android.webkit.WebView;
import com.limelight.R;
import com.limelight.utils.UiHelper;

public final class BeginnerGuideActivity extends ThemedActivity {
    private WebView guide;

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        UiHelper.setLocale(this);
        setContentView(R.layout.activity_beginner_guide);
        UiHelper.notifyNewRootView(this);
        findViewById(R.id.addPcBackButton).setOnClickListener(view -> finish());
        guide = findViewById(R.id.beginnerGuide);
        guide.getSettings().setBlockNetworkLoads(true);
        guide.getSettings().setAllowFileAccess(false);
        guide.getSettings().setAllowContentAccess(false);
        if (state != null && guide.restoreState(state) != null) return;
        String language = UiHelper.currentLocale(this).getLanguage();
        String file = "zh".equals(language) ? "beginners.html" : "beginners-en.html";
        String section = getIntent().getBooleanExtra("troubleshooting", false) ? "#connection-help" : "";
        guide.loadUrl("file:///android_asset/" + file + section);
    }

    @Override protected void onSaveInstanceState(Bundle outState) {
        super.onSaveInstanceState(outState);
        if (guide != null) guide.saveState(outState);
    }
}
