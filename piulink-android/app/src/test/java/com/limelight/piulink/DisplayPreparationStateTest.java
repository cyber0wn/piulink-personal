package com.limelight.piulink;

import org.junit.Test;
import static org.junit.Assert.*;

public class DisplayPreparationStateTest {
    @Test public void leavingThePickerCannotCancelItsHandedOffStream() {
        DisplayPreparationState.Pending<Object> pending = new DisplayPreparationState.Pending<>();
        Object picker = new Object(), game = new Object();
        DisplayPreparationState first = pending.start(picker, "same-route", "host-A");
        assertTrue(pending.handOff(picker, first));
        DisplayPreparationState next = pending.start(game, first.host, "host-B");
        assertNull(pending.cancel(picker));
        assertNotEquals(first.requestId, next.requestId);
        assertEquals("host-B", next.hostId);
        assertSame(next, pending.cancel(game));
    }

    @Test public void displayProfilesPreserveThePairedHostIdentifier() {
        for (String host : new String[]{"desk-1", "a-long-opaque-id-used-by-the-paired-workstation"}) {
            assertEquals(host, MonitorSelection.baseDisplayProfile(MonitorSelection.displayProfile(host, false)));
            assertEquals(host, MonitorSelection.baseDisplayProfile(MonitorSelection.displayProfile(host, true)));
        }
    }

    @Test public void staleCompletionCannotReleaseANewerRequestOnTheSamePage() {
        DisplayPreparationState.Pending<Object> pending = new DisplayPreparationState.Pending<>();
        Object page = new Object();
        DisplayPreparationState old = pending.start(page, "same-route", "host-A");
        assertSame(old, pending.cancel(page));
        DisplayPreparationState next = pending.start(page, old.host, "host-B");
        assertFalse(pending.handOff(page, old));
        assertTrue(pending.handOff(page, next));
        assertNull(pending.cancel(page));
    }
}
