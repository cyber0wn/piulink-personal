package com.limelight.computers;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertTrue;
import static org.junit.Assume.assumeTrue;

import android.app.Instrumentation;
import android.content.Context;
import android.content.Intent;
import android.net.ConnectivityManager;
import android.net.Network;
import android.os.SystemClock;

import androidx.test.ext.junit.runners.AndroidJUnit4;
import androidx.test.platform.app.InstrumentationRegistry;
import androidx.test.uiautomator.UiDevice;

import com.limelight.Game;
import com.limelight.PcView;
import com.limelight.nvstream.http.ComputerDetails.AddressTuple;
import com.limelight.utils.NetHelper;

import org.json.JSONArray;
import org.json.JSONObject;
import org.junit.Test;
import org.junit.runner.RunWith;

import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.Semaphore;

import com.limelight.piulink.NativeTunnel;
import com.limelight.piulink.NativeTunnel.Session;

/** Uses an isolated rendezvous peer, then checks the original QUIC session from behind Home. */
@RunWith(AndroidJUnit4.class)
public final class P2pBackgroundDeviceTest {
    @Test(timeout = 135_000)
    public void retainedTunnelSurvivesHomeWithoutStreaming() throws Exception {
        Instrumentation instrumentation = InstrumentationRegistry.getInstrumentation();
        String testKey = InstrumentationRegistry.getArguments().getString("qaTunnelKey");
        assumeTrue("Requires the isolated rendezvous fixture", testKey != null);
        Context context = instrumentation.getTargetContext();
        PcView library = (PcView) instrumentation.startActivitySync(new Intent(context, PcView.class)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        UiDevice device = UiDevice.getInstance(instrumentation);
        String listener = "127.0.0.6";
        String hostId = null;
        Session session = null;
        boolean registered = false;
        try {
            JSONObject lease = new JSONObject()
                    .put("serviceBase", "https://10.0.2.2:49680/piulink/")
                    .put("leaseId", "background-qa")
                    .put("ticket", "source")
                    .put("transportKey", testKey)
                    .put("sourceClientId", "source")
                    .put("hostClientId", "host");
            JSONObject config = new JSONObject()
                    .put("role", "source")
                    .put("clientId", "source")
                    .put("listenHost", listener)
                    .put("tcpPorts", new JSONArray(java.util.List.of(49884, 49889, 49910)))
                    .put("udpPorts", new JSONArray(java.util.List.of(49898, 49899, 49900, 49910)))
                    .put("lease", lease);
            session = NativeTunnel.start(config.toString());
            assertNotNull(session);
            assertTrue(session.alive());
            String peer = session.peerAddress();
            assertFalse(peer.isEmpty());
            String info = readServerInfo(listener);
            assertTrue(info.contains("<hostname>EmulatorQA</hostname>"));
            hostId = info.split("<uniqueid>", 2)[1].split("</uniqueid>", 2)[0].toLowerCase(java.util.Locale.ROOT);

            AddressTuple address = new AddressTuple(listener, 49889);
            registerFixturePath(context, session, hostId, address);
            registered = true;
            DirectInviteTunnel.retainVerified(context, hostId, address, "source");
            assertTrue("Foreground service for the P2P path should be active",
                    waitForService(device, context, true));
            assertTrue(device.pressHome());
            device.waitForIdle(3_000);
            assertFalse(context.getPackageName().equals(device.getCurrentPackageName()));
            assertEquals(null, Game.activeInstance);
            ConnectivityManager manager = context.getSystemService(ConnectivityManager.class);
            DirectInviteTunnel.pauseRetainedPaths(manager, P2pKeepAliveService.Bearer.classify(null));
            assertTrue("Missing bearer information must leave the original tunnel connected", session.alive());
            DirectInviteTunnel.pauseRetainedPaths(manager, P2pKeepAliveService.Bearer.WIFI);
            assertTrue("The non-Wi-Fi budget must leave Wi-Fi tunnels connected", session.alive());
            SystemClock.sleep(65_000);

            assertTrue("The same authenticated QUIC session stayed alive past its 45-second idle timeout",
                    session.alive());
            assertEquals(peer, session.peerAddress());
            assertTrue("The peer must still answer through the original tunnel while Home is foreground",
                    readServerInfo(listener).contains("<uniqueid>" + hostId + "</uniqueid>"));
            assertFalse(context.getPackageName().equals(device.getCurrentPackageName()));
            assertEquals(null, Game.activeInstance);
            assertTrue(waitForService(device, context, true));
            DirectInviteTunnel.pauseRetainedPaths(manager, P2pKeepAliveService.Bearer.NON_WIFI);
            assertFalse("A confirmed non-Wi-Fi tunnel must close at the traffic limit", session.alive());
            DirectInviteTunnel.close(hostId);
            registered = false;
            assertTrue("Closing the last tunnel should stop its foreground service",
                    waitForService(device, context, false));
        } finally {
            if (registered) DirectInviteTunnel.close(hostId);
            else if (session != null && session.alive()) session.stop();
            instrumentation.runOnMainSync(library::finish);
        }
    }

    private static String readServerInfo(String listener) throws Exception {
        HttpURLConnection request = (HttpURLConnection) new URL(
                "http://" + listener + ":49889/serverinfo").openConnection();
        request.setConnectTimeout(6_000);
        request.setReadTimeout(6_000);
        try (var stream = request.getInputStream()) {
            return new String(stream.readAllBytes(), java.nio.charset.StandardCharsets.UTF_8);
        } finally {
            request.disconnect();
        }
    }

    private static boolean waitForService(UiDevice device, Context context, boolean running) throws Exception {
        long deadline = SystemClock.elapsedRealtime() + 9_000;
        do {
            String services = device.executeShellCommand("dumpsys activity services " + context.getPackageName());
            int index = services.indexOf("computers.P2pKeepAliveService");
            boolean foreground = index >= 0 && services.substring(index,
                    Math.min(services.length(), index + 3200)).contains("isForeground=true");
            if (foreground == running) return true;
            SystemClock.sleep(250);
        } while (SystemClock.elapsedRealtime() < deadline);
        return false;
    }

    @SuppressWarnings({"unchecked", "rawtypes"})
    private static void registerFixturePath(Context context, Session session, String hostId, AddressTuple address)
            throws Exception {
        Class<?> route = Class.forName(DirectInviteTunnel.class.getName() + "$Route");
        Constructor<DirectInviteTunnel.Path> constructor = DirectInviteTunnel.Path.class.getDeclaredConstructor(
                Session.class, String.class, AddressTuple.class, Network.class, Network.class, boolean.class, route,
                String.class, HostInvite.class, java.security.cert.X509Certificate.class);
        constructor.setAccessible(true);
        Network network = context.getSystemService(ConnectivityManager.class).getActiveNetwork();
        var path = constructor.newInstance(session, hostId, address, network, null,
                NetHelper.preferPhysicalInviteNetwork(context), Enum.valueOf((Class) route, "SYSTEM"), hostId, null, null);
        Field slots = DirectInviteTunnel.class.getDeclaredField("sessionSlots");
        slots.setAccessible(true);
        assertTrue(((Semaphore) slots.get(null)).tryAcquire());
        for (String fieldName : new String[]{"sessions", "preferredPaths"}) {
            Field field = DirectInviteTunnel.class.getDeclaredField(fieldName);
            field.setAccessible(true);
            ((ConcurrentHashMap<String, DirectInviteTunnel.Path>) field.get(null)).put(hostId, path);
        }
    }
}
