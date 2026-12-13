package com.limelight.computers;

import android.system.Os;
import android.system.OsConstants;
import com.limelight.nvstream.http.ComputerDetails.AddressTuple;
import com.limelight.nvstream.http.NvHTTP;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;
import java.io.ByteArrayOutputStream;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.InetAddress;
import java.net.URI;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

public final class HostInvite {
    static final String BASE = "https://atipiu.org:8443/piulink/";
    private static final Pattern DEVICE_ID_PATTERN = Pattern.compile("^[1-9][0-9]{8}$");
    private static final Pattern FRAGMENT = Pattern.compile("([a-f0-9]{64})\\.([a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12})");
    private static final Pattern ACCESS = Pattern.compile("\\.([A-F0-9]{64})\\.([A-F0-9]{64})\\.([0-9a-fA-F:.~\\[\\]]{0,192})");
    final String room, uuid, serviceBase;
    final String hostKey, accessSecret, hints;
    private HostInvite(URI uri, Matcher match) {
        String scheme = uri.getScheme() != null ? uri.getScheme().toLowerCase(java.util.Locale.US) : "http";
        serviceBase = scheme + "://" + uri.getRawAuthority() + "/piulink/";
        room = match.group(1); uuid = match.group(2);
        Matcher access = ACCESS.matcher(uri.getRawFragment().substring(match.end()));
        if (access.matches()) {
            hostKey = access.group(1); accessSecret = access.group(2); hints = access.group(3);
        } else {
            hostKey = null; accessSecret = null; hints = null;
        }
    }

    public static boolean isInviteScheme(URI uri) {
        return uri != null && ("https".equalsIgnoreCase(uri.getScheme()) || "http".equalsIgnoreCase(uri.getScheme()));
    }

    public static URI parseUri(String text) {
        if (text == null) return null;
        try {
            URI uri = URI.create(text);
            if (!isInviteScheme(uri) || uri.getHost() == null || uri.getUserInfo() != null ||
                    uri.getRawQuery() != null || !"/piulink/join".equals(uri.getRawPath()) ||
                    uri.getRawFragment() == null) return null;
            String fragment = uri.getRawFragment();
            Matcher legacy = FRAGMENT.matcher(fragment);
            if (!legacy.lookingAt() || (legacy.end() != fragment.length() &&
                    !ACCESS.matcher(fragment.substring(legacy.end())).matches())) return null;
            return uri;
        } catch (IllegalArgumentException ignored) { return null; }
    }

    public static String deviceId(String text) { return parse(text).uuid; }

    /**
     * 规范化用户输入的 9 位设备 ID（移除空格和短横线并校验首位非 0）
     * 参数：raw - 原始输入文本
     * 返回：9 位纯数字设备 ID，不合法时返回 null
     */
    public static String normalizeDeviceId(String raw) {
        if (raw == null) return null;
        String cleaned = raw.trim().replace(" ", "").replace("-", "");
        return DEVICE_ID_PATTERN.matcher(cleaned).matches() ? cleaned : null;
    }

    /**
     * 计算指定设备 ID 与密码模式（fixed / temp）的 SHA-256 摘要，避免明文密码上云
     * 参数：deviceId - 9 位设备 ID；mode - "fixed" 或 "temp"；password - 明文密码
     * 返回：64 位小写十六进制 SHA-256 字符串
     */
    public static String computePasswordVerifier(String deviceId, String mode, String password) {
        try {
            java.security.MessageDigest digest = java.security.MessageDigest.getInstance("SHA-256");
            byte[] hash = digest.digest(("piulink-pwd-v1\n" + deviceId + "\n" + mode + "\n" + password)
                    .getBytes(StandardCharsets.UTF_8));
            StringBuilder hex = new StringBuilder(64);
            for (byte b : hash) {
                hex.append(String.format(java.util.Locale.US, "%02x", b & 0xff));
            }
            return hex.toString();
        } catch (java.security.NoSuchAlgorithmException e) {
            throw new IllegalStateException("SHA-256 unavailable", e);
        }
    }

    /**
     * 规范化自建信令服务基础 URL（确保以 /piulink/ 结尾）
     * 参数：raw - 用户配置的服务器地址
     * 返回：规范化后的服务基础地址
     */
    public static String normalizeServiceBase(String raw) {
        if (raw == null || raw.trim().isEmpty()) return BASE;
        String trimmed = raw.trim();
        if (!trimmed.startsWith("https://") && !trimmed.startsWith("http://")) {
            // 纯 IP 或 IP:端口默认使用 http://，无需 SSL 证书
            trimmed = "http://" + trimmed;
        }
        while (trimmed.endsWith("/")) {
            trimmed = trimmed.substring(0, trimmed.length() - 1);
        }
        return trimmed.endsWith("/piulink") ? trimmed + "/" : trimmed + "/piulink/";
    }

    /**
     * 使用 9 位设备 ID 与双模式密码向自建信令服务解析目标 Host，并转换为标准连接 URI
     * 参数：serviceBase - 自建服务基础 URL；rawDeviceId - 9 位设备 ID；password - 固定或临时密码
     * 返回：可用于后续直连/打洞/云端中继的标准邀请 URI
     */
    public static URI resolveByDeviceId(String serviceBase, String rawDeviceId, String password) throws IOException {
        // 1. 校验 9 位设备 ID 与密码
        String id = normalizeDeviceId(rawDeviceId);
        if (id == null) throw new IllegalArgumentException("请输入 9 位数字设备 ID");
        String pwd = password == null ? "" : password.trim();
        if (pwd.isEmpty()) throw new IllegalArgumentException("请输入连接密码");

        // 2. 构造仅含 SHA-256 摘要的解析请求体
        String base = normalizeServiceBase(serviceBase);
        JSONObject payload = new JSONObject();
        try {
            payload.put("deviceId", id);
            payload.put("fixedVerifier", computePasswordVerifier(id, "fixed", pwd));
            payload.put("tempVerifier", computePasswordVerifier(id, "temp", pwd));
        } catch (JSONException e) {
            throw new IOException("构造设备解析请求失败", e);
        }

        // 3. 发起 HTTP POST /piulink/v1/device/resolve 并按状态码返回结果
        HttpURLConnection conn = (HttpURLConnection) new URL(base + "v1/device/resolve").openConnection();
        conn.setConnectTimeout(8000);
        conn.setReadTimeout(8000);
        conn.setRequestMethod("POST");
        conn.setDoOutput(true);
        conn.setRequestProperty("Content-Type", "application/json; charset=utf-8");
        try {
            byte[] body = payload.toString().getBytes(StandardCharsets.UTF_8);
            conn.getOutputStream().write(body);
            int code = conn.getResponseCode();
            if (code == 401) throw new IOException("连接密码错误");
            if (code == 404) throw new IOException("目标设备未在线或设备 ID 不存在");
            if (code == 429) throw new IOException("密码错误次数过多，请稍后再试");
            if (code != 200) throw new ServiceUnavailable(code);

            // 4. 读取 room 与 hostId 并拼装标准邀请 URI 以无缝复用现有隧道链路
            try (InputStream in = conn.getInputStream()) {
                ByteArrayOutputStream buf = new ByteArrayOutputStream();
                byte[] chunk = new byte[1024];
                int n;
                while ((n = in.read(chunk)) > 0) buf.write(chunk, 0, n);
                JSONObject reply = new JSONObject(buf.toString(StandardCharsets.UTF_8.name()));
                String room = reply.getString("room");
                String hostId = reply.getString("hostId");
                return URI.create(base + "join#" + room + "." + hostId);
            }
        } catch (JSONException e) {
            throw new IOException("服务端返回格式无效", e);
        } finally {
            conn.disconnect();
        }
    }

    static HostInvite parse(String text) {
        URI uri = parseUri(text);
        if (uri == null) throw new IllegalArgumentException("Invalid Host invitation");
        Matcher match = FRAGMENT.matcher(uri.getRawFragment());
        if (!match.lookingAt()) throw new IllegalArgumentException("Invalid Host invitation");
        return new HostInvite(uri, match);
    }

    static final class ServiceUnavailable extends IOException {
        ServiceUnavailable(int status) { super("Invitation service returned HTTP " + status); }
    }

    static boolean isTransient(IOException failure) {
        if (Thread.currentThread().isInterrupted()) return false;
        for (Throwable cause = failure; cause != null; cause = cause.getCause()) {
            if (cause instanceof javax.net.ssl.SSLException) return false;
            if (cause instanceof ServiceUnavailable || cause instanceof java.io.InterruptedIOException || cause instanceof java.io.EOFException ||
                    cause instanceof java.net.SocketException || cause instanceof java.net.UnknownHostException) return true;
        }
        return false;
    }

    public static boolean requiresDeviceAccess(URI uri) {
        return isInviteScheme(uri) && uri.getRawFragment() != null &&
                uri.getRawFragment().length() > 101;
    }

    public static URI parsePresentation(String text) {
        if (text.length() > 2048) return null;
        try {
            URI uri = URI.create(text);
            String fragment = uri.getRawFragment();
            return "https".equalsIgnoreCase(uri.getScheme()) && uri.getHost() != null && uri.getRawUserInfo() == null &&
                    "/piulink/web".equals(uri.getRawPath()) && uri.getRawQuery() == null && fragment != null &&
                    fragment.matches("[0-9a-f]{64}\\.[0-9a-f]{64}\\.present") ? uri : null;
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    byte[] invitationSecret() {
        if (accessSecret == null) return null;
        byte[] secret = new byte[32];
        for (int index = 0; index < secret.length; index++) {
            secret[index] = (byte)(Character.digit(accessSecret.charAt(index * 2), 16) * 16 +
                    Character.digit(accessSecret.charAt(index * 2 + 1), 16));
        }
        return secret;
    }

    List<AddressTuple> localHints() {
        return localHints(NvHTTP.DEFAULT_HTTP_PORT);
    }

    List<AddressTuple> localHints(int defaultPort) {
        List<AddressTuple> result = new ArrayList<>();
        if (hints == null || hints.isEmpty()) return result;
        String[] addresses = hints.split("~", -1);
        if (addresses.length > 4) return result;
        for (String rawHint : addresses) {
            if (rawHint == null || rawHint.isEmpty() || rawHint.contains("%")) continue;
            String host = rawHint;
            int hintPort = 0;
            if (rawHint.startsWith("[")) {
                int close = rawHint.indexOf(']');
                if (close <= 1) continue;
                host = rawHint.substring(1, close);
                if (close + 1 < rawHint.length()) {
                    if (rawHint.charAt(close + 1) != ':') continue;
                    String portPart = rawHint.substring(close + 2);
                    if (!portPart.matches("\\d{4,5}")) continue;
                    int parsed = Integer.parseInt(portPart);
                    if (parsed < 1024 || parsed > 65514) continue;
                    hintPort = parsed;
                }
            } else {
                int firstColon = rawHint.indexOf(':');
                int lastColon = rawHint.lastIndexOf(':');
                if (firstColon > 0 && firstColon == lastColon) {
                    host = rawHint.substring(0, firstColon);
                    String portPart = rawHint.substring(firstColon + 1);
                    if (!portPart.matches("\\d{4,5}")) continue;
                    int parsed = Integer.parseInt(portPart);
                    if (parsed < 1024 || parsed > 65514) continue;
                    hintPort = parsed;
                }
            }
            InetAddress ip = Os.inet_pton(host.contains(":") ? OsConstants.AF_INET6 : OsConstants.AF_INET, host);
            if (ip == null) continue;
            byte[] bytes = ip.getAddress();
            boolean tailnet = bytes.length == 4 && (bytes[0] & 255) == 100 && (bytes[1] & 255) >= 64 && (bytes[1] & 255) <= 127;
            boolean local = ip.isSiteLocalAddress() || tailnet || (bytes.length == 16 && (bytes[0] & 254) == 252);
            if (local) result.add(new AddressTuple(ip.getHostAddress(), hintPort > 0 ? hintPort : defaultPort));
        }
        return result;
    }

    List<AddressTuple> resolve() throws IOException {
        return resolve(NvHTTP.DEFAULT_HTTP_PORT);
    }

    List<AddressTuple> resolve(int defaultPort) throws IOException {
        HttpURLConnection connection = (HttpURLConnection)new URL(serviceBase + "v1/resolve").openConnection();
        try {
            connection.setInstanceFollowRedirects(false);
            connection.setUseCaches(false);
            connection.setConnectTimeout(4000);
            connection.setReadTimeout(4000);
            connection.setRequestMethod("POST");
            connection.setRequestProperty("Authorization", "Bearer " + room);
            connection.setFixedLengthStreamingMode(0);
            connection.setDoOutput(true);
            connection.getOutputStream().close();
            int status = connection.getResponseCode();
            if (status == 404) throw new FileNotFoundException("Host offline");
            if (status >= 502 && status <= 504) throw new ServiceUnavailable(status);
            if (status != 200) throw new IOException("Directory unavailable");
            ByteArrayOutputStream body = new ByteArrayOutputStream();
            try (InputStream input = connection.getInputStream()) {
                byte[] buf = new byte[512];
                int size;
                while ((size = input.read(buf)) != -1) {
                    if (body.size() + size > 4096) throw new IOException("Invalid response");
                    body.write(buf, 0, size);
                }
            }
            JSONObject data = new JSONObject(body.toString(StandardCharsets.UTF_8.name()));
            if (!uuid.equalsIgnoreCase(data.getString("hostId"))) throw new IOException("Wrong Host identity");
            JSONArray ips = data.getJSONArray("addresses");
            if (ips.length() > 13) throw new IOException("Invalid addresses");
            List<AddressTuple> result = new ArrayList<>();
            for (int i = 0; i < ips.length(); i++) {
                String value = ips.getString(i);
                InetAddress ip = Os.inet_pton(value.contains(":") ? OsConstants.AF_INET6 : OsConstants.AF_INET, value);
                if (ip != null && !ip.isLoopbackAddress() && !ip.isMulticastAddress() &&
                        !ip.isLinkLocalAddress() && !ip.isAnyLocalAddress())
                    result.add(new AddressTuple(ip.getHostAddress(), defaultPort));
            }
            return result;
        } catch (JSONException invalid) {
            throw new IOException("Invalid directory response", invalid);
        } finally {
            connection.disconnect();
        }
    }
}
