package com.limelight.nvstream.jni;

public final class AndroidSessionDisplayPolicy {
    static {
        System.loadLibrary("moonlight-core");
    }

    private AndroidSessionDisplayPolicy() {}

    /**
     * Returns the selected index followed by the available width/height pairs.
     * Candidates are groups of width, height, desktop refresh rate and decoder support (0 or 1).
     */
    public static native int[] resolutions(int desktopWidth, int desktopHeight, int desktopHz,
                                           int videoWidth, int videoHeight, int[] candidates);
}
