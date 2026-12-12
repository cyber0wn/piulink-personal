package com.limelight.piulink;

import java.util.Locale;
import org.json.JSONArray;
import org.json.JSONObject;
import org.junit.Test;
import static org.junit.Assert.assertEquals;

public class AnnouncementLocaleDeviceTest {
    @Test public void englishClientFiltersUnlabelledHanAndKeepsEnglish() throws Exception {
        JSONObject feed = new JSONObject().put("version", 1).put("items", new JSONArray()
                .put(new JSONObject().put("title", "公告").put("body", "本周安排"))
                .put(new JSONObject().put("title", "Schedule").put("body", "This week")));
        assertEquals(1, Announcements.readItems(feed, Locale.US).size());
        assertEquals("Schedule", Announcements.readItems(feed, Locale.US).get(0).title);
        assertEquals(2, Announcements.readItems(feed, Locale.CHINA).size());
    }
}
