package com.limelight.piulink;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.res.Configuration;
import android.graphics.Color;
import android.graphics.drawable.ColorDrawable;
import android.preference.PreferenceManager;
import android.view.View;
import android.widget.FrameLayout;
import android.widget.TextView;
import androidx.test.platform.app.InstrumentationRegistry;
import com.limelight.PcView;
import com.limelight.grid.PcGridAdapter;
import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.PairingManager;
import org.junit.Test;
import static org.junit.Assert.*;

public class DeviceCardThemeTest {
    @Test public void refreshedCardsKeepTheChosenTheme() throws Exception {
        var runner = InstrumentationRegistry.getInstrumentation();
        Context target = runner.getTargetContext();
        SharedPreferences prefs = PreferenceManager.getDefaultSharedPreferences(target);
        String old = prefs.getString("display_theme", null);
        var certificates = java.security.KeyStore.getInstance("AndroidCAStore");
        certificates.load(null);
        var sampleCertificate = (java.security.cert.X509Certificate) certificates.getCertificate(certificates.aliases().nextElement());
        try {
            for (String theme : new String[] {"dark", "light"}) {
                prefs.edit().putString("display_theme", theme).commit();
                Activity activity = runner.startActivitySync(new Intent(target, PcView.class)
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TASK));
                try {
                    runner.runOnMainSync(() -> {
                        FrameLayout parent = new FrameLayout(activity);
                        PcGridAdapter adapter = new PcGridAdapter(activity, null, pc -> {}, pc -> {}, pc -> {}, null);
                        ComputerDetails device = new ComputerDetails();
                        device.uuid = "77777777-7777-4777-8777-777777777777";
                        device.name = "QA Desktop";
                        device.serverCert = sampleCertificate;
                        device.pairState = PairingManager.PairState.PAIRED;
                        adapter.addComputer(new PcView.ComputerObject(device));
                        View card = null;
                        for (ComputerDetails.State state : ComputerDetails.State.values()) {
                            device.state = state;
                            card = adapter.getView(0, card, parent);
                            int background = ((ColorDrawable)card.getBackground()).getColor();
                            assertEquals(theme.equals("dark"), Color.luminance(background) < .1f);
                            for (String id : new String[] {"grid_text", "grid_status"}) {
                                TextView label = card.findViewById(activity.getResources().getIdentifier(
                                        id, "id", activity.getPackageName()));
                                float fg = Color.luminance(label.getCurrentTextColor());
                                float bg = Color.luminance(background);
                                assertTrue(theme + " " + state + " " + id,
                                        (Math.max(fg, bg) + .05f) / (Math.min(fg, bg) + .05f) >= 4.5f);
                            }
                            if (state == ComputerDetails.State.ONLINE &&
                                    "true".equals(InstrumentationRegistry.getArguments().getString("captureCard"))) {
                                int width = activity.getResources().getDisplayMetrics().widthPixels;
                                card.measure(View.MeasureSpec.makeMeasureSpec(width, View.MeasureSpec.EXACTLY),
                                        View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED));
                                card.layout(0, 0, width, card.getMeasuredHeight());
                                var bitmap = android.graphics.Bitmap.createBitmap(width, card.getHeight(),
                                        android.graphics.Bitmap.Config.ARGB_8888);
                                card.draw(new android.graphics.Canvas(bitmap));
                                var image = new java.io.File(target.getExternalFilesDir(null), "device-card-" + theme + ".png");
                                try (var output = new java.io.FileOutputStream(image)) {
                                    assertTrue(bitmap.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, output));
                                } catch (java.io.IOException error) { throw new AssertionError(error); }
                                finally { bitmap.recycle(); }
                            }
                        }
                        assertEquals("dark".equals(theme) ? Configuration.UI_MODE_NIGHT_YES : Configuration.UI_MODE_NIGHT_NO,
                                activity.getResources().getConfiguration().uiMode & Configuration.UI_MODE_NIGHT_MASK);
                    });
                } finally {
                    runner.runOnMainSync(activity::finish);
                    runner.waitForIdleSync();
                }
            }
        } finally {
            prefs.edit().putString("display_theme", old).commit();
        }
    }
}
