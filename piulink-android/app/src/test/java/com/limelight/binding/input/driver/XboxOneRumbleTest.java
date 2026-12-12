package com.limelight.binding.input.driver;

import org.junit.Test;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

public class XboxOneRumbleTest {
    @Test public void fullUnsignedRangeMapsToGipMotorLevels() {
        int previous = 0;
        for (int magnitude = 0; magnitude <= 0xffff; magnitude++) {
            int level = XboxOneController.motorLevel((short)magnitude);
            assertTrue(level >= previous && level <= 100);
            previous = level;
        }
        assertEquals(0, XboxOneController.motorLevel((short)0));
        assertEquals(50, XboxOneController.motorLevel((short)0x8000));
        assertEquals(100, XboxOneController.motorLevel((short)0xffff));
    }
}
