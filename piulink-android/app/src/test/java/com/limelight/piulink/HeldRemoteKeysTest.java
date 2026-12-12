package com.limelight.piulink;

import org.junit.Test;
import static org.junit.Assert.*;

public class HeldRemoteKeysTest {
    @Test public void mappedKeyAndSecondKeyboardShareOneRemoteKey() {
        HeldRemoteKeys keys = new HeldRemoteKeys();
        short shift = (short)0x80a0;
        assertTrue(keys.press(3, 113, shift, (byte)1));
        assertFalse(keys.press(3, 113, shift, (byte)1));
        assertFalse(keys.press(5, 59, shift, (byte)1));
        assertEquals(1, keys.modifiers());
        assertFalse(keys.release(3, 113, shift));
        assertTrue(keys.release(5, 59, shift));
        assertEquals(0, keys.modifiers());
    }
    @Test public void shortcutReleaseDoesNotLiftPhysicalModifierAndFocusLossClearsOwners() {
        HeldRemoteKeys keys = new HeldRemoteKeys();
        short ctrl = (short)0x80a2;
        assertTrue(keys.press(3, 113, ctrl, (byte)2));
        assertFalse(keys.press(-9, 113, ctrl, (byte)2));
        assertFalse(keys.release(-9, 113, ctrl));
        assertEquals(2, keys.modifiers());
        keys.clear();
        assertFalse(keys.release(3, 113, ctrl));
        assertEquals(0, keys.modifiers());
    }
}
