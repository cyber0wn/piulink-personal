package com.limelight.computers;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNull;

import java.io.FileNotFoundException;
import java.io.IOException;
import java.net.SocketTimeoutException;
import javax.net.ssl.SSLHandshakeException;
import org.junit.Test;

public class HostInviteTransportTest {
    @Test public void presentationLinkUsesTheBrowserRouteOnly() {
        String fragment = "a".repeat(64) + "." + "b".repeat(64) + ".present";
        String link = "https://self.example:9443/piulink/web#" + fragment;
        assertEquals(9443, HostInvite.parsePresentation(link).getPort());
        assertNull(HostInvite.parsePresentation(link.replace("https:", "http:")));
        assertNull(HostInvite.parsePresentation(link.replace("self.example", "user@self.example")));
        assertNull(HostInvite.parsePresentation(link.replace("/web#", "/web?mode=1#")));
        assertNull(HostInvite.parseUri(link));
    }

    @Test public void customServiceComesFromTheInviteOrigin() {
        String fragment = "/piulink/join#" + new String(new char[64]).replace('\0','a') +
                ".12345678-1234-1234-1234-123456789abc";
        assertEquals("https://self.example:9443/piulink/",
                HostInvite.parse("https://self.example:9443" + fragment).serviceBase);
        assertNull(HostInvite.parseUri("https://user@self.example" + fragment));
        assertNull(HostInvite.parseUri("http://self.example" + fragment));
    }
    @Test public void deviceLinkPreservesIndependentHostAndAdmissionCredentials() {
        String room = new String(new char[64]).replace((char)0, 'a');
        String pin = new String(new char[64]).replace((char)0, 'B');
        String secret = new String(new char[64]).replace((char)0, 'C');
        String base = "https://self.example:9443/piulink/join#" + room +
                ".12345678-1234-1234-1234-123456789abc." + pin + "." + secret + ".";
        HostInvite invite = HostInvite.parse(base + "192.168.1.8~fd7a:115c:a1e0::123");
        assertEquals(room, invite.room);
        assertEquals(pin, invite.hostKey);
        assertEquals(secret, invite.accessSecret);
        assertEquals(0xcc, invite.invitationSecret()[0] & 255);
        assertEquals("192.168.1.8~fd7a:115c:a1e0::123", invite.hints);
        assertTrue(HostInvite.requiresDeviceAccess(HostInvite.parseUri(base)));
        assertNull(HostInvite.parseUri(base + "name.example"));
        assertNull(HostInvite.parseUri(base.replace(pin, "BAD")));
    }

    @Test public void onlyTemporaryFailuresQualifyForRetryOrPairedLanRecovery() {
        assertTrue(HostInvite.isTransient(new IOException("read failed", new SocketTimeoutException())));
        assertTrue(HostInvite.isTransient(new HostInvite.ServiceUnavailable(503)));
        assertFalse(HostInvite.isTransient(new FileNotFoundException("Host offline")));
        assertFalse(HostInvite.isTransient(new IOException("Wrong Host identity")));
        assertFalse(HostInvite.isTransient(new SSLHandshakeException("Invalid certificate")));
    }

    @Test public void cancelStopsFurtherNetworkAttempts() {
        Thread.currentThread().interrupt();
        try { assertFalse(HostInvite.isTransient(new SocketTimeoutException())); }
        finally { Thread.interrupted(); }
    }
}
