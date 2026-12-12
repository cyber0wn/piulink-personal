package com.limelight.piulink.access;

import org.junit.Test;
import static org.junit.Assert.*;

public class LocalApprovalRouteTest {
    @Test public void requiresAnAttached192168Subnet() {
        byte[] local = {(byte)192, (byte)168, 1, 20};
        assertTrue(DeviceAccessFlow.samePrivateLan(local, new byte[]{(byte)192, (byte)168, 1, 8}, 24));
        assertFalse(DeviceAccessFlow.samePrivateLan(local, new byte[]{(byte)192, (byte)168, 2, 8}, 24));
        assertFalse(DeviceAccessFlow.samePrivateLan(local, new byte[]{(byte)192, 0, 2, 8}, 16));
        assertFalse(DeviceAccessFlow.samePrivateLan(local, new byte[16], 24));
    }
}
