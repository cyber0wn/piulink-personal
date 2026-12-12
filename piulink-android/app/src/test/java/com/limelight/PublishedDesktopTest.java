package com.limelight;

import com.limelight.nvstream.http.NvApp;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import org.junit.Test;
import static org.junit.Assert.*;

public class PublishedDesktopTest {
    @Test public void hiddenMissingAndAmbiguousDesktopsRequireAChoice() {
        NvApp game = new NvApp("Game", 5, false);
        NvApp desktop = new NvApp("Desktop", 7, false);
        NvApp second = new NvApp("桌面", 9, false);
        List<NvApp> apps = Arrays.asList(game, desktop);
        assertNull(AppView.findPublishedDesktop(Collections.singletonList(game), Collections.emptySet()));
        assertSame(desktop, AppView.findPublishedDesktop(apps, Collections.emptySet()));
        assertNull(AppView.findPublishedDesktop(apps, Collections.singleton(7)));
        assertNull(AppView.findPublishedDesktop(Arrays.asList(desktop, second), Collections.emptySet()));
    }
}
