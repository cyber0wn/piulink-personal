package com.limelight.binding.crypto;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

import android.content.Context;

import androidx.test.ext.junit.runners.AndroidJUnit4;
import androidx.test.platform.app.InstrumentationRegistry;

import com.limelight.preferences.UnlockCredentialStore;

import org.junit.Test;
import org.junit.runner.RunWith;

import java.io.File;
import java.nio.charset.StandardCharsets;
import android.util.AtomicFile;
import java.security.Signature;
import java.util.UUID;
import java.security.cert.X509Certificate;
import java.security.interfaces.RSAPublicKey;

@RunWith(AndroidJUnit4.class)
public class AndroidCryptoProviderDeviceTest {
    private static File temporaryDirectory(Context context) {
        File directory = new File(context.getCacheDir(), "identity-test-" + UUID.randomUUID());
        assertTrue(directory.mkdir());
        return directory;
    }

    private static void deleteIfPresent(File file) {
        assertTrue(!file.exists() || file.delete());
    }

    private X509Certificate temporaryCertificate(Context context) throws Exception {
        File dir = temporaryDirectory(context);
        try {
            return new AndroidCryptoProvider(dir).getClientCertificate();
        } finally {
            deleteIfPresent(new File(dir, "client.key"));
            deleteIfPresent(new File(dir, "client.crt"));
            deleteIfPresent(dir);
        }
    }

    @Test public void deviceAccessKeySignsAndReloadsTheSamePublicIdentity() throws Exception {
        Context context = InstrumentationRegistry.getInstrumentation().getTargetContext();
        com.limelight.piulink.access.DeviceAccessKey first =
                com.limelight.piulink.access.DeviceAccessKey.openOrCreate(context);
        com.limelight.piulink.access.DeviceAccessKey second =
                com.limelight.piulink.access.DeviceAccessKey.openOrCreate(context);
        assertArrayEquals(first.getPublicKey(), second.getPublicKey());
        String value = "0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF";
        byte[] signature = first.signChallenge(value, value, value);
        Signature verifier = Signature.getInstance("SHA256withECDSA");
        verifier.initVerify(java.security.KeyFactory.getInstance("EC").generatePublic(
                new java.security.spec.X509EncodedKeySpec(second.getPublicKey())));
        verifier.update(("piulink-device-access-v1\n" + value + "\n" + value + "\n" + value)
                .getBytes(StandardCharsets.US_ASCII));
        assertTrue(verifier.verify(signature));
    }

    @Test public void savedUnlockRequiresItsPairedCertificate() throws Exception {
        Context context = InstrumentationRegistry.getInstrumentation().getTargetContext();
        String uuid = UUID.randomUUID().toString();
        X509Certificate paired = temporaryCertificate(context);
        X509Certificate replacement = temporaryCertificate(context);
        try {
            if (android.os.Build.VERSION.SDK_INT < 23) {
                org.junit.Assert.assertFalse(UnlockCredentialStore.save(context, uuid, paired, "test-only-value"));
                org.junit.Assert.assertNull(UnlockCredentialStore.load(context, uuid, paired));
                return;
            }
            assertTrue(UnlockCredentialStore.save(context, uuid, paired, "test-only-value"));
            assertEquals("test-only-value", UnlockCredentialStore.load(context,
                    uuid.toUpperCase(java.util.Locale.ROOT), paired));
            org.junit.Assert.assertNull(UnlockCredentialStore.load(context, uuid, replacement));
            org.junit.Assert.assertNull(UnlockCredentialStore.load(context, uuid, null));
            org.junit.Assert.assertNull(UnlockCredentialStore.load(context, UUID.randomUUID().toString(), paired));
        } finally {
            UnlockCredentialStore.clear(context, uuid);
        }
    }

    @Test public void freshIdentityMatchesGameStreamAndReloadPreservesItsBytes() throws Exception {
        File dir = temporaryDirectory(InstrumentationRegistry.getInstrumentation().getTargetContext());
        File pem = new File(dir, "client.crt");
        File key = new File(dir, "client.key");
        try {
            AndroidCryptoProvider created = new AndroidCryptoProvider(dir);
            X509Certificate cert = created.getClientCertificate();
            assertEquals("CN=NVIDIA GameStream Client", cert.getSubjectX500Principal().getName());
            assertEquals(cert.getSubjectX500Principal(), cert.getIssuerX500Principal());
            assertEquals(3, cert.getVersion());
            assertEquals("1.2.840.113549.1.1.11", cert.getSigAlgOID());
            assertEquals(2048, ((RSAPublicKey) cert.getPublicKey()).getModulus().bitLength());
            assertTrue(cert.getSerialNumber().signum() > 0);
            cert.checkValidity();
            cert.verify(cert.getPublicKey());

            byte[] originalPem = new AtomicFile(pem).readFully();
            byte[] originalKey = new AtomicFile(key).readFully();
            String pemText = new String(originalPem, StandardCharsets.US_ASCII);
            assertTrue(pemText.startsWith("-----BEGIN CERTIFICATE-----\n"));
            assertTrue(pemText.endsWith("-----END CERTIFICATE-----\n"));

            AndroidCryptoProvider reopened = new AndroidCryptoProvider(dir);
            assertArrayEquals(cert.getEncoded(), reopened.getClientCertificate().getEncoded());
            assertArrayEquals(originalPem, reopened.getPemEncodedClientCertificate());
            assertArrayEquals(originalPem, new AtomicFile(pem).readFully());
            assertArrayEquals(originalKey, new AtomicFile(key).readFully());

            byte[] message = "GameStream pairing".getBytes(StandardCharsets.US_ASCII);
            Signature rsa = Signature.getInstance("SHA256withRSA");
            rsa.initSign(reopened.getClientPrivateKey());
            rsa.update(message);
            byte[] signature = rsa.sign();
            rsa.initVerify(cert.getPublicKey());
            rsa.update(message);
            assertTrue(rsa.verify(signature));
        } finally {
            deleteIfPresent(pem);
            deleteIfPresent(key);
            deleteIfPresent(dir);
        }
    }
}
