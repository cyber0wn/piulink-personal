package com.limelight.nvstream.http;

import androidx.test.ext.junit.runners.AndroidJUnit4;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.xmlpull.v1.XmlPullParserException;

import java.io.StringReader;
import java.util.LinkedList;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

@RunWith(AndroidJUnit4.class)
public class HostXmlDeviceTest {
    @Test public void companionPortsAreScopedToDiscoveredHostAndRoute() {
        android.content.Context context = androidx.test.platform.app.InstrumentationRegistry
                .getInstrumentation().getTargetContext();
        String host = java.util.UUID.randomUUID().toString();
        String route = "192.0.2.32";
        try {
            com.limelight.piulink.access.DeviceAccessFlow.noteCompanionPort(host, route, 51234);
            assertEquals(51234, com.limelight.piulink.access.DeviceAccessFlow.companionPort(context, host, route));
            assertEquals(48011, com.limelight.piulink.access.DeviceAccessFlow.companionPort(context, host, "192.0.2.33"));
            assertEquals(48011, com.limelight.piulink.access.DeviceAccessFlow.companionPort(context, host + "-other", route));
            com.limelight.piulink.access.DeviceAccessFlow.remember(context, host, "test-pin", route, 51234, "fixture", "test");
            com.limelight.piulink.access.DeviceAccessFlow.noteCompanionPort(host, route, 65536);
            assertEquals(48011, com.limelight.piulink.access.DeviceAccessFlow.companionPort(context, host, route));
        } finally {
            com.limelight.piulink.access.DeviceAccessFlow.forget(context, host);
        }
        assertEquals(48011, com.limelight.piulink.access.DeviceAccessFlow.companionPort(context, host, route));
    }

    @Test public void appListAndPairingRepliesCrossRustJni() throws Exception {
        assertEquals("桌面 🖥", NvHTTP.getXmlString(
                "<root status_code='200'><hostname>桌面 &#x1f5a5;</hostname></root>", "hostname", true));
        assertNull(NvHTTP.getXmlString("<root status_code='200'/>", "PairStatus", false));
        assertThrows(XmlPullParserException.class,
                () -> NvHTTP.getXmlString("<root status_code='200'/>", "PairStatus", true));
        HostHttpResponseException denied = assertThrows(HostHttpResponseException.class,
                () -> NvHTTP.getXmlString("<root status_code='401' status_message='Denied'/>", "paired", true));
        assertEquals(401, denied.getErrorCode());
        assertEquals("Denied", denied.getErrorMessage());
        LinkedList<NvApp> apps = NvHTTP.getAppListByReader(new StringReader(
                "<root status_code='200'><App><AppTitle>桌面 &amp; 游戏</AppTitle><ID>7</ID>"
                        + "<IsHdrSupported>1</IsHdrSupported></App><App><ID>bad</ID></App></root>"));
        assertEquals(1, apps.size());
        assertEquals(7, apps.getFirst().getAppId());
        assertTrue(apps.getFirst().isHdrSupported());
        assertEquals("桌面 & 游戏", apps.getFirst().getAppName());
    }
}
