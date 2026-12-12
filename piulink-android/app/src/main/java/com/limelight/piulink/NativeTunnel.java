package com.limelight.piulink;

import com.limelight.nvstream.jni.MoonBridge;
import java.io.IOException;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicLong;
import java.util.concurrent.atomic.AtomicReference;

/**
 * Thin JNI facade over `engines/rust/tunnel` (replaces legacy Go `piulink-direct.aar`).
 */
public final class NativeTunnel {
    static {
        // Ensure libmoonlight-core.so (which links piulink_tunnel) is loaded.
        MoonBridge.getStageName(0);
    }

    private NativeTunnel() {}

    public static final class Session {
        private long handle;

        private Session(long rawHandle) {
            this.handle = rawHandle;
        }

        public synchronized boolean alive() {
            return handle != 0 && nativeAlive(handle);
        }

        public synchronized int fileTransferLocalPort() {
            return handle == 0 ? 0 : nativeFileTransferLocalPort(handle);
        }

        public synchronized String peerAddress() {
            return handle == 0 ? "" : nativePeerAddress(handle);
        }

        public synchronized String statsJSON() {
            return handle == 0 ? "{}" : nativeStatsJson(handle);
        }

        public synchronized void stop() {
            long h = handle;
            handle = 0;
            if (h != 0) {
                nativeDestroy(h);
            }
        }
    }

    @FunctionalInterface
    private interface NativeStarter {
        long start(long cancelHandle) throws IOException;
    }

    private static Session startInterruptibly(NativeStarter starter, String fallbackError) throws IOException {
        if (Thread.currentThread().isInterrupted()) {
            throw new IOException("PiuLink direct tunnel cancelled");
        }
        final long cancelHandle = nativeCreateCancelToken();
        final AtomicInteger refs = new AtomicInteger(2);
        final AtomicBoolean cancelled = new AtomicBoolean(false);
        final AtomicLong handleOut = new AtomicLong(0);
        final AtomicReference<IOException> errorOut = new AtomicReference<>();

        Runnable releaseToken = () -> {
            if (refs.decrementAndGet() == 0 && cancelHandle != 0) {
                nativeDestroyCancelToken(cancelHandle);
            }
        };

        Thread worker = new Thread(() -> {
            try {
                long h = starter.start(cancelHandle);
                if (h != 0) {
                    if (cancelled.get()) {
                        nativeDestroy(h);
                    } else {
                        handleOut.set(h);
                        if (cancelled.get() && handleOut.compareAndSet(h, 0)) {
                            nativeDestroy(h);
                        }
                    }
                }
            } catch (IOException e) {
                errorOut.set(e);
            } finally {
                releaseToken.run();
            }
        }, "PiuLink Tunnel Start");
        worker.setDaemon(true);
        worker.start();

        try {
            worker.join();
        } catch (InterruptedException interrupted) {
            cancelled.set(true);
            if (cancelHandle != 0) {
                nativeSignalCancelToken(cancelHandle);
            }
            long lateHandle = handleOut.getAndSet(0);
            if (lateHandle != 0) {
                nativeDestroy(lateHandle);
            }
            Thread.currentThread().interrupt();
            throw new IOException("PiuLink direct tunnel cancelled", interrupted);
        } finally {
            releaseToken.run();
        }

        IOException failure = errorOut.get();
        if (failure != null) {
            throw failure;
        }
        long h = handleOut.getAndSet(0);
        if (h == 0) {
            throw new IOException(fallbackError);
        }
        return new Session(h);
    }

    public static Session start(String configJson) throws IOException {
        return startInterruptibly(
                cancelHandle -> nativeStart(configJson, cancelHandle),
                "Could not establish PiuLink direct tunnel");
    }

    public static Session startOnNetwork(String configJson, String ifaceName, long networkHandle) throws IOException {
        return startInterruptibly(
                cancelHandle -> nativeStartOnNetwork(configJson, ifaceName, networkHandle, cancelHandle),
                "Could not establish bound PiuLink direct tunnel");
    }

    public static String checkUpdate(String channel, String installedVersion) throws IOException {
        return nativeCheckUpdate(channel, installedVersion);
    }

    public static String prepareConfirmedUpdate(
            String channel,
            String installedVersion,
            String cacheDir,
            String seedPath,
            String confirmedVersion,
            String confirmedSha256) throws IOException {
        return nativePrepareConfirmedUpdate(
                channel,
                installedVersion,
                cacheDir,
                seedPath == null ? "" : seedPath,
                confirmedVersion,
                confirmedSha256);
    }

    private static native long nativeCreateCancelToken();
    private static native void nativeSignalCancelToken(long cancelHandle);
    private static native void nativeDestroyCancelToken(long cancelHandle);
    private static native long nativeStart(String configJson, long cancelHandle) throws IOException;
    private static native long nativeStartOnNetwork(String configJson, String ifaceName, long networkHandle, long cancelHandle) throws IOException;
    private static native boolean nativeAlive(long handle);
    private static native int nativeFileTransferLocalPort(long handle);
    private static native String nativePeerAddress(long handle);
    private static native String nativeStatsJson(long handle);
    private static native void nativeDestroy(long handle);
    private static native String nativeCheckUpdate(String channel, String installedVersion) throws IOException;
    private static native String nativePrepareConfirmedUpdate(
            String channel,
            String installedVersion,
            String cacheDir,
            String seedPath,
            String version,
            String sha256) throws IOException;
}
