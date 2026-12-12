package com.limelight.grid;

import android.app.Instrumentation;
import android.content.Context;
import androidx.test.platform.app.InstrumentationRegistry;
import com.limelight.AppView;
import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.NvApp;
import com.limelight.preferences.PreferenceConfiguration;
import com.limelight.utils.CacheHelper;

import java.io.OutputStream;
import java.util.Collections;
import java.util.UUID;
import org.junit.Test;
import static org.junit.Assert.*;

public class AppFavoritesDeviceTest {
    @Test public void savedFavoritesSurviveRefreshAndCanBeRemoved() throws Exception {
        Instrumentation inst = InstrumentationRegistry.getInstrumentation();
        Context context = inst.getTargetContext();
        ComputerDetails computer = new ComputerDetails();
        computer.uuid = UUID.randomUUID().toString();
        // A cached cover keeps the test offline.
        try (OutputStream cache = CacheHelper.openCacheFileForOutput(context.getCacheDir(),
                "boxart", computer.uuid, "42.png")) { cache.write(0); }
        try {
            inst.runOnMainSync(() -> {
                AppGridAdapter adapter = new AppGridAdapter(context, PreferenceConfiguration.readPreferences(context),
                        computer, "test", false);
                try {
                    AppView.AppObject app = new AppView.AppObject(new NvApp("Fixture", 42, false));
                    adapter.updateLibraryState(Collections.singleton(42), Collections.emptyList(),
                            AppGridAdapter.FILTER_FAVORITES, "");
                    adapter.addApp(app);
                    adapter.refreshLibrary();
                    assertEquals(1, adapter.getCount());
                    assertTrue(app.isFavorite);
                    adapter.updateFavoriteApps(Collections.emptySet());
                    assertEquals(0, adapter.getCount());
                    assertFalse(app.isFavorite);
                } finally { adapter.close(); }
            });
        } finally {
            new com.limelight.grid.assets.DiskAssetLoader(context).deleteAssetsForComputer(computer.uuid);
        }
    }
}
