package com.limelight;

import static org.junit.Assert.assertEquals;
import org.junit.Test;

public class VideoReceiveWindowTest {
    @Test public void onlyCountsAdvancingIncompleteVideo() {
        VideoReceiveWindow window = new VideoReceiveWindow();
        assertEquals(0, window.sample(0, 0));
        assertEquals(0, window.sample(2, 0));
        assertEquals(3, window.sample(6, 0));
        assertEquals(0, window.sample(6, 0));
        assertEquals(0, window.sample(12, 1));
        assertEquals(0, window.sample(12, 2));
        window.reset();
        assertEquals(4, window.sample(5, 0));
    }
}
