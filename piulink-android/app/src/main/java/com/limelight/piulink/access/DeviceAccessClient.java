package com.limelight.piulink.access;

import android.os.SystemClock;
import android.util.Base64;

import com.limelight.nvstream.http.LimelightCryptoProvider;
import com.limelight.piulink.PairedSocketTls;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.net.Socket;
import java.net.SocketTimeoutException;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.cert.X509Certificate;
import java.util.Arrays;
import java.util.regex.Pattern;

import javax.net.ssl.SSLSocket;

public final class DeviceAccessClient {
    private static final int MAX_MESSAGE = 4096;
    private static final int READ_TIMEOUT_MS = 8000;
    private static final int OWNER_APPROVAL_RESPONSE_TIMEOUT_MS = 70_000;
    private static final int LEGACY_APPROVAL_CLOSE_THRESHOLD_MS = 24_000;
    private static final Pattern HEX_256 = Pattern.compile("[0-9A-F]{64}");

    public static final class Result {
        public final String status;
        public final String method;
        public final String launchPermit;

        public final X509Certificate hostCertificate;

        private Result(String status, String launchPermit, X509Certificate hostCertificate, String method) {
            this.method = method;
            this.hostCertificate = hostCertificate;
            this.status = status;
            this.launchPermit = launchPermit;
        }
    }

    private DeviceAccessClient() {}

    public static Result authorize(Socket transport, String hostKey, LimelightCryptoProvider identity,
                                   DeviceAccessKey deviceKey, String deviceName, String password,
                                   byte[] invitation) throws Exception {
        return authorize(transport, hostKey, identity, deviceKey, deviceName, password, invitation, false, false);
    }

    public static Result authorize(Socket transport, String hostKey, LimelightCryptoProvider identity,
                                   DeviceAccessKey deviceKey, String deviceName, String password,
                                   byte[] invitation, boolean askOwner, boolean directAddress) throws Exception {
        if (!isFingerprint(hostKey)) throw new IllegalArgumentException("Invalid host public key pin");

        transport.setSoTimeout(READ_TIMEOUT_MS);
        transport.getOutputStream().write(1);
        transport.getOutputStream().flush();
        try (SSLSocket tls = PairedSocketTls.handshakePinnedHost(transport, decodeHex(hostKey),
                identity.getClientCertificate(), identity.getClientPrivateKey())) {
            tls.setSoTimeout(READ_TIMEOUT_MS);
            DataInputStream input = new DataInputStream(tls.getInputStream());
            DataOutputStream output = new DataOutputStream(tls.getOutputStream());

            JSONObject challenge = read(input);
            if (challenge.isNull("nonce")) return new Result("Unavailable", null, null, "");
            String nonce = challenge.getString("nonce");
            if (!isFingerprint(nonce)) throw new IOException("Invalid device access challenge");

            byte[] digest = MessageDigest.getInstance("SHA-256").digest(identity.getClientCertificate().getEncoded());
            byte[] signature = deviceKey.signChallenge(hostKey, nonce, encodeHex(digest));
            JSONObject proof = new JSONObject();
            proof.put("key", Base64.encodeToString(deviceKey.getPublicKey(), Base64.NO_WRAP));
            proof.put("signature", Base64.encodeToString(signature, Base64.NO_WRAP));
            proof.put("name", deviceName);
            proof.put("password", password);
            if (invitation != null) proof.put("invitation", Base64.encodeToString(invitation, Base64.NO_WRAP));
            if (askOwner) proof.put("requestApproval", true);
            if (directAddress) proof.put("directAddress", true);
            write(output, proof);

            if (askOwner) tls.setSoTimeout(OWNER_APPROVAL_RESPONSE_TIMEOUT_MS);
            long waitStarted = SystemClock.elapsedRealtime();
            JSONObject reply;
            try {
                reply = read(input);
            } catch (IOException interrupted) {
                if (!askOwner) throw interrupted;
                // Older hosts close this authenticated channel when the owner prompt expires.
                // No reply also means no launch permit, including a lost connection.
                boolean expired = interrupted instanceof SocketTimeoutException ||
                        SystemClock.elapsedRealtime() - waitStarted >= LEGACY_APPROVAL_CLOSE_THRESHOLD_MS;
                return new Result(expired ? "ApprovalTimedOut" : "ApprovalInterrupted", null, null, "");
            }
            String status = reply.getString("status");
            String permit = reply.isNull("launchPermit") ? null : reply.getString("launchPermit");
            if ("Authorized".equals(status) ? !isFingerprint(permit) : permit != null) {
                throw new IOException("Invalid device access reply");
            }
            return new Result(status, permit, (X509Certificate)tls.getSession().getPeerCertificates()[0], reply.optString("method", ""));
        }
    }

    private static JSONObject read(DataInputStream input) throws IOException, JSONException {
        int length = input.readInt();
        if (length < 1 || length > MAX_MESSAGE) throw new IOException("Invalid device access message length");
        byte[] data = new byte[length];
        try {
            input.readFully(data);
            return new JSONObject(new String(data, StandardCharsets.UTF_8));
        } finally {
            Arrays.fill(data, (byte) 0);
        }
    }

    private static void write(DataOutputStream output, JSONObject message) throws IOException {
        byte[] data = message.toString().getBytes(StandardCharsets.UTF_8);
        try {
            if (data.length > MAX_MESSAGE) throw new IOException("Device access message is too large");
            output.writeInt(data.length);
            output.write(data);
            output.flush();
        } finally {
            Arrays.fill(data, (byte) 0);
        }
    }

    private static boolean isFingerprint(String value) {
        return value != null && HEX_256.matcher(value).matches();
    }

    private static byte[] decodeHex(String value) {
        byte[] raw = new byte[value.length() / 2];
        for (int index = 0; index < raw.length; index++) {
            int high = Character.digit(value.charAt(index * 2), 16);
            int low = Character.digit(value.charAt(index * 2 + 1), 16);
            raw[index] = (byte) (high * 16 + low);
        }
        return raw;
    }

    private static String encodeHex(byte[] value) {
        char[] hex = "0123456789ABCDEF".toCharArray();
        char[] output = new char[value.length * 2];
        for (int index = 0; index < value.length; index++) {
            output[index * 2] = hex[(value[index] & 0xff) >>> 4];
            output[index * 2 + 1] = hex[value[index] & 15];
        }
        return new String(output);
    }
}
