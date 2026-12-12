package com.limelight;

import org.json.JSONArray;
import org.junit.Test;
import static org.junit.Assert.*;

public class NativeCrashFramesTest {
    @Test public void reportsOnlyKnownSymbolsAndNonnegativeRelativeOffsets() throws Exception {
        JSONArray rows = new JSONArray();
        long[] frames = {1234567, (7L << 32) | 123, (2L << 32) | 0x80000000L};
        NativeCrashFrames.appendFrames(frames, 1770000000, rows);
        assertEquals(1, rows.length());
        assertEquals("crash.native_frame", rows.getJSONObject(0).getString("code"));
        assertEquals("libmoonlight_core.so", rows.getJSONObject(0).getString("symbol"));
        assertEquals(1234567, rows.getJSONObject(0).getInt("value"));
    }
}
