package com.limelight.piulink;

import android.content.Context;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** Input routing and demand hints scoped to one foreground stream. All UI state is owned by the main thread. */
public final class SessionInputHints {
    public interface Listener {
        boolean canShowKeyboard();
        void showKeyboard();
        void microphoneUse(boolean active, Boolean supported, boolean checked);
        void viewportPosition(float x, float y, boolean caret, long requestedAt);
    }
    private final Context context;
    private final String host, session, hostId, requestedMicrophoneBackend;
    private final Listener listener;
    private final java.security.cert.X509Certificate certificate;
    private com.limelight.nvstream.http.NvHTTP paired;
    private final Handler ui = new Handler(Looper.getMainLooper());
    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private int click, generation;
    private boolean running, textUnsupported, microphonePollUnsupported, checkingText;
    private long clickedAt;
    private boolean trackCaret, trackPointer, geometryUnsupported;
    private int geometryGeneration;

    public SessionInputHints(Context context, String host, String session, String hostId, java.security.cert.X509Certificate certificate, String requestedMicrophoneBackend, Listener listener) {
        this.context = context.getApplicationContext();
        this.certificate = certificate;
        this.requestedMicrophoneBackend = requestedMicrophoneBackend;
        this.hostId = hostId;
        this.host = host; this.session = session; this.listener = listener;
    }

    public void setRunning(boolean active) {
        if (running == active) return;
        running = active;
        generation++;
        resetViewportPoll();
        cancelTap();
        ui.removeCallbacks(poll);
        if (active) {
            if (!microphonePollUnsupported) ui.post(poll);
            else listener.microphoneUse(false, null, true);
        } else listener.microphoneUse(false, null, false);
    }

    public void close() {
        setRunning(false);
        ui.removeCallbacksAndMessages(null);
        worker.shutdownNow();
    }

    public void cancelTap() { click++; pendingTap = false; ui.removeCallbacks(textProbe); }

    public void tapped() {
        cancelTap();
        if (!running || textUnsupported || !listener.canShowKeyboard()) return;
        pendingTap = true;
        clickedAt = SystemClock.elapsedRealtime();
        ui.postDelayed(textProbe, 150);
    }

    private com.limelight.nvstream.http.NvHTTP paired() throws Exception {
        if (paired == null) paired = new com.limelight.nvstream.http.NvHTTP(
                    new com.limelight.nvstream.http.ComputerDetails.AddressTuple(host, 48989), 48984, "",
                    certificate, com.limelight.binding.PlatformBinding.getCryptoProvider(context));
        return paired;
    }

    public void trackViewport(boolean caret, boolean pointer) {
        if (trackCaret == caret && trackPointer == pointer) return;
        trackCaret = caret;
        trackPointer = pointer;
        resetViewportPoll();
    }

    public void resetViewportPoll() {
        geometryGeneration++;
        ui.removeCallbacks(geometryPoll);
        if (running && !geometryUnsupported && (trackCaret || trackPointer)) ui.post(geometryPoll);
    }

    private final Runnable geometryPoll = new Runnable() {
        public void run() {
            final int epoch = geometryGeneration;
            final boolean caret = trackCaret;
            worker.execute(() -> {
                org.json.JSONObject point = null;
                long requestedAt = SystemClock.uptimeMillis();
                boolean unsupported = false;
                try {
                    point = DisplayInventoryClient.inputGeometry(context, host, session,
                            caret ? "viewportCaret" : "viewportPointer", paired(), hostId, false).optJSONObject(caret ? "caret" : "pointer");
                } catch (DisplayInventoryClient.SessionError ex) {
                    unsupported = unavailable(ex.reason);
                } catch (Exception ignored) { }
                final boolean unavailable = unsupported;
                final float x = point == null ? Float.NaN : (float)point.optDouble("x");
                final float y = point == null ? Float.NaN : (float)point.optDouble("y");
                ui.post(() -> {
                    if (epoch != geometryGeneration || !running) return;
                    listener.viewportPosition(x, y, caret, requestedAt);
                    geometryUnsupported = unavailable;
                    if (!unavailable) ui.postDelayed(this, 160);
                });
            });
        }
    };

    private static boolean unavailable(String reason) {
        return "unsupported".equals(reason) || "feature_unavailable".equals(reason) || "invalid_request".equals(reason);
    }

    private org.json.JSONObject read(String action) {
        try {
            return DisplayInventoryClient.inputGeometry(context, host, session, action, paired(), hostId,
                    "usbip".equals(requestedMicrophoneBackend) && "virtualMicrophoneUse".equals(action));
        }
        catch (DisplayInventoryClient.SessionError error) {
            if (unavailable(error.reason)) ui.post(() -> {
                if ("textFocus".equals(action)) textUnsupported = true;
                else microphonePollUnsupported = true;
            });
        } catch (Exception ignored) { /* Transient loss: manual controls remain available. */ }
        return null;
    }

    private final Runnable textProbe = new Runnable() {
        public void run() {
            if (!running || checkingText || !listener.canShowKeyboard()) return;
            final int request = click;
            checkingText = true;
            worker.execute(() -> {
                org.json.JSONObject status = read("textFocus");
                boolean editable = status != null && status.optBoolean("active");
                ui.post(() -> {
                    checkingText = false;
                    if (!running || SystemClock.elapsedRealtime() - clickedAt > 1500) return;
                    if (click != request) {
                        if (pendingTap) { ui.removeCallbacks(this); ui.post(this); }
                    } else if (editable && listener.canShowKeyboard()) {
                        listener.showKeyboard();
                    }
                });
            });
        }
    };
    private boolean pendingTap;

    static Boolean microphoneSupported(org.json.JSONObject status, String requestedBackend) {
        if (status == null) return null;
        Boolean supported = status.opt("supported") instanceof Boolean ? (Boolean)status.opt("supported") : null;
        if (requestedBackend == null || Boolean.FALSE.equals(supported)) return supported;
        org.json.JSONArray offered = status.optJSONArray("backends");
        if (offered == null) return false;
        for (int i = 0; i < offered.length(); i++) {
            if (requestedBackend.equals(offered.opt(i))) return true;
        }
        return false;
    }

    static boolean microphoneDemand(org.json.JSONObject status, String requestedBackend) {
        // The USB endpoint is attached by manual sharing. Demand from another endpoint cannot start it.
        return !"usbip".equals(requestedBackend) && status != null && status.optBoolean("active");
    }

    private final Runnable poll = new Runnable() {
        public void run() {
            if (!running) return;
            int epoch = generation;
            worker.execute(() -> {
                org.json.JSONObject status = read("virtualMicrophoneUse");
                Boolean supported = microphoneSupported(status, requestedMicrophoneBackend);
                ui.post(() -> {
                    if (!running || generation != epoch) return;
                    listener.microphoneUse(microphoneDemand(status, requestedMicrophoneBackend), supported, true);
                    if (!microphonePollUnsupported) ui.postDelayed(this, status == null ? 3000 : 1200);
                });
            });
        }
    };
}
