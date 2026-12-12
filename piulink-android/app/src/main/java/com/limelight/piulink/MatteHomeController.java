package com.limelight.piulink;

import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.Intent;
import android.content.SharedPreferences;
import android.os.Build;
import android.preference.PreferenceManager;
import android.view.View;
import android.view.ViewGroup;
import android.webkit.JavascriptInterface;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Toast;

import androidx.core.graphics.Insets;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowInsetsCompat;

import com.journeyapps.barcodescanner.ScanOptions;
import com.limelight.BuildConfig;
import com.limelight.AppView;
import com.limelight.LimeLog;
import com.limelight.R;
import com.limelight.binding.PlatformBinding;
import com.limelight.computers.ComputerManagerService;
import com.limelight.computers.ConnectionHistory;
import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.NvApp;
import com.limelight.nvstream.http.NvHTTP;
import com.limelight.nvstream.http.PairingManager;
import com.limelight.preferences.AddComputerManually;
import com.limelight.preferences.LogActivity;
import com.limelight.preferences.PreferenceConfiguration;
import com.limelight.preferences.StreamSettings;
import com.limelight.preferences.UpdateActivity;
import com.limelight.utils.NetHelper;
import com.limelight.utils.ServerHelper;
import com.limelight.utils.TailscaleLauncher;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.util.List;

/**
 * Full-screen Matte Glass WebView controller for touchscreen phone/tablet home UI.
 */
public final class MatteHomeController {
    public static final String ASSET_URL = "file:///android_asset/matte_ui/index.html";
    private static final String PREF_TRANSPARENT = "matte_transparent";
    private static final String PREF_REDUCED_MOTION = "matte_reduced_motion";

    public interface Callbacks {
        ComputerDetails findComputer(String uuid);
        ComputerManagerService.ComputerManagerBinder getManagerBinder();
        void connectDesktop(ComputerDetails pc, boolean invitationOnly);
        void cancelConnect();
        void scanQr(Intent scanIntent);
        void addManual(String raw);
        void refreshDiscovery();
        void openHistory();
        void openDeviceRoutes(ComputerDetails pc);
        void wakeComputer(ComputerDetails pc);
        void openSsh(ComputerDetails pc);
        void sendFile(ComputerDetails pc);
        void openAssistant(ComputerDetails pc);
        void quitRunningApp(ComputerDetails pc);
        void removeComputer(ComputerDetails pc);
        void openAppList(ComputerDetails pc, boolean showHidden);
        void cancelPairing();
        void submitAccessPassword(String password);
        void requestOwnerApproval();
        void onComputersSynced();
    }

    private final Activity activity;
    private final Callbacks callbacks;
    private final WebView webView;

    private boolean pageLoaded;
    private float lastTopDp = 24f;
    private float lastBottomDp = 16f;
    private String lastComputersJson = "[]";
    private boolean connectingActive;
    private String connectingText = "";
    private String connectingUuid = "";
    private String activePairingJson;

    @SuppressLint("SetJavaScriptEnabled")
    public MatteHomeController(Activity activity, Callbacks callbacks) {
        this.activity = activity;
        this.callbacks = callbacks;
        this.webView = new WebView(activity);
        this.webView.setLayoutParams(new ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT));
        this.webView.setBackgroundColor(0xFFB8C8CA);
        this.webView.setOverScrollMode(View.OVER_SCROLL_NEVER);
        this.webView.setVerticalScrollBarEnabled(false);
        this.webView.setHorizontalScrollBarEnabled(false);

        WebSettings settings = this.webView.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        settings.setAllowFileAccessFromFileURLs(false);
        settings.setAllowUniversalAccessFromFileURLs(false);
        settings.setSupportZoom(false);
        settings.setBuiltInZoomControls(false);
        settings.setDisplayZoomControls(false);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.LOLLIPOP) {
            settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        }

        this.webView.addJavascriptInterface(new NativeBridge(), "PiuLinkNative");
        this.webView.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                String url = request != null && request.getUrl() != null ? request.getUrl().toString() : "";
                return !ASSET_URL.equals(url);
            }

            @Override
            public boolean shouldOverrideUrlLoading(WebView view, String url) {
                return !ASSET_URL.equals(url);
            }

            @Override
            public void onPageFinished(WebView view, String url) {
                pageLoaded = true;
                pushInsets(lastTopDp, lastBottomDp);
                pushComputers(lastComputersJson);
                if (connectingActive) {
                    pushConnectingState(true, connectingText, connectingUuid);
                }
                if (activePairingJson != null) {
                    pushPairingEvent(activePairingJson);
                }
            }
        });

        attachInsets();
        this.webView.loadUrl(ASSET_URL);
    }

    static JSONArray launcherItems(List<NvApp> apps, java.util.Set<Integer> hidden) throws org.json.JSONException {
        JSONArray items = new JSONArray();
        NvApp desktop = AppView.findPublishedDesktop(apps, hidden);
        for (NvApp app : apps) {
            if (app.getAppId() <= 0 || hidden.contains(app.getAppId())) continue;
            JSONObject entry = new JSONObject();
            entry.put("id", app.getAppId());
            entry.put("name", app.getAppName());
            entry.put("hdr", app.isHdrSupported());
            entry.put("desktop", app == desktop);
            items.put(entry);
        }
        return items;
    }

    public WebView getWebView() {
        return webView;
    }

    public boolean isPageLoaded() {
        return pageLoaded;
    }

    public void attachInsets() {
        ViewCompat.setOnApplyWindowInsetsListener(webView, (v, windowInsets) -> {
            Insets bars = windowInsets.getInsets(
                    WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout());
            float density = activity.getResources().getDisplayMetrics().density;
            if (density <= 0f) density = 1f;
            lastTopDp = bars.top / density;
            lastBottomDp = bars.bottom / density;
            pushInsets(lastTopDp, lastBottomDp);
            return WindowInsetsCompat.CONSUMED;
        });
        ViewCompat.requestApplyInsets(webView);
    }

    public void syncComputers(List<ComputerDetails> computers) {
        JSONArray array = new JSONArray();
        if (computers != null) {
            for (ComputerDetails details : computers) {
                if (details == null || details.uuid == null) continue;
                try {
                    JSONObject item = new JSONObject();
                    item.put("uuid", details.uuid);
                    item.put("name", details.name != null ? details.name : "");
                    item.put("remark", DeviceRemarks.get(activity, details.uuid));
                    item.put("online", details.state == ComputerDetails.State.ONLINE);
                    item.put("paired", details.pairState == PairingManager.PairState.PAIRED);
                    item.put("hasCert", details.serverCert != null);
                    item.put("state", details.state != null ? details.state.name() : "UNKNOWN");
                    item.put("runningGameId", details.runningGameId);
                    item.put("activeAddress", details.activeAddress != null ? details.activeAddress.toString() : "");
                    item.put("hasInvite", ConnectionHistory.hasAcceptedInvite(activity, details.uuid));
                    item.put("lastUsed", ConnectionHistory.latestUsedMs(activity, details.uuid));
                    array.put(item);
                } catch (JSONException ignored) {
                }
            }
        }
        lastComputersJson = array.toString();
        pushComputers(lastComputersJson);
    }

    public void setConnectingState(boolean active, String text, String uuid) {
        connectingActive = active;
        connectingText = text != null ? text : "";
        connectingUuid = uuid != null ? uuid : "";
        pushConnectingState(connectingActive, connectingText, connectingUuid);
    }

    public String getConnectingUuid() {
        return connectingUuid;
    }

    public void showAccessPrompt(String title, String message, String error, String expectedUuid, boolean busy) {
        try {
            JSONObject obj = new JSONObject();
            obj.put("mode", "access");
            obj.put("title", title != null ? title : "");
            obj.put("message", message != null ? message : "");
            obj.put("error", error != null ? error : "");
            obj.put("expectedUuid", expectedUuid != null ? expectedUuid : "");
            obj.put("busy", busy);
            activePairingJson = obj.toString();
            pushPairingEvent(activePairingJson);
        } catch (JSONException ignored) {
        }
    }

    public void dismissPairing() {
        activePairingJson = null;
        try {
            JSONObject obj = new JSONObject();
            obj.put("type", "dismiss");
            pushPairingEvent(obj.toString());
        } catch (JSONException ignored) {
        }
    }

    public void showToast(String message) {
        if (message == null || message.isEmpty()) return;
        runOnUi(() -> {
            if (pageLoaded) {
                evalJs("if(window.onToast)window.onToast(" + JSONObject.quote(message) + ");");
            } else {
                Toast.makeText(activity, message, Toast.LENGTH_SHORT).show();
            }
        });
    }

    public void reloadSettings() {
        runOnUi(() -> {
            if (pageLoaded) {
                evalJs("if(typeof loadSettingsFromNative==='function'){loadSettingsFromNative();if(state.modal)renderModal();}");
            }
        });
    }

    public void onBackPressed(Runnable fallback) {
        runOnUi(() -> {
            if (!pageLoaded) {
                fallback.run();
                return;
            }
            webView.evaluateJavascript("Boolean(window.onAndroidBack && window.onAndroidBack())", value -> {
                if (!"true".equals(value)) {
                    fallback.run();
                }
            });
        });
    }

    public void destroy() {
        pageLoaded = false;
        ViewGroup parent = webView.getParent() instanceof ViewGroup ? (ViewGroup) webView.getParent() : null;
        if (parent != null) {
            parent.removeView(webView);
        }
        webView.removeJavascriptInterface("PiuLinkNative");
        webView.stopLoading();
        webView.destroy();
    }

    private void pushInsets(float topDp, float bottomDp) {
        runOnUi(() -> {
            if (pageLoaded) {
                evalJs("if(window.onInsetsChanged)window.onInsetsChanged(" + topDp + "," + bottomDp + ");");
            }
        });
    }

    private void pushComputers(String json) {
        runOnUi(() -> {
            if (pageLoaded) {
                evalJs("if(window.onComputersUpdated)window.onComputersUpdated(" + JSONObject.quote(json) + ");");
            }
        });
    }

    private void pushConnectingState(boolean active, String text, String uuid) {
        runOnUi(() -> {
            if (pageLoaded) {
                evalJs("if(window.onConnectingState)window.onConnectingState("
                        + active + "," + JSONObject.quote(text) + "," + JSONObject.quote(uuid) + ");");
            }
        });
    }

    private void pushPairingEvent(String json) {
        runOnUi(() -> {
            if (pageLoaded) {
                evalJs("if(window.onPairingEvent)window.onPairingEvent(" + JSONObject.quote(json) + ");");
            }
        });
    }

    private void evalJs(String script) {
        if (!activity.isFinishing() && !activity.isDestroyed()) {
            webView.evaluateJavascript(script, null);
        }
    }

    private void runOnUi(Runnable action) {
        if (activity.isFinishing() || activity.isDestroyed()) return;
        activity.runOnUiThread(() -> {
            if (!activity.isFinishing() && !activity.isDestroyed()) {
                action.run();
            }
        });
    }

    private final class NativeBridge {
        @JavascriptInterface
        public void connectDesktop(String uuid, boolean invitationOnly) {
            runOnUi(() -> {
                ComputerDetails pc = callbacks.findComputer(uuid);
                if (pc == null) {
                    showToast(activity.getString(R.string.error_pc_offline));
                    return;
                }
                callbacks.connectDesktop(pc, invitationOnly);
            });
        }

        @JavascriptInterface
        public void cancelConnect() {
            runOnUi(() -> {
                callbacks.cancelConnect();
                setConnectingState(false, "", "");
            });
        }

        @JavascriptInterface
        public void scanQr() {
            runOnUi(() -> {
                Intent scanIntent = new ScanOptions()
                        .setDesiredBarcodeFormats("QR_CODE")
                        .setCaptureActivity(InviteScanActivity.class)
                        .setOrientationLocked(false)
                        .setBeepEnabled(false)
                        .setBarcodeImageEnabled(false)
                        .createScanIntent(activity);
                callbacks.scanQr(scanIntent);
            });
        }

        @JavascriptInterface
        public void addManual(String raw) {
            runOnUi(() -> callbacks.addManual(raw != null ? raw : ""));
        }

        @JavascriptInterface
        public void refreshDiscovery() {
            runOnUi(callbacks::refreshDiscovery);
        }

        @JavascriptInterface
        public void openHistory() {
            runOnUi(callbacks::openHistory);
        }

        @JavascriptInterface
        public void openDeviceRoutes(String uuid) {
            runOnUi(() -> {
                ComputerDetails pc = callbacks.findComputer(uuid);
                if (pc != null) {
                    callbacks.openDeviceRoutes(pc);
                }
            });
        }

        @JavascriptInterface
        public void openTailscale() {
            runOnUi(() -> TailscaleLauncher.openAppOrPlayStore(activity));
        }

        @JavascriptInterface
        public void openSetupWizard() {
            runOnUi(() -> activity.startActivity(new Intent(activity, SetupActivity.class)));
        }

        @JavascriptInterface
        public void openExternalUrl(String url) {
            final String target = url != null ? url.trim() : null;
            if (target == null || !target.startsWith("https://")) {
                return;
            }
            runOnUi(() -> {
                try {
                    activity.startActivity(new Intent(Intent.ACTION_VIEW, android.net.Uri.parse(target))
                            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
                } catch (Exception e) {
                    LimeLog.warning("MatteHomeController.openExternalUrl failed: " + e.getMessage());
                    showToast("无法打开外部链接");
                }
            });
        }

        @JavascriptInterface
        public void setRemark(String uuid, String remark) {
            runOnUi(() -> {
                if (uuid == null || uuid.isEmpty()) return;
                DeviceRemarks.set(activity, uuid, remark != null ? remark : "");
                callbacks.onComputersSynced();
            });
        }

        @JavascriptInterface
        public void wakeComputer(String uuid) {
            runOnUi(() -> {
                ComputerDetails pc = callbacks.findComputer(uuid);
                if (pc != null) {
                    callbacks.wakeComputer(pc);
                }
            });
        }

        @JavascriptInterface
        public void openSsh(String uuid) {
            runOnUi(() -> {
                ComputerDetails pc = callbacks.findComputer(uuid);
                if (pc != null) {
                    callbacks.openSsh(pc);
                }
            });
        }

        @JavascriptInterface
        public void sendFile(String uuid) {
            runOnUi(() -> {
                ComputerDetails pc = callbacks.findComputer(uuid);
                if (pc != null) {
                    callbacks.sendFile(pc);
                }
            });
        }

        @JavascriptInterface
        public void openAssistant(String uuid) {
            runOnUi(() -> {
                ComputerDetails pc = callbacks.findComputer(uuid);
                if (pc != null) {
                    callbacks.openAssistant(pc);
                }
            });
        }

        @JavascriptInterface
        public void quitRunningApp(String uuid) {
            runOnUi(() -> {
                ComputerDetails pc = callbacks.findComputer(uuid);
                if (pc != null && pc.runningGameId != 0) {
                    callbacks.quitRunningApp(pc);
                }
            });
        }

        @JavascriptInterface
        public void removeComputer(String uuid) {
            runOnUi(() -> {
                ComputerDetails pc = callbacks.findComputer(uuid);
                if (pc != null) {
                    callbacks.removeComputer(pc);
                }
            });
        }

        @JavascriptInterface
        public void loadApps(String uuid) {
            new Thread(() -> {
                JSONObject res = new JSONObject();
                JSONArray items = new JSONArray();
                String error = "";
                try {
                    res.put("uuid", uuid != null ? uuid : "");
                    ComputerDetails pc = callbacks.findComputer(uuid);
                    ComputerManagerService.ComputerManagerBinder binder = callbacks.getManagerBinder();
                    if (pc == null || binder == null) {
                        error = activity.getString(R.string.error_manager_not_running);
                    } else if (pc.state != ComputerDetails.State.ONLINE || pc.activeAddress == null) {
                        error = activity.getString(R.string.error_pc_offline);
                    } else if (pc.serverCert == null) {
                        error = activity.getString(R.string.pair_fail);
                    } else {
                        NvHTTP http = new NvHTTP(ServerHelper.getCurrentAddressFromComputer(pc),
                                pc.httpsPort, binder.getUniqueId(), pc.serverCert,
                                PlatformBinding.getCryptoProvider(activity));
                        NetHelper.bindToDirectLocalNetwork(activity, http,
                                ServerHelper.getCurrentAddressFromComputer(pc).address);
                        List<NvApp> apps = http.getAppList();
                        items = launcherItems(apps, AppView.readHiddenAppIds(activity, pc.uuid));
                    }
                } catch (Exception e) {
                    LimeLog.warning("MatteHomeController.loadApps failed: " + e.getMessage());
                    error = e.getLocalizedMessage() != null && !e.getLocalizedMessage().isEmpty()
                            ? e.getLocalizedMessage()
                            : e.getClass().getSimpleName();
                }
                try {
                    res.put("items", items);
                    res.put("error", error);
                } catch (JSONException ignored) {
                }
                final String payload = res.toString();
                runOnUi(() -> {
                    if (pageLoaded) {
                        evalJs("if(window.onAppsLoaded)window.onAppsLoaded(" + JSONObject.quote(payload) + ");");
                    }
                });
            }, "PiuLink Matte loadApps").start();
        }

        @JavascriptInterface
        public void launchApp(String uuid, int appId, String appName, boolean hdr) {
            runOnUi(() -> {
                ComputerDetails pc = callbacks.findComputer(uuid);
                ComputerManagerService.ComputerManagerBinder binder = callbacks.getManagerBinder();
                if (pc == null || binder == null) {
                    showToast(activity.getString(R.string.error_manager_not_running));
                    return;
                }
                ServerHelper.doStart(activity, new NvApp(appName != null ? appName : "", appId, hdr), pc, binder);
            });
        }

        @JavascriptInterface
        public void openAppList(String uuid, boolean showHidden) {
            runOnUi(() -> {
                ComputerDetails pc = callbacks.findComputer(uuid);
                if (pc != null) {
                    callbacks.openAppList(pc, showHidden);
                }
            });
        }

        @JavascriptInterface
        public String getSettingsJson() {
            SharedPreferences prefs = PreferenceManager.getDefaultSharedPreferences(activity);
            PreferenceConfiguration cfg = PreferenceConfiguration.readPreferences(activity);
            JSONObject obj = new JSONObject();
            try {
                String res = prefs.getString("list_resolution", "1280x720");
                String fps = prefs.getString("list_fps", "30");
                int bitrate = prefs.getInt("seekbar_bitrate_kbps", 0);
                if (bitrate <= 0) bitrate = cfg.bitrate;
                obj.put("resolution", res);
                obj.put("fps", fps);
                obj.put("bitrateKbps", bitrate);
                obj.put("autoBitrate", prefs.getBoolean("checkbox_auto_bitrate", true));
                obj.put("smartDisplay", prefs.getBoolean("checkbox_smart_display", true));
                obj.put("trackpad", prefs.getBoolean("checkbox_touchscreen_trackpad", true));
                obj.put("absMouse", prefs.getBoolean("checkbox_absolute_mouse_mode", false));
                obj.put("localCursor", prefs.getBoolean("checkbox_local_cursor", false));
                obj.put("hostAudio", prefs.getBoolean("checkbox_host_audio", false));
                obj.put("videoFormat", prefs.getString("video_format", "auto"));
                obj.put("hdr", prefs.getBoolean("checkbox_enable_hdr", false));
                obj.put("perfOverlay", prefs.getBoolean("checkbox_enable_perf_overlay", false));
                obj.put("transparent", prefs.getBoolean(PREF_TRANSPARENT, true));
                obj.put("reducedMotion", prefs.getBoolean(PREF_REDUCED_MOTION, false));
                obj.put("customPort", NvHTTP.getConfiguredCustomHttpPort(activity));
                obj.put("defaultPort", NvHTTP.DEFAULT_HTTP_PORT);
                obj.put("version", BuildConfig.VERSION_NAME);
            } catch (JSONException ignored) {
            }
            return obj.toString();
        }

        @JavascriptInterface
        public void setPref(String key, String val) {
            if (key == null || val == null) return;
            SharedPreferences prefs = PreferenceManager.getDefaultSharedPreferences(activity);
            SharedPreferences.Editor editor = prefs.edit();
            switch (key) {
                case "list_resolution":
                case "list_fps":
                case "video_format":
                    editor.putString(key, val);
                    break;
                case "seekbar_bitrate_kbps":
                    try {
                        int kbps = Math.max(500, Math.min(150000, Math.round(Float.parseFloat(val))));
                        editor.putInt(key, kbps);
                    } catch (NumberFormatException ignored) {
                        return;
                    }
                    break;
                case NvHTTP.PREF_CUSTOM_HTTP_PORT:
                    try {
                        int port = Integer.parseInt(val.trim());
                        if (port == 0) {
                            editor.remove(NvHTTP.PREF_CUSTOM_HTTP_PORT);
                        } else if (port >= NvHTTP.MIN_CUSTOM_PORT && port <= NvHTTP.MAX_CUSTOM_PORT) {
                            editor.putInt(NvHTTP.PREF_CUSTOM_HTTP_PORT, port);
                        } else {
                            return;
                        }
                    } catch (NumberFormatException ignored) {
                        return;
                    }
                    break;
                case "checkbox_auto_bitrate":
                case "checkbox_smart_display":
                case "checkbox_touchscreen_trackpad":
                case "checkbox_absolute_mouse_mode":
                case "checkbox_local_cursor":
                case "checkbox_host_audio":
                case "checkbox_enable_hdr":
                case "checkbox_enable_perf_overlay":
                case PREF_TRANSPARENT:
                case PREF_REDUCED_MOTION:
                    editor.putBoolean(key, Boolean.parseBoolean(val));
                    break;
                default:
                    return;
            }
            editor.apply();
        }

        @JavascriptInterface
        public void openFullSettings() {
            runOnUi(() -> activity.startActivity(new Intent(activity, StreamSettings.class)));
        }

        @JavascriptInterface
        public void openUpdates() {
            runOnUi(() -> activity.startActivity(new Intent(activity, UpdateActivity.class)));
        }

        @JavascriptInterface
        public void openLogs() {
            runOnUi(() -> activity.startActivity(new Intent(activity, LogActivity.class)));
        }

        @JavascriptInterface
        public void cancelPairing() {
            runOnUi(() -> {
                activePairingJson = null;
                callbacks.cancelPairing();
            });
        }

        @JavascriptInterface
        public void submitAccessPassword(String pwd) {
            runOnUi(() -> callbacks.submitAccessPassword(pwd != null ? pwd : ""));
        }

        @JavascriptInterface
        public void requestOwnerApproval() {
            runOnUi(callbacks::requestOwnerApproval);
        }
    }
}
