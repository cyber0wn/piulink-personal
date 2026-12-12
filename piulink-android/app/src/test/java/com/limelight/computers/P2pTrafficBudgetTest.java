package com.limelight.computers;

import org.junit.Test;
import static org.junit.Assert.*;

public class P2pTrafficBudgetTest {
    @Test public void trafficLimitSurvivesSwitchingNetworksUntilTheRollingWindowExpires() {
        P2pTrafficBudget budget = new P2pTrafficBudget();
        assertTrue(budget.sample(0, 1000, false));
        assertTrue(budget.sample(2000, 12_001_000, true));
        assertFalse(budget.isExhausted());
        assertFalse(budget.sample(4000, 20_001_000, true));
        assertTrue(budget.isExhausted());
        assertTrue(budget.sample(6000, 20_001_000, false));
        assertTrue(budget.sample(8000, 820_001_000, false));
        assertFalse(budget.sample(10_000, 820_001_000, true));
        assertFalse(budget.sample(3_600_000, 820_001_000, true));
        assertTrue(budget.sample(3_660_000, 820_001_000, true));
    }

    @Test public void unavailableOrResetCountersPauseNonWifiMaintenance() {
        P2pTrafficBudget budget = new P2pTrafficBudget();
        assertFalse(budget.sample(0, -1, true));
        assertFalse(budget.isExhausted());
        assertTrue(budget.sample(2000, 400, true));
        assertFalse(budget.sample(4000, 1, true));
        assertFalse(budget.isExhausted());
        assertTrue(budget.sample(6000, -1, false));
    }

    @Test public void anHourOfIdleKeepaliveSamplesStaysBelowTheCutoff() {
        P2pTrafficBudget budget = new P2pTrafficBudget();
        assertTrue(budget.sample(0, 0, true));
        for (int second = 10; second <= 3600; second += 10)
            assertTrue(budget.sample(second * 1000L, second / 10 * 400L, true));
    }
}
