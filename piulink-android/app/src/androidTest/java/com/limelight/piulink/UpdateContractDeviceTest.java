package com.limelight.piulink;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertThrows;

import androidx.test.platform.app.InstrumentationRegistry;
import org.junit.Test;

public class UpdateContractDeviceTest {
    @Test
    public void nativeUpdaterRequiresTheConfirmedReleaseDigest() {
        var context = InstrumentationRegistry.getInstrumentation().getTargetContext();
        var error = assertThrows(Exception.class, () -> NativeTunnel.prepareConfirmedUpdate(
                "android-client", "0.0.0", context.getCacheDir().getAbsolutePath(), "", "0.0.1", ""));
        assertEquals("invalid confirmed release", error.getMessage());
    }
}
