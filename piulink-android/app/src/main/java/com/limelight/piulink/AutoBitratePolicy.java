package com.limelight.piulink;

final class AutoBitratePolicy {
    static final int MIN_BITRATE_KBPS = 3_000;

    private AutoBitratePolicy() {
    }

    static DisplayInventoryClient.Mode fitTvOutput(DisplayInventoryClient.Mode stream,
                                                    java.util.List<DisplayInventoryClient.Mode> outputs) {
        if (stream.width <= 0 || stream.height <= 0) return stream;
        double bestScale = 0;
        int bestFps = 0;
        for (DisplayInventoryClient.Mode output : outputs) {
            if (output.width <= 0 || output.height <= 0 || output.fps <= 0) continue;
            int fps = Math.min(stream.fps, output.fps);
            double scale = Math.min(1d, Math.min((double) output.width / stream.width,
                    (double) output.height / stream.height));
            if (fps > bestFps || (fps == bestFps && scale > bestScale)) {
                bestFps = fps;
                bestScale = scale;
            }
        }
        if (bestFps == 0 || (bestScale == 1 && bestFps == stream.fps)) return stream;
        return new DisplayInventoryClient.Mode(Math.max(2, (int) (stream.width * bestScale) & ~1),
                Math.max(2, (int) (stream.height * bestScale) & ~1), bestFps);
    }

    static DisplayInventoryClient.Mode physicalMode(String route, int width, int height,
                                                     boolean automatic, String preference, boolean saveData) {
        return physicalMode(route, width, height, 60, automatic, preference, saveData);
    }

    static DisplayInventoryClient.Mode physicalMode(String route, int width, int height, int configuredFps,
                                                     boolean automatic, String preference, boolean saveData) {
        int preferredFps = configuredFps > 0 ? configuredFps : 60;
        if (!automatic || "local".equals(route) || width <= 0 || height <= 0)
            return new DisplayInventoryClient.Mode(width, height, preferredFps);
        boolean saving = "stable".equals(preference) || ("metered".equals(route) && saveData);
        boolean quality = !saving && "quality".equals(preference);
        int longEdge = saving ? 1280 : quality ? 2560 : 1920;
        int shortEdge = saving ? 720 : quality ? 1440 : 1080;
        double scale = Math.min(1d, Math.min((double) longEdge / Math.max(width, height),
                (double) shortEdge / Math.min(width, height)));
        return new DisplayInventoryClient.Mode(Math.max(2, (int)(width * scale) & ~1),
                Math.max(2, (int)(height * scale) & ~1), quality ? preferredFps : Math.min(preferredFps, 30));
    }

}
