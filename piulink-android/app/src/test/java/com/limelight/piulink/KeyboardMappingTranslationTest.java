package com.limelight.piulink;

import android.view.KeyEvent;

import com.limelight.binding.input.KeyboardTranslator;

import org.junit.Test;
import static org.junit.Assert.assertEquals;

public class KeyboardMappingTranslationTest {
    @Test public void translatesExtendedKeyboardKeysForStreaming() {
        assertEquals((short) 0x8041, KeyboardTranslator.translateKeyCode(KeyEvent.KEYCODE_A));
        assertEquals((short) 0x8067, KeyboardTranslator.translateKeyCode(KeyEvent.KEYCODE_NUMPAD_7));
        assertEquals((short) 0x800d, KeyboardTranslator.translateKeyCode(KeyEvent.KEYCODE_NUMPAD_ENTER));
        assertEquals((short) 0x807c, KeyboardTranslator.translateKeyCode(KeyEvent.KEYCODE_F13));
        assertEquals((short) 0x8087, KeyboardTranslator.translateKeyCode(KeyEvent.KEYCODE_F24));
        assertEquals((short) 0x802c, KeyboardTranslator.translateKeyCode(KeyEvent.KEYCODE_SYSRQ));
        assertEquals((short) 0, KeyboardTranslator.translateKeyCode(KeyEvent.KEYCODE_UNKNOWN));
    }
}
