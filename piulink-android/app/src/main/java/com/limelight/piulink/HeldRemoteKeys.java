package com.limelight.piulink;

import java.util.HashMap;
import java.util.Map;

/** A remote key stays down until the last physical key or shortcut that owns it releases it. */
public final class HeldRemoteKeys {
    private static final class Held {
        final short key;
        final byte modifier;
        Held(short key, byte modifier) { this.key = key; this.modifier = modifier; }
    }
    private final Map<Long, Held> keys = new HashMap<>();
    private static long id(int device, int source) { return ((long)device << 32) | (source & 0xffffffffL); }
    public synchronized boolean press(int device, int source, short key, byte modifier) {
        long id = id(device, source);
        if (keys.containsKey(id)) return false;
        boolean first = !contains(key);
        keys.put(id, new Held(key, modifier));
        return first;
    }
    public synchronized boolean release(int device, int source, short key) {
        Held removed = keys.remove(id(device, source));
        return removed != null && removed.key == key && !contains(key);
    }
    public synchronized boolean contains(short key) {
        for (Held held : keys.values()) if (held.key == key) return true;
        return false;
    }
    public synchronized byte modifiers() {
        byte mask = 0;
        for (Held held : keys.values()) mask |= held.modifier;
        return mask;
    }
    public synchronized void clear() { keys.clear(); }
}
