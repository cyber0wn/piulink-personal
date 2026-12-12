package com.limelight.piulink.access;

import android.content.Context;
import android.net.Network;
import android.os.SystemClock;

import com.limelight.R;
import com.limelight.binding.PlatformBinding;
import com.limelight.utils.NetHelper;

import java.io.IOException;
import java.net.InetSocketAddress;
import java.net.InetAddress;
import java.net.InterfaceAddress;
import java.net.NetworkInterface;
import java.net.SocketException;
import java.net.Socket;
import java.util.Locale;
import java.util.concurrent.ConcurrentHashMap;

public final class DeviceAccessFlow {
    public static final int DEFAULT_PORT = 48011;
    private static final ConcurrentHashMap<String, Integer> discoveredPorts = new ConcurrentHashMap<>();
    private static final String PREFS = "piulink_access_hosts";
    private static final ConcurrentHashMap<String, SavedPermit> permits = new ConcurrentHashMap<>();
    private static final ConcurrentHashMap<String, PendingPermit> pendingPermits = new ConcurrentHashMap<>();

    public static final class ConfirmHost extends IOException {
        public final String fingerprint;
        public ConfirmHost(String fingerprint) { super("Confirm host identity"); this.fingerprint = fingerprint; }
    }

    private static String portKey(String hostId, String address) {
        return "port:" + key(hostId) + "@" + address.toLowerCase(Locale.ROOT);
    }

    public static void noteCompanionPort(String hostId, String address, int port) {
        if (hostId == null || address == null) return;
        String route = portKey(hostId, address);
        discoveredPorts.put(route, port >= 1 && port <= 65535 ? port : DEFAULT_PORT);
    }

    public static int companionPort(Context context, String hostId, String address) {
        if (hostId == null || address == null || com.limelight.computers.DirectInviteTunnel.isEndpoint(address))
            return DEFAULT_PORT;
        String route = portKey(hostId, address);
        Integer hinted = discoveredPorts.get(route);
        if (hinted != null) return hinted;
        android.content.SharedPreferences prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        return prefs.contains(key(hostId)) ? prefs.getInt(route, DEFAULT_PORT) : DEFAULT_PORT;
    }

    public static String discoverKey(Context context, String address, int port) throws IOException {
        Network network = NetHelper.getBindableLocalNetworkForAddress(context, NetHelper.stripIpv6Zone(address));
        try { return discoverAt(address, port, network); }
        catch (IOException error) {
            if (network == null || !NetHelper.isNetworkBindingDenied(error)) throw error;
            return discoverAt(address, port, null);
        }
    }

    private static String discoverAt(String address, int port, Network network) throws IOException {
        try (Socket socket = network == null ? new Socket() : network.getSocketFactory().createSocket()) {
            socket.connect(new InetSocketAddress(address, port), 1500);
            socket.setSoTimeout(1800);
            socket.getOutputStream().write(2);
            byte[] bytes = new byte[64];
            new java.io.DataInputStream(socket.getInputStream()).readFully(bytes);
            String key = new String(bytes, java.nio.charset.StandardCharsets.US_ASCII);
            if (!key.matches("[A-F0-9]{64}")) throw new IOException("Invalid identity response");
            return key;
        }
    }

    public static final class AuthRequired extends IOException {
        public final String status;
        public AuthRequired(String status) {
            super("PiuLink connection authorization " + status);
            this.status = status;
        }
    }

    public static int passwordPrompt(String status) {
        switch (status) {
            case "PasswordRequired": return R.string.device_access_password;
            case "PasswordRejected": return R.string.device_access_password_wrong;
            case "ApprovalTimedOut": return R.string.device_approval_timeout;
            case "ApprovalInterrupted": return R.string.device_approval_no_reply;
            default: return 0;
        }
    }

    private static final ConcurrentHashMap<String, String> sessionMethods = new ConcurrentHashMap<>();
    public static String sessionMethod(String hostId) {
        return hostId == null ? "" : sessionMethods.getOrDefault(key(hostId), "");
    }

    private static final class SavedPermit {
        final String address;
        final String value;
        final long expires = SystemClock.elapsedRealtime() + 30000;

        SavedPermit(String address, String value) {
            this.address = address;
            this.value = value;
        }
    }

    private static final class PendingPermit {
        final String address;
        final java.util.concurrent.FutureTask<SavedPermit> task;

        PendingPermit(String address, java.util.concurrent.FutureTask<SavedPermit> task) {
            this.address = address;
            this.task = task;
        }
    }

    private DeviceAccessFlow() { }

    private static String key(String hostId) {
        return hostId.toLowerCase(Locale.ROOT);
    }

    public static String pinnedKey(Context context, String hostId) {
        return hostId == null ? null : context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
                .getString(key(hostId), null);
    }

    public static void remember(Context context, String hostId, String hostKey, String address, int port, String permit, String method) {
        sessionMethods.put(key(hostId), method);
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString(key(hostId), hostKey)
                .putInt(portKey(hostId, address), port).apply();
        permits.put(key(hostId), new SavedPermit(address, permit));
    }

    public static void forget(Context context, String hostId) {
        android.content.SharedPreferences prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        android.content.SharedPreferences.Editor editor = prefs.edit().remove(key(hostId));
        String prefix = "port:" + key(hostId) + "@";
        for (String route : prefs.getAll().keySet()) if (route.startsWith(prefix)) editor.remove(route);
        editor.apply();
        for (String route : discoveredPorts.keySet()) if (route.startsWith(prefix)) discoveredPorts.remove(route);
        permits.remove(key(hostId));
        sessionMethods.remove(key(hostId));
    }

    public static DeviceAccessClient.Result authorize(Context context, String address, String pin,
                                                      String password, byte[] invitation) throws Exception {
        return authorize(context, address, pin, password, invitation, false, false);
    }

    public static DeviceAccessClient.Result authorize(Context context, String address, String pin,
            String password, byte[] invitation, boolean askOwner, boolean directAddress) throws Exception {
        return authorize(context, address, DEFAULT_PORT, pin, password, invitation, askOwner, directAddress, null);
    }

    public static DeviceAccessClient.Result authorize(Context context, String address, int port, String pin,
            String password, byte[] invitation, boolean askOwner, boolean directAddress,
            android.os.CancellationSignal cancellation) throws Exception {
        DeviceAccessKey identity = DeviceAccessKey.openOrCreate(context);
        Network network = NetHelper.getBindableLocalNetworkForAddress(context, NetHelper.stripIpv6Zone(address));
        try {
            return authorizeAt(context, address, port, pin, password, invitation, identity, network, askOwner, directAddress, cancellation);
        } catch (Exception error) {
            if (network == null || cancellation != null && cancellation.isCanceled() || !NetHelper.isNetworkBindingDenied(error)) throw error;
            NetHelper.noteDirectNetworkBindingDenied(network);
            return authorizeAt(context, address, port, pin, password, invitation, identity, null, askOwner, directAddress, cancellation);
        }
    }

    private static DeviceAccessClient.Result authorizeAt(Context context, String address, int port, String pin,
                                                         String password, byte[] invitation, DeviceAccessKey identity,
                                                         Network network, boolean askOwner, boolean directAddress,
                                                         android.os.CancellationSignal cancellation) throws Exception {
        try (Socket socket = network == null ? new Socket() : network.getSocketFactory().createSocket()) {
            if (cancellation != null) {
                cancellation.setOnCancelListener(() -> {
                    try { socket.close(); } catch (IOException ignored) { }
                });
            }
            try {
                socket.connect(new InetSocketAddress(address, port), 3000);
                if (localApprovalRoute(socket)) {
                    if (invitation == null) directAddress = true;
                    askOwner |= password == null;
                }
                DeviceAccessClient.Result result = DeviceAccessClient.authorize(socket, pin, PlatformBinding.getCryptoProvider(context),
                        identity, android.os.Build.MODEL, password, invitation, askOwner, directAddress);
                if (!"Authorized".equals(result.status)) throw new AuthRequired(result.status);
                return result;
            } finally {
                if (cancellation != null) cancellation.setOnCancelListener(null);
            }
        }
    }

    private static boolean localApprovalRoute(Socket socket) {
        try {
            InetAddress source = socket.getLocalAddress();
            NetworkInterface adapter = NetworkInterface.getByInetAddress(source);
            if (adapter != null) {
                for (InterfaceAddress link : adapter.getInterfaceAddresses()) {
                    if (source.equals(link.getAddress()) && samePrivateLan(source.getAddress(),
                            socket.getInetAddress().getAddress(), link.getNetworkPrefixLength())) return true;
                }
            }
        } catch (SocketException | SecurityException unavailable) {
            // The password and explicit approval choices are still available.
        }
        return false;
    }

    static boolean samePrivateLan(byte[] local, byte[] peer, int prefix) {
        if (local.length != 4 || peer.length != 4 || prefix < 0 || prefix > 32 ||
                (local[0] & 255) != 192 || (local[1] & 255) != 168 ||
                (peer[0] & 255) != 192 || (peer[1] & 255) != 168) return false;
        for (int i = 0; i < 4; i++) {
            int bits = Math.max(0, Math.min(8, prefix - 8 * i));
            if (((local[i] ^ peer[i]) & (0xff << (8 - bits)) & 0xff) != 0) return false;
        }
        return true;
    }

    public static void warmLaunchPermit(Context context, String hostId, String address) {
        if (context == null || hostId == null || address == null || address.trim().isEmpty()) return;
        String pin = pinnedKey(context, hostId);
        if (pin == null) return;
        String normalized = key(hostId);
        SavedPermit existing = permits.get(normalized);
        if (existing != null && existing.address.equalsIgnoreCase(address)
                && SystemClock.elapsedRealtime() + 5_000 < existing.expires) {
            return;
        }
        Context appContext = context.getApplicationContext();
        PendingPermit created = new PendingPermit(address, new java.util.concurrent.FutureTask<>(() -> {
            try {
                DeviceAccessClient.Result result = authorize(appContext, address, companionPort(appContext, hostId, address), pin,
                        null, null, false, false, null);
                sessionMethods.put(normalized, result.method);
                SavedPermit permit = new SavedPermit(address, result.launchPermit);
                permits.put(normalized, permit);
                return permit;
            } catch (Exception ignored) {
                return null;
            }
        }));
        if (pendingPermits.putIfAbsent(normalized, created) != null) {
            return;
        }
        Thread worker = new Thread(() -> {
            try {
                created.task.run();
            } finally {
                pendingPermits.remove(normalized, created);
            }
        }, "PiuLink access warm");
        worker.setDaemon(true);
        worker.start();
    }

    public static String launchPermit(Context context, String hostId, String address, String password) throws Exception {
        return launchPermit(context, hostId, address, password, false);
    }

    public static String launchPermit(Context context, String hostId, String address, String password, boolean askOwner) throws Exception {
        String pin = pinnedKey(context, hostId);
        if (pin == null) return null;
        String normalized = key(hostId);
        SavedPermit saved = permits.remove(normalized);
        if (saved != null && saved.address.equalsIgnoreCase(address) && SystemClock.elapsedRealtime() < saved.expires)
            return saved.value;
        if (password == null && !askOwner) {
            PendingPermit pending = pendingPermits.get(normalized);
            if (pending != null && pending.address.equalsIgnoreCase(address)) {
                try {
                    SavedPermit warmed = pending.task.get();
                    if (warmed != null && SystemClock.elapsedRealtime() < warmed.expires &&
                            permits.remove(normalized, warmed)) {
                        return warmed.value;
                    }
                } catch (java.util.concurrent.ExecutionException ignored) {
                    // A failed warmup is retried through the normal authorization path.
                }
            }
        }
        DeviceAccessClient.Result result = authorize(context, address, companionPort(context, hostId, address), pin,
                password, null, askOwner, false, null);
        sessionMethods.put(normalized, result.method);
        return result.launchPermit;
    }
}
