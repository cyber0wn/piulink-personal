package com.limelight.binding.crypto;

import android.content.Context;
import android.util.AtomicFile;
import android.util.Base64;

import com.limelight.LimeLog;
import com.limelight.nvstream.http.LimelightCryptoProvider;

import java.io.ByteArrayInputStream;
import java.io.File;
import java.io.FileNotFoundException;
import java.io.FileOutputStream;
import java.io.IOException;
import java.security.GeneralSecurityException;
import java.security.KeyFactory;
import java.security.PrivateKey;
import java.security.cert.CertificateFactory;
import java.security.cert.X509Certificate;
import java.security.interfaces.RSAPrivateKey;
import java.security.interfaces.RSAPublicKey;
import java.security.spec.PKCS8EncodedKeySpec;
import java.text.SimpleDateFormat;
import java.util.Arrays;
import java.util.Calendar;
import java.util.Locale;
import java.util.TimeZone;

public class AndroidCryptoProvider implements LimelightCryptoProvider {
    private static final Object globalCryptoLock = new Object();

    private final AtomicFile certFile;
    private final AtomicFile keyFile;
    private Identity identity;

    private static final class Identity {
        final X509Certificate certificate;
        final PrivateKey privateKey;
        final byte[] certificatePem;

        Identity(X509Certificate certificate, PrivateKey privateKey, byte[] certificatePem) {
            this.certificate = certificate;
            this.privateKey = privateKey;
            this.certificatePem = certificatePem;
        }
    }

    public AndroidCryptoProvider(Context context) {
        this(context.getFilesDir());
    }

    AndroidCryptoProvider(File filesDirectory) {
        certFile = new AtomicFile(new File(filesDirectory, "client.crt"));
        keyFile = new AtomicFile(new File(filesDirectory, "client.key"));
    }

    private static Identity decode(byte[] pem, byte[] pkcs8) throws GeneralSecurityException {
        X509Certificate certificate = (X509Certificate) CertificateFactory.getInstance("X.509")
                .generateCertificate(new ByteArrayInputStream(pem));
        PrivateKey key = KeyFactory.getInstance("RSA").generatePrivate(new PKCS8EncodedKeySpec(pkcs8));
        if (!(certificate.getPublicKey() instanceof RSAPublicKey publicKey)
                || !(key instanceof RSAPrivateKey privateKey)
                || !publicKey.getModulus().equals(privateKey.getModulus())) {
            throw new GeneralSecurityException("Client certificate and private key do not match");
        }
        return new Identity(certificate, key, pem);
    }

    private static byte[] readIfPresent(AtomicFile file) throws IOException {
        try {
            return file.readFully();
        } catch (FileNotFoundException missing) {
            if (file.getBaseFile().exists()) throw missing;
            return null;
        }
    }

    private Identity loadIdentity() throws IOException {
        byte[] pem = readIfPresent(certFile);
        if (pem == null) return null;
        byte[] key = readIfPresent(keyFile);
        if (key == null) return null;
        try {
            return decode(pem, key);
        } catch (GeneralSecurityException invalid) {
            LimeLog.warning("Stored GameStream client identity is invalid");
            return null;
        } finally {
            Arrays.fill(key, (byte) 0);
        }
    }

    private static void writeFile(AtomicFile file, byte[] bytes) throws IOException {
        FileOutputStream output = file.startWrite();
        try {
            output.write(bytes);
            output.getFD().sync();
        } catch (IOException error) {
            file.failWrite(output);
            throw error;
        }
        file.finishWrite(output);
        if (!file.getBaseFile().isFile()) throw new IOException("Client identity was not saved");
    }

    private Identity generateIdentity() throws GeneralSecurityException, IOException {
        System.loadLibrary("moonlight-core");
        TimeZone utc = TimeZone.getTimeZone("UTC");
        SimpleDateFormat format = new SimpleDateFormat("yyyyMMddHHmmss'Z'", Locale.ROOT);
        format.setTimeZone(utc);
        Calendar validity = Calendar.getInstance(utc);
        String notBefore = format.format(validity.getTime());
        validity.add(Calendar.YEAR, 20);
        byte[][] encoded = nativeGenerateIdentity(notBefore, format.format(validity.getTime()));
        if (encoded == null || encoded.length != 2 || encoded[0] == null || encoded[1] == null) {
            throw new GeneralSecurityException("Unable to generate GameStream client identity");
        }
        try {
            Identity generated = decode(encoded[0], encoded[1]);
            generated.certificate.verify(generated.certificate.getPublicKey());
            // Save the key first. The certificate becomes visible only after the key was written.
            writeFile(keyFile, encoded[1]);
            writeFile(certFile, encoded[0]);
            LimeLog.info("Generated and saved a GameStream client identity");
            return generated;
        } finally {
            Arrays.fill(encoded[1], (byte) 0);
        }
    }

    private Identity clientIdentity() {
        synchronized (globalCryptoLock) {
            if (identity == null) {
                try {
                    identity = loadIdentity();
                    if (identity == null) identity = generateIdentity();
                } catch (GeneralSecurityException | IOException error) {
                    throw new IllegalStateException("Unable to load GameStream client identity", error);
                }
            }
            return identity;
        }
    }

    @Override
    public X509Certificate getClientCertificate() {
        return clientIdentity().certificate;
    }

    @Override
    public PrivateKey getClientPrivateKey() {
        return clientIdentity().privateKey;
    }

    @Override
    public byte[] getPemEncodedClientCertificate() {
        return clientIdentity().certificatePem;
    }

    @Override
    public String encodeBase64String(byte[] data) {
        return Base64.encodeToString(data, Base64.NO_WRAP);
    }

    private static native byte[][] nativeGenerateIdentity(String notBefore, String notAfter);
}
