package com.limelight.computers;

import org.junit.Test;

import java.lang.reflect.Method;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.locks.ReentrantLock;

import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

public class DirectInviteMaintenanceTest {
    @Test public void foregroundTransitionWhileWaitingForConnectionLockCancelsBackgroundReconnect()
            throws Exception {
        HostInvite invite = HostInvite.parse("https://example.invalid/piulink/join#" +
                "0".repeat(64) + ".00000000-0000-0000-0000-000000000001");
        Method connectionLock = DirectInviteTunnel.class.getDeclaredMethod("connectionLock", String.class);
        connectionLock.setAccessible(true);
        ReentrantLock lock = (ReentrantLock) connectionLock.invoke(null, invite.uuid);
        AtomicBoolean idle = new AtomicBoolean(true);
        FutureTask<DirectInviteTunnel.Path> attempt = new FutureTask<>(() ->
                DirectInviteTunnel.reconnectInBackground(null, invite, null, null, idle::get));
        Thread worker = new Thread(attempt);
        lock.lock();
        try {
            worker.start();
            long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5);
            while (!lock.hasQueuedThread(worker) && !attempt.isDone() && System.nanoTime() < deadline)
                Thread.sleep(1);
            assertTrue("background reconnect is waiting for the per-host lock", lock.hasQueuedThread(worker));
            idle.set(false);
        } finally {
            lock.unlock();
        }
        assertNull("a newly visible app owns the route", attempt.get(5, TimeUnit.SECONDS));
    }
}
