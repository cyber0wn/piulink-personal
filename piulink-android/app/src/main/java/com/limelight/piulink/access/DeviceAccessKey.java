package com.limelight.piulink.access;

import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.KeyPairGenerator;
import java.security.KeyStore;
import java.security.PrivateKey;
import java.security.Signature;
import java.security.spec.ECGenParameterSpec;
import java.util.regex.Pattern;

/** Device access proofs are separate from the streaming certificate and its private key. */
public final class DeviceAccessKey {
    private static final String PROVIDER = "AndroidKeyStore";
    private static final String ALIAS = "piulink-device-access-v1";
    private static final Pattern HEX_256 = Pattern.compile("[0-9A-F]{64}");

    private final PrivateKey privateKey;
    private final byte[] publicKey;

    private DeviceAccessKey(KeyStore.PrivateKeyEntry entry) throws GeneralSecurityException {
        privateKey = entry.getPrivateKey();
        publicKey = entry.getCertificate().getPublicKey().getEncoded();
        if (!"EC".equals(privateKey.getAlgorithm()) || privateKey.getEncoded() != null || publicKey.length != 91) {
            throw new GeneralSecurityException("A protected P-256 device key is required");
        }
    }

    public static synchronized DeviceAccessKey openOrCreate(android.content.Context context) throws GeneralSecurityException, IOException {
        KeyStore store = KeyStore.getInstance(PROVIDER);
        store.load(null);

        if (!store.containsAlias(ALIAS)) {
            if (android.os.Build.VERSION.SDK_INT >= 23) {
                KeyPairGenerator generator = KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, PROVIDER);
                generator.initialize(new KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_SIGN)
                        .setAlgorithmParameterSpec(new ECGenParameterSpec("secp256r1"))
                        .setDigests(KeyProperties.DIGEST_SHA256)
                        .build());
                generator.generateKeyPair();
            } else {
                // Lollipop registers a single generic keystore generator under the RSA service.
                // KeyPairGeneratorSpec chooses the actual algorithm sent to the keystore service.
                KeyPairGenerator generator = KeyPairGenerator.getInstance("RSA", PROVIDER);
                java.util.Calendar end = java.util.Calendar.getInstance();
                end.add(java.util.Calendar.YEAR, 30);
                generator.initialize(new android.security.KeyPairGeneratorSpec.Builder(context)
                        .setAlias(ALIAS).setKeyType(KeyProperties.KEY_ALGORITHM_EC).setKeySize(256)
                        .setSubject(new javax.security.auth.x500.X500Principal("CN=PiuLink Device Access"))
                        .setSerialNumber(java.math.BigInteger.ONE).setStartDate(new java.util.Date(0))
                        .setEndDate(end.getTime()).build());
                generator.generateKeyPair();
            }
        }

        KeyStore.Entry entry = store.getEntry(ALIAS, null);
        if (!(entry instanceof KeyStore.PrivateKeyEntry)) {
            throw new GeneralSecurityException("Device identity could not be loaded");
        }
        return new DeviceAccessKey((KeyStore.PrivateKeyEntry) entry);
    }

    public byte[] getPublicKey() {
        return publicKey.clone();
    }

    public byte[] signChallenge(String hostKey, String nonce, String streamingCertificate)
            throws GeneralSecurityException {
        if (!isFingerprint(hostKey) || !isFingerprint(nonce) || !isFingerprint(streamingCertificate)) {
            throw new GeneralSecurityException("Invalid device access challenge");
        }
        Signature signer = Signature.getInstance("SHA256withECDSA");
        signer.initSign(privateKey);
        signer.update(("piulink-device-access-v1\n" + hostKey + "\n" + nonce + "\n" + streamingCertificate)
                .getBytes(StandardCharsets.US_ASCII));
        return signer.sign();
    }

    private static boolean isFingerprint(String value) {
        return value != null && HEX_256.matcher(value).matches();
    }
}
