package com.limelight.utils;

import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ShortcutInfo;
import android.content.pm.ShortcutManager;
import androidx.test.filters.SdkSuppress;
import androidx.test.platform.app.InstrumentationRegistry;
import com.limelight.PcView;
import java.util.ArrayList;
import java.util.List;
import org.junit.Test;
import static org.junit.Assert.*;
import static org.junit.Assume.*;

@SdkSuppress(minSdkVersion = 25)
public class ShortcutQuotaDeviceTest {
    @Test(timeout = 8000) public void fullLauncherQuotaCanAcceptTheNextComputer() {
        Context context = InstrumentationRegistry.getInstrumentation().getTargetContext();
        ShortcutManager manager = context.getSystemService(ShortcutManager.class);
        int limit = manager.getMaxShortcutCountPerActivity();
        assumeTrue(limit > 0 && manager.getDynamicShortcuts().isEmpty());
        ComponentName activity = new ComponentName(context, PcView.class);
        List<ShortcutInfo> entries = new ArrayList<>();
        List<String> ids = new ArrayList<>();
        for (int i = 0; i <= limit; i++) {
            String id = "quota-test-" + i;
            ids.add(id);
            entries.add(new ShortcutInfo.Builder(context, id).setActivity(activity)
                    .setShortLabel(id).setRank(i)
                    .setIntent(new Intent(Intent.ACTION_VIEW).setComponent(activity)).build());
        }
        try {
            assertTrue(manager.setDynamicShortcuts(entries.subList(0, limit)));
            ShortcutHelper.reapShortcutsForDynamicAdd(manager);
            assertEquals(limit - 1, manager.getDynamicShortcuts().size());
            for (ShortcutInfo shortcut : manager.getDynamicShortcuts())
                assertNotEquals(ids.get(limit - 1), shortcut.getId());
            assertTrue(manager.addDynamicShortcuts(entries.subList(limit, limit + 1)));
            assertEquals(limit, manager.getDynamicShortcuts().size());
        } finally {
            manager.removeDynamicShortcuts(ids);
        }
    }
}
