package com.limelight.piulink;

import android.content.Context;
import android.view.KeyEvent;
import android.view.LayoutInflater;
import android.view.View;
import com.limelight.R;
import com.limelight.nvstream.input.KeyboardPacket;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.List;
import org.json.JSONArray;
import org.json.JSONObject;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.annotation.Config;
import static org.junit.Assert.*;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = 34)
public class ReleaseInteractionTest {
    @Test public void winTapSendsStandaloneKeyAndLongPressArmsOneChord() {
        PcKeyboardView keyboard = new PcKeyboardView(RuntimeEnvironment.getApplication(), null);
        List<Integer> codes = new ArrayList<>();
        List<Byte> modifiers = new ArrayList<>();
        keyboard.bind((key, mask) -> { codes.add(key); modifiers.add(mask); }, () -> {});
        View win = keyboard.findViewWithTag("META_LEFT");
        win.performClick();
        assertTrue(win.performLongClick());
        keyboard.findViewWithTag("E").performClick();
        keyboard.findViewWithTag("E").performClick();
        assertEquals(List.of(KeyEvent.KEYCODE_META_LEFT, KeyEvent.KEYCODE_E, KeyEvent.KEYCODE_E), codes);
        assertEquals(List.of((byte) 0, KeyboardPacket.MODIFIER_META, (byte) 0), modifiers);
    }

    @Test public void dismissedAnnouncementsStayHiddenUntilTheContentChanges() throws Exception {
        Context context = RuntimeEnvironment.getApplication();
        context.getSharedPreferences("official_announcements", Context.MODE_PRIVATE).edit().clear().commit();
        Method render = Announcements.class.getDeclaredMethod("showItems", List.class);
        render.setAccessible(true);
        JSONObject item = new JSONObject().put("title", "Update").put("body", "First version");
        JSONObject feed = new JSONObject().put("version", 1).put("items", new JSONArray().put(item));
        Announcements first = (Announcements) LayoutInflater.from(context).inflate(R.layout.view_announcements, null);
        render.invoke(first, Announcements.readItems(feed, java.util.Locale.ENGLISH));
        assertEquals(View.VISIBLE, first.getVisibility());
        first.findViewById(R.id.announcementDismiss).performClick();
        assertEquals(View.GONE, first.getVisibility());
        Announcements reopened = (Announcements) LayoutInflater.from(context).inflate(R.layout.view_announcements, null);
        render.invoke(reopened, Announcements.readItems(feed, java.util.Locale.ENGLISH));
        assertEquals(View.GONE, reopened.getVisibility());
        item.put("body", "Changed content");
        render.invoke(reopened, Announcements.readItems(feed, java.util.Locale.ENGLISH));
        assertEquals(View.VISIBLE, reopened.getVisibility());
    }
}
