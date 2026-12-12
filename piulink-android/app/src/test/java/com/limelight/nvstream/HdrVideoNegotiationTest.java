package com.limelight.nvstream;

import com.limelight.nvstream.jni.MoonBridge;

import org.junit.Test;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

public class HdrVideoNegotiationTest {
    private static final int HOST_HEVC_MAIN10 = 0x0200;
    private static final int HOST_AV1_MAIN10 = 0x20000;

    @Test
    public void hdrRequiresACommonTenBitCodec() {
        assertFalse(NvConnection.supportsCommonHdrProfile(MoonBridge.VIDEO_FORMAT_H265_MAIN10, HOST_AV1_MAIN10));
        assertFalse(NvConnection.supportsCommonHdrProfile(MoonBridge.VIDEO_FORMAT_AV1_MAIN10, HOST_HEVC_MAIN10));
        assertFalse(NvConnection.supportsCommonHdrProfile(
                MoonBridge.VIDEO_FORMAT_H265 | MoonBridge.VIDEO_FORMAT_AV1_MAIN8,
                HOST_HEVC_MAIN10 | HOST_AV1_MAIN10));
        assertTrue(NvConnection.supportsCommonHdrProfile(MoonBridge.VIDEO_FORMAT_H265_MAIN10, HOST_HEVC_MAIN10));
        assertTrue(NvConnection.supportsCommonHdrProfile(MoonBridge.VIDEO_FORMAT_AV1_MAIN10, HOST_AV1_MAIN10));
    }
}
