package com.limelight.nvstream;

import android.app.ActivityManager;
import android.content.Context;
import android.net.ConnectivityManager;
import android.net.IpPrefix;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.NetworkInfo;
import android.net.RouteInfo;
import android.os.Build;

import java.io.IOException;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.security.NoSuchAlgorithmException;
import java.security.SecureRandom;
import java.security.cert.X509Certificate;
import java.util.Timer;
import java.util.TimerTask;
import java.util.concurrent.Semaphore;

import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;

import org.xmlpull.v1.XmlPullParserException;

import com.limelight.LimeLog;
import com.limelight.nvstream.av.audio.AudioRenderer;
import com.limelight.nvstream.av.video.VideoDecoderRenderer;
import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.HostHttpResponseException;
import com.limelight.nvstream.http.LimelightCryptoProvider;
import com.limelight.nvstream.http.NvApp;
import com.limelight.nvstream.http.NvHTTP;
import com.limelight.nvstream.input.MouseButtonPacket;
import com.limelight.nvstream.jni.MoonBridge;
import com.limelight.utils.NetHelper;

public class NvConnection {
    // Context parameters
    private LimelightCryptoProvider cryptoProvider;
    private String uniqueId;
    private final String pairedHostUuid;
    private volatile boolean piuLinkControlSupported;
    // The Host advertises these operations before the native control stream exists.
    private final Object nativeControlLock = new Object();
    private boolean nativeControlReady;

    private boolean sendControl(int operation, int value) {
        synchronized (nativeControlLock) {
            return nativeControlReady && MoonBridge.sendPiuLinkControl(operation, value) == 0;
        }
    }

    private int readControl(int operation, int unavailable) {
        synchronized (nativeControlLock) {
            return nativeControlReady ? MoonBridge.getPiuLinkAck(operation) : unavailable;
        }
    }

    private void onNativeStreamReady() {
        synchronized (nativeControlLock) {
            nativeControlReady = piuLinkControlSupported && !stopRequested;
        }
    }

    public boolean supportsPiuLinkControl() { return piuLinkControlSupported; }

    public boolean setLiveBitrate(int bitrateKbps) {
        return bitrateKbps > 0 && sendControl(1, bitrateKbps);
    }

    public int getAppliedLiveBitrate() {
        return readControl(1, -1);
    }

    public boolean setHostCursorHidden(boolean hidden) {
        return sendControl(2, hidden ? 1 : 0);
    }

    public int getHostCursorMode() {
        return readControl(2, -1);
    }

    public int getContentAdaptiveState() {
        return readControl(3, -2);
    }

    public boolean setContentAdaptiveEncoding(boolean enabled) {
        return sendControl(3, enabled ? 1 : 0);
    }

    private ConnectionContext context;
    private static Semaphore connectionAllowed = new Semaphore(1);
    private static final Object sessionControl = new Object();
    private volatile boolean stopRequested;
    private volatile boolean ownsConnectionPermit;
    private boolean ownsHostSession;
    private int selectedHostAppId;
    private final boolean isMonkey;
    private final Context appContext;
    private final AppSwitchConfirmation switchConfirmation;
    private long directLanNetworkHandle;

    private final Object prelaunchLock = new Object();
    private java.util.concurrent.FutureTask<Boolean> prelaunchTask;
    private volatile Exception prelaunchError;

    public NvConnection(Context appContext, ComputerDetails.AddressTuple host, int httpsPort, String uniqueId, StreamConfiguration config, LimelightCryptoProvider cryptoProvider, X509Certificate serverCert, String pairedHostUuid)
    {
        this.appContext = appContext;
        this.switchConfirmation = new AppSwitchConfirmation(config.getConfirmedSwitchFrom());
        this.cryptoProvider = cryptoProvider;
        this.uniqueId = uniqueId;
        this.pairedHostUuid = pairedHostUuid;

        this.context = new ConnectionContext();
        this.context.serverAddress = host;
        this.context.httpsPort = httpsPort;
        this.context.streamConfig = config;
        this.context.serverCert = serverCert;

        // A VPN/TUN may be Android's default network despite the host being on
        // the same Wi-Fi. Bind the native media sockets to the Wi-Fi underlay.
        // Select the network on the launch worker, together with the actual HTTP route.
        // A saved hostname may require DNS and the default VPN can change before launch.

        // This is unique per connection
        this.context.riKey = generateRiAesKey();
        this.context.riKeyId = generateRiKeyId();

        this.isMonkey = ActivityManager.isUserAMonkey();
    }
    
    private static SecretKey generateRiAesKey() {
        try {
            KeyGenerator keyGen = KeyGenerator.getInstance("AES");

            // RI keys are 128 bits
            keyGen.init(128);

            return keyGen.generateKey();
        } catch (NoSuchAlgorithmException e) {
            e.printStackTrace();
            throw new RuntimeException(e);
        }
    }
    
    private static int generateRiKeyId() {
        return new SecureRandom().nextInt();
    }

    public void stop() {
        stop(false);
    }

    public void stop(boolean endSession) {
        synchronized (nativeControlLock) {
            stopRequested = true;
            nativeControlReady = false;
        }
        // Interrupt any pending connection. This is thread-safe.
        if (ownsConnectionPermit) MoonBridge.interruptConnection();

        // Moonlight-core is not thread-safe with respect to connection start and stop, so
        // we must not invoke that functionality in parallel.
        synchronized (sessionControl) {
            if (!ownsConnectionPermit) return;
            try {
                synchronized (MoonBridge.class) {
                    MoonBridge.stopConnection();
                    MoonBridge.setNetworkHandle(0);
                    MoonBridge.cleanupBridge();
                }
                if (endSession && ownsHostSession) {
                    try {
                        NvHTTP http = new NvHTTP(context.serverAddress, context.httpsPort,
                                uniqueId, context.serverCert, cryptoProvider);
                        if (directLanNetworkHandle != 0) {
                            NetHelper.bindToDirectLocalNetwork(appContext, http, context.serverAddress.address);
                        }
                        http.quitAppIfCurrent(selectedHostAppId);
                    } catch (IOException | XmlPullParserException error) {
                        LimeLog.warning("Stream stopped; Host session cleanup failed: " + error.getMessage());
                    }
                }
            } finally {
                ownsHostSession = false;
                ownsConnectionPermit = false;
                connectionAllowed.release();
            }
        }
    }

    private InetAddress resolveServerAddress() throws IOException {
        // Try to find an address that works for this host
        InetAddress[] addrs = InetAddress.getAllByName(context.serverAddress.address);
        for (InetAddress addr : addrs) {
            try (Socket s = new Socket()) {
                s.setSoLinger(true, 0);
                s.connect(new InetSocketAddress(addr, context.serverAddress.port), 1000);
                return addr;
            } catch (IOException e) {
                e.printStackTrace();
            }
        }

        // If we made it here, we didn't manage to find a working address. If DNS returned any
        // address, we'll use the first available address and hope for the best.
        if (addrs.length > 0) {
            return addrs[0];
        }
        else {
            throw new IOException("No addresses found for "+context.serverAddress);
        }
    }

    private int detectServerConnectionType() {
        if (directLanNetworkHandle != 0) {
            return StreamConfiguration.STREAM_CFG_LOCAL;
        }

        if (!NetHelper.isActiveNetworkVpn(appContext) &&
                NetHelper.isAddressOnLocalNetwork(appContext, context.serverAddress.address)) {
            return StreamConfiguration.STREAM_CFG_LOCAL;
        }
        ConnectivityManager connMgr = (ConnectivityManager) appContext.getSystemService(Context.CONNECTIVITY_SERVICE);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            Network activeNetwork = connMgr.getActiveNetwork();
            if (activeNetwork != null) {
                NetworkCapabilities netCaps = connMgr.getNetworkCapabilities(activeNetwork);
                if (netCaps != null) {
                    if (netCaps.hasTransport(NetworkCapabilities.TRANSPORT_VPN) ||
                            !netCaps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)) {
                        // VPNs are treated as remote connections
                        return StreamConfiguration.STREAM_CFG_REMOTE;
                    }
                    else if (netCaps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)) {
                        // Cellular is always treated as remote to avoid any possible
                        // issues with 464XLAT or similar technologies.
                        return StreamConfiguration.STREAM_CFG_REMOTE;
                    }
                }

                // Check if the server address is on-link
                LinkProperties linkProperties = connMgr.getLinkProperties(activeNetwork);
                if (linkProperties != null) {
                    InetAddress serverAddress;
                    try {
                        serverAddress = resolveServerAddress();
                    } catch (IOException e) {
                        e.printStackTrace();

                        // We can't decide without being able to resolve the server address
                        return StreamConfiguration.STREAM_CFG_AUTO;
                    }

                    // If the address is in the NAT64 prefix, always treat it as remote
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                        IpPrefix nat64Prefix = linkProperties.getNat64Prefix();
                        if (nat64Prefix != null && nat64Prefix.contains(serverAddress)) {
                            return StreamConfiguration.STREAM_CFG_REMOTE;
                        }
                    }

                    for (RouteInfo route : linkProperties.getRoutes()) {
                        // Skip non-unicast routes (which are all we get prior to Android 13)
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && route.getType() != RouteInfo.RTN_UNICAST) {
                            continue;
                        }

                        // Find the first route that matches this address
                        if (route.matches(serverAddress)) {
                            // If there's no gateway, this is an on-link destination
                            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                                // We want to use hasGateway() because getGateway() doesn't adhere
                                // to documented behavior of returning null for on-link addresses.
                                if (!route.hasGateway()) {
                                    return StreamConfiguration.STREAM_CFG_LOCAL;
                                }
                            }
                            else {
                                // getGateway() is documented to return null for on-link destinations,
                                // but it actually returns the unspecified address (0.0.0.0 or ::).
                                InetAddress gateway = route.getGateway();
                                if (gateway == null || gateway.isAnyLocalAddress()) {
                                    return StreamConfiguration.STREAM_CFG_LOCAL;
                                }
                            }

                            // We _should_ stop after the first matching route, but for some reason
                            // Android doesn't always report IPv6 routes in descending order of
                            // specificity and metric. To handle that case, we enumerate all matching
                            // routes, assuming that an on-link route will always be preferred.
                        }
                    }
                }
            }
        }
        else {
            NetworkInfo activeNetworkInfo = connMgr.getActiveNetworkInfo();
            if (activeNetworkInfo != null) {
                switch (activeNetworkInfo.getType()) {
                    case ConnectivityManager.TYPE_VPN:
                    case ConnectivityManager.TYPE_MOBILE:
                    case ConnectivityManager.TYPE_MOBILE_DUN:
                    case ConnectivityManager.TYPE_MOBILE_HIPRI:
                    case ConnectivityManager.TYPE_MOBILE_MMS:
                    case ConnectivityManager.TYPE_MOBILE_SUPL:
                    case ConnectivityManager.TYPE_WIMAX:
                        // VPNs and cellular connections are always remote connections
                        return StreamConfiguration.STREAM_CFG_REMOTE;
                }
            }
        }

        // If we can't determine the connection type, let moonlight-common-c decide.
        return StreamConfiguration.STREAM_CFG_AUTO;
    }
    
    static boolean supportsCommonHdrProfile(int clientFormats, int hostFormats) {
        final int hostHevcMain10 = 0x0200;
        final int hostAv1Main10 = 0x20000;
        return ((clientFormats & MoonBridge.VIDEO_FORMAT_H265_MAIN10) != 0 &&
                (hostFormats & hostHevcMain10) != 0) ||
                ((clientFormats & MoonBridge.VIDEO_FORMAT_AV1_MAIN10) != 0 &&
                        (hostFormats & hostAv1Main10) != 0);
    }

    private boolean startApp() throws XmlPullParserException, IOException
    {
        long preparationStarted = System.nanoTime();
        NvHTTP h = new NvHTTP(context.serverAddress, context.httpsPort, uniqueId, context.serverCert, cryptoProvider);
        Network directNetwork = NetHelper.bindToDirectLocalNetworkWithNetwork(appContext, h, context.serverAddress.address);
        directLanNetworkHandle = directNetwork != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.M
                ? directNetwork.getNetworkHandle() : 0;

        long requestStarted = System.nanoTime();
        // The discovery document is public and contains everything needed for
        // stream negotiation. Fetch it over HTTP so a slow TLS path doesn't add
        // a full timeout before the authenticated launch request. Launch/resume
        // below remains protected by the pinned host certificate and client key.
        String serverInfo;
        try {
            serverInfo = context.serverCert != null ?
                    h.getPublicServerInfo(true) : h.getServerInfo(true);
        }
        catch (IOException bindingError) {
            if (directNetwork == null || !NetHelper.isNetworkBindingDenied(bindingError)) {
                throw bindingError;
            }
            LimeLog.warning("Direct LAN binding denied during stream launch; retrying " +
                    context.serverAddress.address + " on the Android default route");
            // Use the same route for HTTPS launch and native media sockets. A
            // Wi-Fi Network handle that rejects HTTP binds will reject media too.
            NetHelper.noteDirectNetworkBindingDenied(directNetwork);
            directLanNetworkHandle = 0;
            h = new NvHTTP(context.serverAddress, context.httpsPort, uniqueId,
                    context.serverCert, cryptoProvider);
            serverInfo = context.serverCert != null ?
                    h.getPublicServerInfo(true) : h.getServerInfo(true);
        }
        LimeLog.info("PiuLink serverinfo completed in " + elapsedMillis(requestStarted) + " ms");
        piuLinkControlSupported = NvHTTP.supportsPiuLinkControl(serverInfo);
        
        context.serverAppVersion = h.getServerVersion(serverInfo);
        if (context.serverAppVersion == null) {
            context.connListener.displayMessage("Server version malformed");
            return false;
        }

        ComputerDetails details = h.getComputerDetails(serverInfo);
        context.isNvidiaServerSoftware = details.nvidiaServer;

        // May be missing for older servers
        context.serverGfeVersion = h.getGfeVersion(serverInfo);
                
        // Public serverinfo reports PairStatus=0 even for a paired Moonlight
        // identity. A pinned certificate is the durable paired-state proof; the
        // authenticated launch request will reject stale or mismatched identity.
        if (context.serverCert == null) {
            context.connListener.displayMessage("Device not paired with computer");
            return false;
        }

        if (pairedHostUuid != null && pairedHostUuid.equalsIgnoreCase(details.uuid)) {
            final String autoUnlockCred = com.limelight.preferences.UnlockCredentialStore.load(
                    appContext, pairedHostUuid, context.serverCert);
            if (autoUnlockCred != null && !autoUnlockCred.isEmpty()) {
                final int unlockHttpsPort = details.httpsPort != 0 ? details.httpsPort : context.httpsPort;
                final long unlockNetHandle = directLanNetworkHandle;
                Thread unlockThread = new Thread(() -> {
                    try {
                        NvHTTP unlockHttp = new NvHTTP(context.serverAddress, unlockHttpsPort, uniqueId,
                                context.serverCert, cryptoProvider);
                        if (unlockNetHandle != 0) {
                            NetHelper.bindToDirectLocalNetwork(appContext, unlockHttp, context.serverAddress.address);
                        }
                        unlockHttp.triggerAutoUnlock(autoUnlockCred,
                                com.limelight.piulink.access.DeviceAccessFlow.companionPort(
                                        appContext, pairedHostUuid, context.serverAddress.address));
                    } catch (IOException ignored) {
                    }
                }, "PiuLinkAutoUnlock");
                unlockThread.setDaemon(true);
                unlockThread.start();
            }
        }

        String requestedGamepad = context.streamConfig.getHostGamepadMode();
        context.requestedGamepadMode = null;
        if (!"host".equals(requestedGamepad)) {
            String offeredModes = null;
            try {
                offeredModes = h.getPairedGamepadModes();
            } catch (IOException | XmlPullParserException e) {
                LimeLog.warning("Unable to read paired host gamepad modes: " + e.getMessage());
            }
            if (NvHTTP.supportsRequestedGamepad(requestedGamepad, offeredModes)) {
                context.requestedGamepadMode = requestedGamepad;
            } else {
                context.connListener.displayTransientMessage(appContext.getString(
                        com.limelight.R.string.gamepad_mode_unavailable));
            }
        }

        context.serverCodecModeSupport = (int)h.getServerCodecModeSupport(serverInfo);

        int clientFormats = context.streamConfig.getSupportedVideoFormats();
        context.negotiatedHdr = supportsCommonHdrProfile(clientFormats, context.serverCodecModeSupport);
        if ((clientFormats & MoonBridge.VIDEO_FORMAT_MASK_10BIT) != 0 && !context.negotiatedHdr) {
            context.connListener.displayTransientMessage("This client and host have no common HDR video profile. The stream will be SDR.");
        }
        LimeLog.info("PiuLink video capabilities: client=0x" + Integer.toHexString(clientFormats) +
                ", host=0x" + Integer.toHexString(context.serverCodecModeSupport) +
                ", HDR launch request=" + context.negotiatedHdr);
        
        //
        // Decide on negotiated stream parameters now
        //
        
        // Check for a supported stream resolution
        if ((context.streamConfig.getWidth() > 4096 || context.streamConfig.getHeight() > 4096) &&
                (h.getServerCodecModeSupport(serverInfo) & 0x200) == 0 && context.isNvidiaServerSoftware) {
            context.connListener.displayMessage("Your host PC does not support streaming at resolutions above 4K.");
            return false;
        }
        else if ((context.streamConfig.getWidth() > 4096 || context.streamConfig.getHeight() > 4096) &&
                (context.streamConfig.getSupportedVideoFormats() & ~MoonBridge.VIDEO_FORMAT_MASK_H264) == 0) {
            context.connListener.displayMessage("Your streaming device must support HEVC or AV1 to stream at resolutions above 4K.");
            return false;
        }
        else if (context.streamConfig.getHeight() >= 2160 && !h.supports4K(serverInfo)) {
            // Client wants 4K but the server can't do it
            context.connListener.displayTransientMessage("You must update GeForce Experience to stream in 4K. The stream will be 1080p.");
            
            // Lower resolution to 1080p
            context.negotiatedWidth = 1920;
            context.negotiatedHeight = 1080;
        }
        else {
            // Take what the client wanted
            context.negotiatedWidth = context.streamConfig.getWidth();
            context.negotiatedHeight = context.streamConfig.getHeight();
        }

        // We will perform some connection type detection if the caller asked for it
        if (context.streamConfig.getRemote() == StreamConfiguration.STREAM_CFG_AUTO) {
            context.negotiatedRemoteStreaming = detectServerConnectionType();
            context.negotiatedPacketSize =
                    context.negotiatedRemoteStreaming == StreamConfiguration.STREAM_CFG_REMOTE ?
                            1024 : context.streamConfig.getMaxPacketSize();
        }
        else {
            context.negotiatedRemoteStreaming = context.streamConfig.getRemote();
            context.negotiatedPacketSize = context.streamConfig.getMaxPacketSize();
        }
        
        //
        // Video stream format will be decided during the RTSP handshake
        //
        
        NvApp app = context.streamConfig.getApp();
        
        // If the client did not provide an exact app ID, do a lookup with the applist
        if (!context.streamConfig.getApp().isInitialized()) {
            LimeLog.info("Using deprecated app lookup method - Please specify an app ID in your StreamConfiguration instead");
            app = h.getAppByName(context.streamConfig.getApp().getAppName());
            if (app == null) {
                context.connListener.displayMessage("The app " + context.streamConfig.getApp().getAppName() + " is not in GFE app list");
                return false;
            }
        }
        
        selectedHostAppId = app.getAppId();

        // If there's a game running, resume it
        int runningId = h.getCurrentGame(serverInfo);
        boolean confirmedSwitch = switchConfirmation.consume(runningId);
        if (runningId != 0) {
            try {
                if (runningId == app.getAppId()) {
                    requestStarted = System.nanoTime();
                    if (!h.launchApp(context, "resume", app.getAppId(), context.negotiatedHdr)) {
                        context.connListener.displayMessage("Failed to resume existing session");
                        return false;
                    }
                    LimeLog.info("PiuLink resume completed in " + elapsedMillis(requestStarted) + " ms");
                } else {
                    if (!confirmedSwitch) {
                        context.connListener.displayMessage(appContext.getString(com.limelight.R.string.stream_running_app_changed));
                        return false;
                    }
                    return quitAndLaunch(h, context, runningId);
                }
            } catch (HostHttpResponseException e) {
                if (e.getErrorCode() == 470) {
                    // This is the error you get when you try to resume a session that's not yours.
                    // Because this is fairly common, we'll display a more detailed message.
                    context.connListener.displayMessage("This session belongs to another client identity. " +
                            "On the PC, open PiuLink Host and choose End previous session, then try again. " +
                            "(Error code: "+e.getErrorCode()+")");
                    return false;
                }
                else if (e.getErrorCode() == 525) {
                    context.connListener.displayMessage("The application is minimized. Resume it on the PC manually or " +
                            "quit the session and start streaming again.");
                    return false;
                } else {
                    throw e;
                }
            }
            
            LimeLog.info("Resumed existing game session");
            LimeLog.info("PiuLink app preparation completed in " + elapsedMillis(preparationStarted) + " ms");
            return true;
        }
        else {
            return launchNotRunningApp(h, context);
        }
    }

    private boolean quitAndLaunch(NvHTTP h, ConnectionContext context, int expectedAppId) throws IOException,
            XmlPullParserException {
        try {
            if (!h.quitAppIfCurrent(expectedAppId)) {
                context.connListener.displayMessage(appContext.getString(com.limelight.R.string.stream_running_app_changed));
                return false;
            } 
        } catch (HostHttpResponseException e) {
            if (e.getErrorCode() == 599) {
                context.connListener.displayMessage("The previous session belongs to another client identity. " +
                        "On the PC, open PiuLink Host and choose End previous session, then start this app again. " +
                        "(Error code: "+e.getErrorCode()+")");
                return false;
            }
            else {
                throw e;
            }
        }

        return launchNotRunningApp(h, context);
    }
    
    private boolean launchNotRunningApp(NvHTTP h, ConnectionContext context)
            throws IOException, XmlPullParserException {
        // Launch the app since it's not running
        long requestStarted = System.nanoTime();
        if (!h.launchApp(context, "launch", selectedHostAppId, context.negotiatedHdr)) {
            context.connListener.displayMessage("Failed to launch application");
            return false;
        }
        LimeLog.info("PiuLink launch completed in " + elapsedMillis(requestStarted) + " ms");
        
        LimeLog.info("Launched new game session");
        
        return true;
    }

    private static long elapsedMillis(long startedNanos) {
        return (System.nanoTime() - startedNanos) / 1_000_000L;
    }

    public void prelaunchApp(final NvConnectionListener connectionListener)
    {
        final java.util.concurrent.FutureTask<Boolean> task;
        synchronized (prelaunchLock) {
            if (stopRequested || prelaunchTask != null) {
                return;
            }
            context.connListener = connectionListener;
            task = new java.util.concurrent.FutureTask<>(() -> {
                connectionAllowed.acquire();
                synchronized (sessionControl) {
                    if (stopRequested) {
                        connectionAllowed.release();
                        return false;
                    }
                    ownsConnectionPermit = true;
                    try {
                        ownsHostSession = startApp();
                        return ownsHostSession;
                    } catch (XmlPullParserException | IOException e) {
                        prelaunchError = e;
                        return false;
                    } finally {
                        if (!ownsHostSession) {
                            ownsConnectionPermit = false;
                            connectionAllowed.release();
                        }
                    }
                }
            });
            prelaunchTask = task;
        }
        Thread prelaunchThread = new Thread(task, "PiuLinkPrelaunch");
        prelaunchThread.setDaemon(true);
        prelaunchThread.start();
    }

    public void start(final AudioRenderer audioRenderer, final VideoDecoderRenderer videoDecoderRenderer, final NvConnectionListener connectionListener)
    {
        new Thread(new Runnable() {
            public void run() {
                context.connListener = connectionListener;
                context.videoCapabilities = videoDecoderRenderer.getCapabilities();

                String appName = context.streamConfig.getApp().getAppName();

                context.connListener.stageStarting(appName);

                final java.util.concurrent.FutureTask<Boolean> pending;
                synchronized (prelaunchLock) {
                    pending = prelaunchTask;
                    prelaunchTask = null;
                }

                if (pending != null) {
                    boolean appStarted;
                    try {
                        appStarted = Boolean.TRUE.equals(pending.get());
                    } catch (InterruptedException error) {
                        Thread.currentThread().interrupt();
                        if (!stopRequested) context.connListener.launchFailed(appName, error);
                        return;
                    } catch (java.util.concurrent.ExecutionException error) {
                        Throwable cause = error.getCause();
                        Exception failure = cause instanceof Exception ? (Exception) cause : new IOException(cause);
                        if (!stopRequested) context.connListener.launchFailed(appName, failure);
                        return;
                    }
                    if (!appStarted) {
                        if (!stopRequested) context.connListener.launchFailed(appName, prelaunchError);
                        return;
                    }
                } else {
                    try { connectionAllowed.acquire(); }
                    catch (InterruptedException error) {
                        Thread.currentThread().interrupt();
                        if (!stopRequested) context.connListener.launchFailed(appName, error);
                        return;
                    }
                }

                synchronized (sessionControl) {
                if (pending == null) {
                    if (stopRequested) { connectionAllowed.release(); return; }
                    ownsConnectionPermit = true;
                } else if (stopRequested || !ownsConnectionPermit) {
                    return;
                }
                boolean established = false;
                try {

                if (pending == null) {
                    try {
                        boolean appStarted;
                        synchronized (sessionControl) { appStarted = startApp(); }
                        if (!appStarted) {
                            context.connListener.launchFailed(appName, null);
                            return;
                        }
                        ownsHostSession = true;
                        if (stopRequested) return;
                    } catch (XmlPullParserException | IOException e) {
                        if (!stopRequested) context.connListener.launchFailed(appName, e);
                        return;
                    }
                } else if (stopRequested) {
                    return;
                }
                context.connListener.stageComplete(appName);

                ByteBuffer ib = ByteBuffer.allocate(16);
                ib.putInt(context.riKeyId);

                // Moonlight-core is not thread-safe with respect to connection start and stop, so
                // we must not invoke that functionality in parallel.
                synchronized (MoonBridge.class) {
                    MoonBridge.setNetworkHandle(directLanNetworkHandle);
                    MoonBridge.setupBridge(videoDecoderRenderer, audioRenderer, connectionListener, NvConnection.this::onNativeStreamReady);
                    int ret = MoonBridge.startConnection(context.serverAddress.address,
                            context.serverAppVersion, context.serverGfeVersion, context.rtspSessionUrl,
                            context.serverCodecModeSupport,
                            context.negotiatedWidth, context.negotiatedHeight,
                            context.streamConfig.getRefreshRate(), context.streamConfig.getBitrate(),
                            context.negotiatedPacketSize, context.negotiatedRemoteStreaming,
                            context.streamConfig.getAudioConfiguration().toInt(),
                            context.streamConfig.getSupportedVideoFormats(),
                            context.streamConfig.getClientRefreshRateX100(),
                            context.riKey.getEncoded(), ib.array(),
                            context.videoCapabilities,
                            context.streamConfig.getColorSpace(),
                            context.streamConfig.getColorRange());
                    if (ret != 0) {
                        // LiStartConnection() failed, so the caller is not expected
                        // to stop the connection themselves. We need to release their
                        // semaphore count for them, and cancel any pending Host session
                        // so the Host does not remain wedged waiting for RTSP timeout.
                        MoonBridge.setNetworkHandle(0);
                        MoonBridge.cleanupBridge();
                        if (ownsHostSession && selectedHostAppId != 0) {
                            ownsHostSession = false;
                            final int failedAppId = selectedHostAppId;
                            final long failedLanHandle = directLanNetworkHandle;
                            new Thread(() -> {
                                try {
                                    NvHTTP cleanupHttp = new NvHTTP(context.serverAddress, context.httpsPort,
                                            uniqueId, context.serverCert, cryptoProvider);
                                    if (failedLanHandle != 0) {
                                        NetHelper.bindToDirectLocalNetwork(appContext, cleanupHttp, context.serverAddress.address);
                                    }
                                    cleanupHttp.quitAppIfCurrent(failedAppId);
                                } catch (IOException | XmlPullParserException cleanupError) {
                                    LimeLog.warning("Startup failed; Host session cancel failed: " + cleanupError.getMessage());
                                }
                            }, "PiuLink Failed Startup Cancel").start();
                        }
                        return;
                    }
                    established = true;
                    MoonBridge.setNetworkHandle(0);
                }
                } finally {
                    // A queued stop owns cleanup after cancellation, including a Host app
                    // launched just before Back. Otherwise failed startup releases exactly once.
                    if (!established && !stopRequested && ownsConnectionPermit) {
                        ownsConnectionPermit = false;
                        connectionAllowed.release();
                    }
                }
                }
            }
        }).start();
    }
    
    public void sendMouseMove(final short deltaX, final short deltaY)
    {
        if (!isMonkey) {
            MoonBridge.sendMouseMove(deltaX, deltaY);
        }
    }

    public void sendMousePosition(short x, short y, short referenceWidth, short referenceHeight)
    {
        if (!isMonkey) {
            MoonBridge.sendMousePosition(x, y, referenceWidth, referenceHeight);
        }
    }

    public void sendMouseMoveAsMousePosition(short deltaX, short deltaY, short referenceWidth, short referenceHeight)
    {
        if (!isMonkey) {
            MoonBridge.sendMouseMoveAsMousePosition(deltaX, deltaY, referenceWidth, referenceHeight);
        }
    }

    public void sendMouseButtonDown(final byte mouseButton)
    {
        if (!isMonkey) {
            MoonBridge.sendMouseButton(MouseButtonPacket.PRESS_EVENT, mouseButton);
        }
    }
    
    public void sendMouseButtonUp(final byte mouseButton)
    {
        if (!isMonkey) {
            MoonBridge.sendMouseButton(MouseButtonPacket.RELEASE_EVENT, mouseButton);
        }
    }
    
    public void sendControllerInput(final short controllerNumber,
            final short activeGamepadMask, final int buttonFlags,
            final byte leftTrigger, final byte rightTrigger,
            final short leftStickX, final short leftStickY,
            final short rightStickX, final short rightStickY)
    {
        if (!isMonkey) {
            MoonBridge.sendMultiControllerInput(controllerNumber, activeGamepadMask, buttonFlags,
                    leftTrigger, rightTrigger, leftStickX, leftStickY, rightStickX, rightStickY);
        }
    }

    public void sendKeyboardInput(final short keyMap, final byte keyDirection, final byte modifier, final byte flags) {
        if (!isMonkey) {
            MoonBridge.sendKeyboardInput(keyMap, keyDirection, modifier, flags);
        }
    }
    
    public void sendMouseScroll(final byte scrollClicks) {
        if (!isMonkey) {
            MoonBridge.sendMouseHighResScroll((short)(scrollClicks * 120)); // WHEEL_DELTA
        }
    }

    public void sendMouseHScroll(final byte scrollClicks) {
        if (!isMonkey) {
            MoonBridge.sendMouseHighResHScroll((short)(scrollClicks * 120)); // WHEEL_DELTA
        }
    }

    public void sendMouseHighResScroll(final short scrollAmount) {
        if (!isMonkey) {
            MoonBridge.sendMouseHighResScroll(scrollAmount);
        }
    }

    public void sendMouseHighResHScroll(final short scrollAmount) {
        if (!isMonkey) {
            MoonBridge.sendMouseHighResHScroll(scrollAmount);
        }
    }

    public int sendTouchEvent(byte eventType, int pointerId, float x, float y, float pressureOrDistance,
                              float contactAreaMajor, float contactAreaMinor, short rotation) {
        if (!isMonkey) {
            return MoonBridge.sendTouchEvent(eventType, pointerId, x, y, pressureOrDistance,
                    contactAreaMajor, contactAreaMinor, rotation);
        }
        else {
            return MoonBridge.LI_ERR_UNSUPPORTED;
        }
    }

    public int sendPenEvent(byte eventType, byte toolType, byte penButtons, float x, float y,
                            float pressureOrDistance, float contactAreaMajor, float contactAreaMinor,
                            short rotation, byte tilt) {
        if (!isMonkey) {
            return MoonBridge.sendPenEvent(eventType, toolType, penButtons, x, y, pressureOrDistance,
                    contactAreaMajor, contactAreaMinor, rotation, tilt);
        }
        else {
            return MoonBridge.LI_ERR_UNSUPPORTED;
        }
    }

    public int sendControllerArrivalEvent(byte controllerNumber, short activeGamepadMask, byte type,
                                          int supportedButtonFlags, short capabilities) {
        return MoonBridge.sendControllerArrivalEvent(controllerNumber, activeGamepadMask, type, supportedButtonFlags, capabilities);
    }

    public int sendControllerTouchEvent(byte controllerNumber, byte eventType, int pointerId,
                                        float x, float y, float pressure) {
        if (!isMonkey) {
            return MoonBridge.sendControllerTouchEvent(controllerNumber, eventType, pointerId, x, y, pressure);
        }
        else {
            return MoonBridge.LI_ERR_UNSUPPORTED;
        }
    }

    public int sendControllerMotionEvent(byte controllerNumber, byte motionType,
                                         float x, float y, float z) {
        if (!isMonkey) {
            return MoonBridge.sendControllerMotionEvent(controllerNumber, motionType, x, y, z);
        }
        else {
            return MoonBridge.LI_ERR_UNSUPPORTED;
        }
    }

    public void sendControllerBatteryEvent(byte controllerNumber, byte batteryState, byte batteryPercentage) {
        MoonBridge.sendControllerBatteryEvent(controllerNumber, batteryState, batteryPercentage);
    }

    public void sendUtf8Text(final String text) {
        if (!isMonkey) {
            MoonBridge.sendUtf8Text(text);
        }
    }

    public static String findExternalAddressForMdns(String stunHostname, int stunPort) {
        return MoonBridge.findExternalAddressIP4(stunHostname, stunPort);
    }
}
