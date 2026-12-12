package com.limelight.preferences;

import com.limelight.utils.ThemedActivity;
import android.app.PendingIntent;
import android.content.Intent;
import android.content.pm.PackageInstaller;
import android.net.Uri;
import android.os.Bundle;
import android.provider.Settings;
import android.widget.Button;
import android.widget.TextView;
import com.limelight.BuildConfig;
import com.limelight.R;
import com.limelight.piulink.NativeTunnel;
import org.json.JSONObject;
import java.io.File;
import java.io.FileInputStream;
import java.io.OutputStream;

public class UpdateActivity extends ThemedActivity {
    private TextView status;
    private Button action;
    private File verified;
    private final String channel = BuildConfig.UPDATE_CHANNEL;

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        com.limelight.utils.UiHelper.setLocale(this);
        setTitle(R.string.check_for_update);
        setContentView(R.layout.activity_update);
        com.limelight.utils.UiHelper.notifyNewRootView(this);
        findViewById(R.id.addPcBackButton).setOnClickListener(v -> finish());
        ((TextView)findViewById(R.id.installedVersion)).setText(getString(R.string.update_installed_version, BuildConfig.VERSION_NAME));
        status = findViewById(R.id.updateStatus);
        action = findViewById(R.id.updateAction);
        if (!installStatus(getIntent())) check();
    }
    private void busy(String text) { status.setText(text); findViewById(R.id.updateBusy).setVisibility(android.view.View.VISIBLE); action.setVisibility(android.view.View.GONE); }
    private void offer(String text, String label, Runnable next) {
        if (isFinishing() || isDestroyed()) return;
        findViewById(R.id.updateBusy).setVisibility(android.view.View.GONE);
        status.setText(text); action.setText(label); action.setVisibility(android.view.View.VISIBLE);
        action.setOnClickListener(v -> next.run());
    }
    private void failed(Exception error) {
        runOnUiThread(() -> offer(getString(R.string.update_failed, error.getLocalizedMessage()), getString(R.string.update_retry), this::check));
    }
    private void check() {
        busy(getString(R.string.update_checking));
        new Thread(() -> {
            try {
                String json = NativeTunnel.checkUpdate(channel, BuildConfig.VERSION_NAME);
                if ("null".equals(json)) runOnUiThread(() -> offer(getString(R.string.update_current), getString(android.R.string.ok), this::finish));
                else {
                    JSONObject release = new JSONObject(json);
                    String version = release.getString("version");
                    String sha256 = release.getString("sha256");
                    runOnUiThread(() -> offer(getString(R.string.update_available, version), getString(R.string.update_download), () -> download(version, sha256)));
                }
            } catch (Exception e) { failed(e); }
        }, "PiuLink update check").start();
    }
    private void download(String version, String sha256) {
        busy(getString(R.string.update_preparing));
        new Thread(() -> {
            try {
                JSONObject result = new JSONObject(NativeTunnel.prepareConfirmedUpdate(channel, BuildConfig.VERSION_NAME,
                        new File(getCacheDir(), "updates").getAbsolutePath(), getApplicationInfo().sourceDir, version, sha256));
                File apk = new File(result.getString("path"));
                String text = getString(R.string.update_available, version) + "\n" + getString(R.string.update_verified,
                        result.getLong("downloaded") / 1048576.0, result.getLong("reused") / 1048576.0);
                runOnUiThread(() -> { verified = apk; offer(text, getString(R.string.update_install), this::install); });
            } catch (Exception e) { failed(e); }
        }, "PiuLink update download").start();
    }
    private void install() {
        if (!getPackageManager().canRequestPackageInstalls()) {
            startActivity(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:" + getPackageName())));
            return;
        }
        busy(getString(R.string.update_installing));
        new Thread(() -> {
            PackageInstaller installer = getPackageManager().getPackageInstaller();
            int id = -1;
            try {
                PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
                params.setAppPackageName(getPackageName());
                id = installer.createSession(params);
                try (PackageInstaller.Session session = installer.openSession(id)) {
                    try (FileInputStream in = new FileInputStream(verified); OutputStream out = session.openWrite("base.apk", 0, verified.length())) {
                        byte[] buf = new byte[65536]; int n;
                        while ((n = in.read(buf)) != -1) out.write(buf, 0, n);
                        session.fsync(out);
                    }
                    Intent result = new Intent(this, UpdateActivity.class).setAction("piulink.update.INSTALL_RESULT")
                            .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
                    session.commit(PendingIntent.getActivity(this, id, result, PendingIntent.FLAG_UPDATE_CURRENT |
                            (android.os.Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0)).getIntentSender());
                }
            } catch (Exception e) { if (id != -1) installer.abandonSession(id); failed(e); }
        }, "PiuLink package installer").start();
    }
    @Override protected void onNewIntent(Intent intent) { super.onNewIntent(intent); installStatus(intent); }
    private boolean installStatus(Intent result) {
        if (!"piulink.update.INSTALL_RESULT".equals(result.getAction())) return false;
        int code = result.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
        if (code == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            Intent confirm = result.getParcelableExtra(Intent.EXTRA_INTENT);
            if (confirm != null) startActivity(confirm);
        } else offer(code == PackageInstaller.STATUS_SUCCESS ? getString(R.string.update_done) : getString(R.string.update_incomplete),
                getString(android.R.string.ok), this::finish);
        return true;
    }
}
