package com.limelight.nvstream.mdns;

import org.junit.Test;
import java.net.Inet4Address;
import java.net.Inet6Address;
import java.net.InetAddress;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import static org.junit.Assert.assertEquals;

public class MdnsDiscoveryDeviceTest {
    @Test public void concurrentIpv6ResultsReportEveryHostOnce() throws Exception {
        AtomicInteger notices = new AtomicInteger();
        MdnsDiscoveryAgent agent = new MdnsDiscoveryAgent(new MdnsDiscoveryListener() {
            public void notifyComputerAdded(MdnsComputer computer) { notices.incrementAndGet(); }
            public void notifyDiscoveryFailure(Exception failure) { throw new AssertionError(failure); }
        }) {
            public void startDiscovery(int interval) {}
            public void stopDiscovery() {}
        };
        Inet4Address[] ipv4 = {};
        Inet6Address[] ipv6 = {(Inet6Address) InetAddress.getByName("fd00::4")};
        ExecutorService workers = Executors.newFixedThreadPool(4);
        CountDownLatch start = new CountDownLatch(1);
        List<Future<Void>> completed = new ArrayList<>();
        try {
            for (int index = 0; index < 4; index++) {
                completed.add(workers.submit(() -> {
                    start.await();
                    for (int host = 0; host < 32; host++) {
                        agent.reportNewComputer("host-" + host, 48989, ipv4, ipv6);
                        agent.getComputerSet();
                    }
                    return null;
                }));
            }
            start.countDown();
            for (Future<Void> worker : completed) worker.get(10, TimeUnit.SECONDS);
            assertEquals(32, notices.get());
            assertEquals(32, agent.getComputerSet().size());
        } finally {
            workers.shutdownNow();
        }
    }
}
