package com.limelight.piulink;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import androidx.test.platform.app.InstrumentationRegistry;
import androidx.test.filters.SdkSuppress;
import com.limelight.PcView;
import com.limelight.nvstream.http.NvApp;
import org.json.JSONArray;
import org.junit.Test;
import java.util.Arrays;
import java.util.Collections;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;
import static org.junit.Assert.*;

public class MatteLauncherDeviceTest {
    @Test public void launcherUsesOnlyVisibleAppsAndTheUniqueDesktop() throws Exception {
        NvApp first = new NvApp("Desktop", 1, false);
        NvApp second = new NvApp("Desktop", 2, false);
        NvApp ordinary = new NvApp("Remote Desktop", 3, false);
        JSONArray duplicate = MatteHomeController.launcherItems(Arrays.asList(first, second, ordinary), Collections.emptySet());
        assertFalse(duplicate.getJSONObject(0).getBoolean("desktop"));
        assertFalse(duplicate.getJSONObject(1).getBoolean("desktop"));
        JSONArray items = MatteHomeController.launcherItems(Arrays.asList(first, second, ordinary), Collections.singleton(1));
        assertEquals(2, items.length());
        assertEquals(2, items.getJSONObject(0).getInt("id"));
        assertTrue(items.getJSONObject(0).getBoolean("desktop"));
        assertFalse(items.getJSONObject(1).getBoolean("desktop"));
    }

    @Test @SdkSuppress(minSdkVersion = 28)
    public void launcherFollowsLiveSessionAndDoesNotOfferAnAbsentDesktop() throws Exception {
        Instrumentation inst = InstrumentationRegistry.getInstrumentation();
        Activity activity = inst.startActivitySync(new Intent(inst.getTargetContext(), PcView.class)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        AtomicReference<WebView> web = new AtomicReference<>();
        CountDownLatch ready = new CountDownLatch(1);
        try {
            inst.runOnMainSync(() -> {
                WebView view = new WebView(activity);
                web.set(view);
                view.getSettings().setJavaScriptEnabled(true);
                view.setWebViewClient(new WebViewClient() {
                    @Override public void onPageFinished(WebView finished, String url) { ready.countDown(); }
                });
                view.loadUrl(MatteHomeController.ASSET_URL);
            });
            assertTrue(ready.await(10, TimeUnit.SECONDS));
            String checks = "(function() {"
                    + "const host = {uuid:'test', name:'Test', online:true, paired:true, runningGameId:2};"
                    + "const update = () => onComputersUpdated(JSON.stringify([host])); update();"
                    + "onAppsLoaded(JSON.stringify({uuid:'test',items:[{id:1,name:'Desktop',desktop:false,running:true},"
                    + "{id:2,name:'Full desktop',desktop:false}]})); openAppsModal('test');"
                    + "const root = document.getElementById('matte-app-results');"
                    + "const current = root.querySelector('.p-launcher-running strong').textContent === 'Full desktop';"
                    + "const count = root.querySelectorAll('.p-app-chip').length;"
                    + "host.runningGameId=0; update();"
                    + "return current && count===2 && !root.querySelector('.p-launcher-running')"
                    + " && !root.querySelector('[data-act=modal-primary]'); })()";
            CountDownLatch checked = new CountDownLatch(1);
            AtomicReference<String> result = new AtomicReference<>();
            inst.runOnMainSync(() -> web.get().evaluateJavascript(checks, value -> { result.set(value); checked.countDown(); }));
            assertTrue(checked.await(5, TimeUnit.SECONDS));
            assertEquals("true", result.get());
        } finally {
            inst.runOnMainSync(() -> {
                if (web.get() != null) web.get().destroy();
                activity.finish();
            });
        }
    }
}
