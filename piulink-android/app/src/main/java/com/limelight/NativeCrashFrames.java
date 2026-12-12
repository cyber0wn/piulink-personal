package com.limelight;

import com.limelight.nvstream.jni.MoonBridge;
import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import org.json.JSONArray;
import org.json.JSONObject;

/** Reports relative instruction offsets from the faulting thread of a native crash. */
final class NativeCrashFrames {
    private static final int LIMIT = 2 * 1024 * 1024;
    private static final String[] SYMBOLS = {
        "libmoonlight_core.so", "libgojni.so", "libc.so", "libart.so", "libmediandk.so", "libstagefright.so"
    };

    private NativeCrashFrames() {}

    static void append(InputStream input, long time, JSONArray events) throws Exception {
        if (input == null) return;
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buf = new byte[8192];
        for (int n; (n = input.read(buf)) != -1;) {
            if (out.size() + n > LIMIT) return;
            out.write(buf, 0, n);
        }
        appendFrames(MoonBridge.rustCrashFrames(out.toByteArray()), time, events);
    }

    static void appendFrames(long[] frames, long time, JSONArray events) throws Exception {
        for (long frame : frames) {
            int library = (int)(frame >>> 32);
            int offset = (int)frame;
            if (library < 0 || library >= SYMBOLS.length || offset < 0) continue;
            events.put(new JSONObject().put("time", time).put("code", "crash.native_frame")
                    .put("symbol", SYMBOLS[library]).put("value", offset));
        }
    }
}
