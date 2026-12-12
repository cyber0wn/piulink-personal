package com.limelight.utils;

import org.junit.Test;
import java.io.File;
import static org.junit.Assert.*;

public class CacheHelperTest {
    @Test public void opaqueHostIdsUseOneStableCacheEntry() {
        File root = new File("cache-fixture");
        File bucket = new File(root, "boxart");
        String canonical = "93A00000-0000-4000-8000-000000000001";
        assertEquals(new File(bucket, canonical), CacheHelper.openPath(false, root, "boxart", canonical));
        String label = "会议室 / 一号显示屏";
        File first = CacheHelper.openPath(false, root, "boxart", label);
        assertEquals(bucket, first.getParentFile());
        assertEquals(first, CacheHelper.openPath(false, root, "boxart", label));
        assertNotEquals(first, CacheHelper.openPath(false, root, "boxart", "会议室 / 二号显示屏"));
    }
}
