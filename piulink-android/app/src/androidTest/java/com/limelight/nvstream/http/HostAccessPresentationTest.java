package com.limelight.nvstream.http;

import org.junit.Test;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertThrows;

public class HostAccessPresentationTest {
    @Test public void freshDiscoverySelectsDeviceAuthorizationAndRetainsAReal403() throws Exception {
        assertTrue(NvHTTP.requiresDeviceAccess("<root status_code=\"200\"><PiuLinkDeviceAccess>1</PiuLinkDeviceAccess></root>"));
        assertFalse(NvHTTP.requiresDeviceAccess("<root status_code=\"200\"><PairStatus>0</PairStatus></root>"));
        HostHttpResponseException denied = assertThrows(HostHttpResponseException.class,
                () -> NvHTTP.requiresDeviceAccess("<root status_code=\"403\"><paired>0</paired></root>"));
        assertEquals(403, denied.getErrorCode());
        assertFalse(denied.getMessage().contains("null"));
    }
}
