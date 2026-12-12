package com.limelight.computers;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.TrafficStats;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Process;
import android.os.SystemClock;
import android.provider.Settings;

import com.limelight.Game;
import com.limelight.LimeLog;
import com.limelight.R;
import com.limelight.utils.NetHelper;

import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;

/** Keeps already verified peer connections available while the app has no visible Activity. */
public final class P2pKeepAliveService extends Service {
    private static final String CHANNEL = "piulink_p2p";
    private static final String DISCONNECT = "com.limelight.action.DISCONNECT_P2P";
    private static final int NOTIFICATION_ID = 48015;
    private static final long CHECK_PERIOD_MS = 2_000;
    private static final long NON_WIFI_RETRY_INTERVAL_MS = 60_000;
    private static final AtomicBoolean requested = new AtomicBoolean();
    private static final P2pTrafficBudget budget = new P2pTrafficBudget();
    private static volatile boolean appVisible;
    private static volatile P2pKeepAliveService instance;
    private static long nextNonWifiReconnectAt;

    enum Bearer {
        UNKNOWN, WIFI, NON_WIFI;

        static Bearer classify(NetworkCapabilities capabilities) {
            if (capabilities == null) return UNKNOWN;
            if (capabilities.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)) return NON_WIFI;
            if (capabilities.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)) return WIFI;
            return capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN) ? UNKNOWN : NON_WIFI;
        }
    }

    public static void setAppVisible(boolean visible) {
        appVisible = visible;
        P2pKeepAliveService service = instance;
        if (service != null) service.scheduleCheck();
    }

    private final Handler main = new Handler(Looper.getMainLooper());
    private final Runnable checkRoutes = this::checkRoutes;
    private final ExecutorService maintenance = Executors.newSingleThreadExecutor();
    private volatile boolean canMaintain;
    private volatile boolean canReconnect;
    private volatile boolean limitTraffic;
    private boolean workerBusy;
    private boolean watchingNetwork;
    private final ConnectivityManager.NetworkCallback networks = new ConnectivityManager.NetworkCallback() {
        @Override public void onAvailable(Network network) { scheduleCheck(); }
        @Override public void onLost(Network network) { scheduleCheck(); }
        @Override public void onCapabilitiesChanged(Network network, NetworkCapabilities capabilities) { scheduleCheck(); }
    };

    private void scheduleCheck() {
        main.removeCallbacks(checkRoutes);
        main.post(checkRoutes);
    }

    public static Intent batterySettingsIntent(Context context) {
        return new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                Uri.fromParts("package", context.getPackageName(), null));
    }

    public static void ensureRunning(Context context) {
        if (!DirectInviteTunnel.hasRetainedPaths() || !requested.compareAndSet(false, true)) return;
        try {
            Context app = context.getApplicationContext();
            Intent service = new Intent(app, P2pKeepAliveService.class);
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) app.startForegroundService(service);
            else app.startService(service);
        } catch (IllegalStateException | SecurityException unavailable) {
            requested.set(false);
            LimeLog.warning("Could not start the P2P foreground service: " + unavailable.getClass().getSimpleName());
        }
    }

    @Override public void onCreate() {
        super.onCreate();
        instance = this;
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                NetHelper.connectivity(this).registerDefaultNetworkCallback(networks, main);
                watchingNetwork = true;
            } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
                NetHelper.connectivity(this).registerDefaultNetworkCallback(networks);
                watchingNetwork = true;
            }
        } catch (RuntimeException unavailable) {
            LimeLog.warning("PiuLink will check background P2P networks by polling");
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            getSystemService(NotificationManager.class).createNotificationChannel(new NotificationChannel(
                    CHANNEL, getString(R.string.p2p_keepalive_channel), NotificationManager.IMPORTANCE_LOW));
        }
    }

    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        PendingIntent stop = PendingIntent.getService(this, 0,
                new Intent(this, P2pKeepAliveService.class).setAction(DISCONNECT),
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        PendingIntent powerSettings = PendingIntent.getActivity(this, 1, batterySettingsIntent(this),
                PendingIntent.FLAG_IMMUTABLE);
        Notification.Builder notification = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O
                ? new Notification.Builder(this, CHANNEL) : new Notification.Builder(this);
        notification.setSmallIcon(R.mipmap.ic_launcher)
                .setContentTitle(getString(R.string.p2p_keepalive_active))
                .setContentText(getString(R.string.p2p_keepalive_detail))
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .addAction(0, getString(R.string.p2p_keepalive_battery_settings), powerSettings)
                .addAction(0, getString(R.string.p2p_keepalive_disconnect), stop);
        Intent open = getPackageManager().getLaunchIntentForPackage(getPackageName());
        if (open != null) notification.setContentIntent(PendingIntent.getActivity(this, 0, open,
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT));
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(NOTIFICATION_ID, notification.build(), ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE);
        } else {
            startForeground(NOTIFICATION_ID, notification.build());
        }
        if (intent != null && DISCONNECT.equals(intent.getAction())) {
            new Thread(DirectInviteTunnel::disconnectRetainedPaths, "PiuLink disconnect peers").start();
        }
        main.removeCallbacks(checkRoutes);
        checkRoutes();
        return START_NOT_STICKY;
    }

    private void checkRoutes() {
        if (instance != this) return;
        main.removeCallbacks(checkRoutes);
        if (!DirectInviteTunnel.hasRetainedPaths()) {
            requested.set(false);
            if (DirectInviteTunnel.hasRetainedPaths()) ensureRunning(this);
            else stopSelf();
            return;
        }

        boolean idle = !appVisible && Game.activeInstance == null;
        ConnectivityManager manager = NetHelper.connectivity(this);
        Network active = NetHelper.activeNetwork(manager);
        NetworkCapabilities capabilities = active == null ? null : manager.getNetworkCapabilities(active);
        Bearer bearer = Bearer.classify(capabilities);
        boolean uncappedReconnect = bearer == Bearer.WIFI &&
                !capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN);
        long received = TrafficStats.getUidRxBytes(Process.myUid());
        long sent = TrafficStats.getUidTxBytes(Process.myUid());
        long bytes = received < 0 || sent < 0 ? -1 : received + sent;
        long now = SystemClock.elapsedRealtime();
        limitTraffic = idle && !uncappedReconnect;
        boolean allowed = budget.sample(now, bytes, limitTraffic);
        canMaintain = idle && allowed;
        canReconnect = canMaintain && capabilities != null &&
                (uncappedReconnect || now >= nextNonWifiReconnectAt);
        if (idle && budget.isExhausted()) {
            DirectInviteTunnel.pauseRetainedPaths(manager, bearer);
        }
        if (canMaintain && !workerBusy) {
            workerBusy = true;
            maintenance.execute(() -> {
                boolean attempted = false;
                try {
                    attempted = DirectInviteTunnel.maintainRetainedPaths(this,
                            () -> canMaintain && !appVisible && Game.activeInstance == null,
                            () -> canReconnect && !appVisible && Game.activeInstance == null);
                } finally {
                    boolean chargeAttempt = attempted && (!uncappedReconnect || limitTraffic);
                    main.post(() -> {
                        if (chargeAttempt) nextNonWifiReconnectAt =
                                SystemClock.elapsedRealtime() + NON_WIFI_RETRY_INTERVAL_MS;
                        workerBusy = false;
                    });
                }
            });
        }
        main.postDelayed(checkRoutes, CHECK_PERIOD_MS);
    }

    @Override public void onDestroy() {
        instance = null;
        canMaintain = false;
        canReconnect = false;
        if (watchingNetwork) NetHelper.connectivity(this).unregisterNetworkCallback(networks);
        main.removeCallbacks(checkRoutes);
        maintenance.shutdownNow();
        requested.set(false);
        super.onDestroy();
    }

    @Override public IBinder onBind(Intent intent) { return null; }
}
