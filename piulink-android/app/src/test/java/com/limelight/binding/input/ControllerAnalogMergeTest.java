package com.limelight.binding.input;

import org.junit.Test;
import static org.junit.Assert.assertEquals;

public class ControllerAnalogMergeTest {
    @Test public void triggersUseAbsolutePressureAndSticksKeepTheStrongestDirection() {
        assertEquals(255, ControllerHandler.strongestTrigger((byte)127, (byte)255) & 0xff);
        assertEquals(250, ControllerHandler.strongestTrigger((byte)250, (byte)100) & 0xff);
        assertEquals(-20000, ControllerHandler.strongestStick((short)13000, (short)-20000));
        assertEquals(21000, ControllerHandler.strongestStick((short)-12000, (short)21000));
        assertEquals(Short.MIN_VALUE, ControllerHandler.strongestStick(Short.MIN_VALUE, Short.MAX_VALUE));
    }
}
