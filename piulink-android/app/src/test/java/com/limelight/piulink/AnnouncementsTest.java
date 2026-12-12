package com.limelight.piulink;

import java.util.List;
import java.util.Locale;
import org.json.JSONObject;
import org.junit.Test;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

public class AnnouncementsTest {
    @Test public void selectsMatchingLocaleAndDropsUnlocalizedHanOnEnglishUi() throws Exception {
        JSONObject localizedFeed = new JSONObject("{"
                + "\"version\":1,"
                + "\"items\":[{"
                + "\"title\":\"PiuLink 公告上线\","
                + "\"body\":\"版本更新和服务通知将发布在这里。\","
                + "\"locales\":{"
                + "\"en\":{\"title\":\"PiuLink Announcements\",\"body\":\"Release updates and service notices will appear here.\"},"
                + "\"zh-TW\":{\"title\":\"PiuLink 公告上線\",\"body\":\"版本更新與服務通知將發布於此。\"}"
                + "}"
                + "}]"
                + "}");

        List<Announcements.Item> en = Announcements.readItems(localizedFeed, Locale.ENGLISH);
        assertEquals(1, en.size());
        assertEquals("PiuLink Announcements", en.get(0).title);

        List<Announcements.Item> tw = Announcements.readItems(localizedFeed, Locale.TRADITIONAL_CHINESE);
        assertEquals(1, tw.size());
        assertEquals("PiuLink 公告上線", tw.get(0).title);

        List<Announcements.Item> cn = Announcements.readItems(localizedFeed, Locale.SIMPLIFIED_CHINESE);
        assertEquals(1, cn.size());
        assertEquals("PiuLink 公告上线", cn.get(0).title);

        JSONObject legacyCnOnlyFeed = new JSONObject("{"
                + "\"version\":1,"
                + "\"items\":[{\"title\":\"PiuLink 公告上线\",\"body\":\"版本更新和服务通知将发布在这里。\"}]"
                + "}");
        assertTrue(Announcements.readItems(legacyCnOnlyFeed, Locale.ENGLISH).isEmpty());
        assertEquals(1, Announcements.readItems(legacyCnOnlyFeed, Locale.SIMPLIFIED_CHINESE).size());
    }
}
