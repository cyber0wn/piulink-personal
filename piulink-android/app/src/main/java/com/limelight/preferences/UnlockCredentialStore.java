package com.limelight.preferences;

import android.content.Context;
import android.content.SharedPreferences;
import android.os.Build;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;

import java.nio.charset.StandardCharsets;
import java.security.KeyStore;
import java.security.cert.X509Certificate;

import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

public final class UnlockCredentialStore {
    private static final String PREFS = "piulink_unlock_creds";
    private static final String KEY_ALIAS = "piulink_unlock_cred_v1";
    private static final String ANDROID_KEYSTORE = "AndroidKeyStore";
    private static final String TRANSFORMATION = "AES/GCM/NoPadding";
    private static final int IV_BYTES = 12;
    private static final int TAG_BITS = 128;
    private static final int MAX_CHARS = 128;

    private UnlockCredentialStore() {}

    public static boolean isValidCredential(String credential) {
        return credential != null
                && !credential.isEmpty()
                && credential.length() <= MAX_CHARS
                && credential.indexOf('\0') < 0;
    }

    public static boolean has(Context context, String uuid, X509Certificate serverCert) {
        return load(context, uuid, serverCert) != null;
    }

    public static synchronized boolean save(Context context, String uuid, X509Certificate serverCert, String credential) {
        if (context == null || uuid == null || uuid.isEmpty() || serverCert == null || !isValidCredential(credential)) {
            return false;
        }
        try {
            SecretKey key = getOrCreateKey();
            Cipher cipher = Cipher.getInstance(TRANSFORMATION);
            cipher.init(Cipher.ENCRYPT_MODE, key);
            bindHost(cipher, uuid, serverCert);
            byte[] iv = cipher.getIV();
            if (iv == null || iv.length != IV_BYTES) {
                return false;
            }
            byte[] ciphertext = cipher.doFinal(credential.getBytes(StandardCharsets.UTF_8));
            byte[] combined = new byte[iv.length + ciphertext.length];
            System.arraycopy(iv, 0, combined, 0, iv.length);
            System.arraycopy(ciphertext, 0, combined, iv.length, ciphertext.length);
            String encoded = Base64.encodeToString(combined, Base64.NO_WRAP);
            SharedPreferences prefs = context.getApplicationContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE);
            prefs.edit().remove(key(uuid)).putString(boundKey(uuid), encoded).apply();
            return true;
        } catch (Exception ignored) {
            return false;
        }
    }

    public static synchronized String load(Context context, String uuid, X509Certificate serverCert) {
        if (context == null || uuid == null || uuid.isEmpty() || serverCert == null) {
            return null;
        }
        SharedPreferences prefs = context.getApplicationContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        String encoded = prefs.getString(boundKey(uuid), null);
        if (encoded == null || encoded.isEmpty()) {
            return null;
        }
        try {
            byte[] combined = Base64.decode(encoded, Base64.NO_WRAP);
            if (combined.length <= IV_BYTES) {
                return null;
            }
            SecretKey key = getExistingKey();
            if (key == null) {
                return null;
            }
            Cipher cipher = Cipher.getInstance(TRANSFORMATION);
            GCMParameterSpec spec = new GCMParameterSpec(TAG_BITS, combined, 0, IV_BYTES);
            cipher.init(Cipher.DECRYPT_MODE, key, spec);
            bindHost(cipher, uuid, serverCert);
            byte[] plain = cipher.doFinal(combined, IV_BYTES, combined.length - IV_BYTES);
            String value = new String(plain, StandardCharsets.UTF_8);
            java.util.Arrays.fill(plain, (byte) 0);
            return isValidCredential(value) ? value : null;
        } catch (Exception ignored) {
            return null;
        }
    }

    public static synchronized void clear(Context context, String uuid) {
        if (context == null || uuid == null || uuid.isEmpty()) {
            return;
        }
        SharedPreferences prefs = context.getApplicationContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        prefs.edit().remove(key(uuid)).remove(boundKey(uuid)).apply();
    }

    private static String key(String uuid) {
        return uuid.toLowerCase(java.util.Locale.ROOT);
    }

    private static String boundKey(String uuid) {
        return "paired-v2:" + key(uuid);
    }

    static void bindHost(Cipher cipher, String uuid, X509Certificate serverCert)
            throws java.security.cert.CertificateEncodingException {
        cipher.updateAAD(key(uuid).getBytes(StandardCharsets.UTF_8));
        cipher.updateAAD(serverCert.getEncoded());
    }

    private static SecretKey getExistingKey() throws Exception {
        KeyStore ks = KeyStore.getInstance(ANDROID_KEYSTORE);
        ks.load(null);
        KeyStore.Entry entry = ks.getEntry(KEY_ALIAS, null);
        if (entry instanceof KeyStore.SecretKeyEntry) {
            return ((KeyStore.SecretKeyEntry) entry).getSecretKey();
        }
        return null;
    }

    private static SecretKey getOrCreateKey() throws Exception {
        SecretKey existing = getExistingKey();
        if (existing != null) {
            return existing;
        }
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) {
            throw new IllegalStateException("AndroidKeyStore AES requires API 23+");
        }
        KeyGenerator keyGenerator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE);
        keyGenerator.init(new KeyGenParameterSpec.Builder(
                KEY_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build());
        return keyGenerator.generateKey();
    }
}
