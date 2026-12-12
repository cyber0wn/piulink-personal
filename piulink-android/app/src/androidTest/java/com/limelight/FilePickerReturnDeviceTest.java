package com.limelight;

import androidx.test.core.app.ActivityScenario;
import org.junit.Test;
import java.lang.reflect.Field;
import static org.junit.Assert.assertEquals;

public class FilePickerReturnDeviceTest {
    @Test public void recreatingHomeRetainsPendingTransferDestination() throws Exception {
        Field destination = PcView.class.getDeclaredField("pendingSendFileUuid");
        destination.setAccessible(true);
        try (ActivityScenario<PcView> scenario = ActivityScenario.launch(PcView.class)) {
            scenario.onActivity(home -> {
                try { destination.set(home, "test-selected-host"); }
                catch (IllegalAccessException error) { throw new AssertionError(error); }
            });
            scenario.recreate();
            scenario.onActivity(home -> {
                try { assertEquals("test-selected-host", destination.get(home)); }
                catch (IllegalAccessException error) { throw new AssertionError(error); }
            });
        }
    }
}
