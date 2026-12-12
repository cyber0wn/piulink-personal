package com.limelight.piulink;

import org.junit.Test;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

public class SettingExplanationsTest {
    @Test
    public void nullAndUnknownKeysReturnZeroWithoutThrowing() {
        assertEquals(0, SettingExplanations.forKey(null));
        assertEquals(0, SettingExplanations.forKey("unknown_setting_key"));
        assertTrue(SettingExplanations.forKey("checkbox_auto_bitrate") != 0);
    }
}
