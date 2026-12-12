package com.limelight;

/** Counts missing frames only when incoming video advanced and the assembler completed none. */
final class VideoReceiveWindow {
    private long observed;
    private long complete;

    void reset() {
        observed = complete = 0;
    }

    int sample(long nextObserved, long nextComplete) {
        long advanced = nextObserved - observed;
        // The newest frame may still be in flight.
        long lost = nextComplete == complete && advanced > 2 ? advanced - 1 : 0;
        observed = nextObserved;
        complete = nextComplete;
        return (int)Math.min(lost, Integer.MAX_VALUE);
    }
}
