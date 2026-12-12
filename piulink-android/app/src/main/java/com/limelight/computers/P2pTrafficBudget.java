package com.limelight.computers;

/** Conservative process-wide rolling budget for idle non-Wi-Fi P2P upkeep. */
final class P2pTrafficBudget {
    private static final long MINUTE_MS = 60_000;
    // Leave room below the 10 MB target for sampling delay, in-flight reconnects and network overhead.
    private static final long PAUSE_AT_BYTES = 8_000_000;
    private final long[] totals = new long[61];
    private final long[] minutes = new long[61];
    private long lastBytes = -1;
    private boolean lastCapped;
    private boolean exhausted;

    P2pTrafficBudget() {
        java.util.Arrays.fill(minutes, -1);
    }

    boolean sample(long nowMs, long bytes, boolean capped) {
        long minute = nowMs / MINUTE_MS;
        if (bytes >= 0 && lastBytes >= 0 && bytes >= lastBytes && lastCapped) {
            int index = (int) (minute % totals.length);
            if (minutes[index] != minute) {
                minutes[index] = minute;
                totals[index] = 0;
            }
            totals[index] += bytes - lastBytes;
        }
        boolean trusted = bytes >= 0 && (lastBytes < 0 || bytes >= lastBytes);
        lastBytes = bytes;
        lastCapped = capped;
        long total = 0;
        for (int index = 0; index < totals.length; index++) {
            long age = minute - minutes[index];
            if (age >= 0 && age <= 60) total += totals[index];
        }
        exhausted = total >= PAUSE_AT_BYTES;
        return !capped || (trusted && !exhausted);
    }

    boolean isExhausted() {
        return exhausted;
    }
}
