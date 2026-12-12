package com.limelight.piulink;

import android.content.Context;
import android.net.Network;

import com.limelight.utils.NetHelper;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.ConcurrentHashMap;

final class DisplayInventoryClient {
    static final class StreamActiveException extends IOException {
        final boolean recovering;
        final boolean retrySamePermit;
        StreamActiveException(boolean recovering, boolean retrySamePermit) {
            super(recovering ? "display_recovering" : "stream_active");
            this.recovering = recovering;
            this.retrySamePermit = retrySamePermit;
        }
    }
    private static final int MAX_RESPONSE_BYTES = 128 * 1024;
    private static final int PEER_CONNECT_TIMEOUT_MS = 3000;
    private static final int PEER_RETRY_DELAY_MS = 250;
    // Device IDs and capture indices are stable for a running Host. Failed preparation
    // invalidates this cache, so normal launches avoid a second control round-trip.
    private static final long INVENTORY_CACHE_MS = 30_000;
    private static final ConcurrentHashMap<String, CachedInventory> inventoryCache = new ConcurrentHashMap<>();

    private static final class CachedInventory {
        final String hostId;

        CachedInventory(String hostId) { this.hostId = hostId; }

        Inventory inventory;
        long storedAt;
        java.util.concurrent.FutureTask<Inventory> pending;
    }

    static final class Display {
        final int captureIndex;
        final String deviceId;
        String sessionOutputKey = "";
        final String name;
        final boolean primary;
        final boolean virtual;
        final int width;
        final int height;
        DesktopLayout.Bounds bounds;
        boolean managedVirtual;
        int refreshRate;
        final boolean selected;
        final int scalePercent;
        final List<Integer> scaleOptions;
        final List<Mode> modes = new ArrayList<>();
        boolean supportsExclusiveCapture = true;
        boolean activeWithoutBounds;
        boolean isActive() { return (bounds != null || activeWithoutBounds) && width > 0 && height > 0; }
        boolean isSuperScreenTarget() { return virtual && supportsExclusiveCapture; }

        Display(int captureIndex, String deviceId, String name, boolean primary,
                boolean virtual, int width, int height, boolean selected) {
            this(captureIndex, deviceId, name, primary, virtual, width, height, selected,
                    0, new ArrayList<>());
        }

        Display(int captureIndex, String deviceId, String name, boolean primary,
                boolean virtual, int width, int height, boolean selected,
                int scalePercent, List<Integer> scaleOptions) {
            this.captureIndex = captureIndex;
            this.deviceId = deviceId;
            this.name = name;
            this.primary = primary;
            this.virtual = virtual;
            this.width = width;
            this.height = height;
            this.selected = selected;
            this.scalePercent = scalePercent;
            this.scaleOptions = scaleOptions;
        }
    }

    static final class Inventory {
        final boolean exclusive;
        final List<Display> displays;
        final List<Resolution> virtualResolutions;
        final List<Integer> virtualRefreshRates;
        boolean supportsSessionDisplays;
        boolean supportsSessionOutputKeys;
        boolean supportsWindowGathering;
        boolean supportsDisplayScaling;
        String managedVirtualDisplayId = "";

        Inventory(boolean exclusive, List<Display> displays, List<Resolution> virtualResolutions,
                  List<Integer> virtualRefreshRates) {
            this.exclusive = exclusive;
            this.displays = displays;
            this.virtualResolutions = virtualResolutions;
            this.virtualRefreshRates = virtualRefreshRates;
        }
    }

    static final class Resolution {
        final int width;
        final int height;

        Resolution(int width, int height) {
            this.width = width;
            this.height = height;
        }

        String id() { return width + "x" + height; }
    }

    private DisplayInventoryClient() { }

    static final class Mode {
        final int width, height, fps;
        Mode(int width, int height, int fps) { this.width = width; this.height = height; this.fps = fps; }
        String resolution() { return width + "x" + height; }
        @Override public String toString() { return width + " × " + height + " · " + fps + " Hz"; }
    }

    static Display defaultDisplay(Inventory inventory, String saved, boolean virtualApp) {
        if (virtualApp && !inventory.managedVirtualDisplayId.isEmpty()) {
            for (Display display : inventory.displays)
                if (display.isSuperScreenTarget() && display.deviceId.equalsIgnoreCase(inventory.managedVirtualDisplayId))
                    return display;
        }
        if (!saved.isEmpty()) {
            for (Display display : inventory.displays)
                if (display.deviceId.equalsIgnoreCase(saved) && (!virtualApp || display.isSuperScreenTarget())) {
                    if (virtualApp || display.width > 0 && display.height > 0) return display;
                    if (display.virtual) return activeDesktop(inventory);
                }
            if (!virtualApp) return null;
        }
        if (virtualApp) {
            for (Display display : inventory.displays) if (display.isSuperScreenTarget()) return display;
            return null;
        }
        return activeDesktop(inventory);
    }

    static Display activeDesktop(Inventory inventory) {
        Display physical = null, primary = null, virtualDesktop = null;
        for (Display display : inventory.displays) {
            if (display.width <= 0 || display.height <= 0) continue;
            if (display.virtual) {
                if (virtualDesktop == null || display.selected) virtualDesktop = display;
            } else {
                if (display.selected) return display;
                if (display.primary) primary = display;
                if (physical == null) physical = display;
            }
        }
        return primary != null ? primary : physical != null ? physical : virtualDesktop;
    }

    static Inventory fetch(Context context, String host) throws Exception {
        return fetch(context, null, host);
    }

    static Inventory fetch(Context context, String hostUuid, String host) throws Exception {
        return fetchInventory(context, hostUuid, host, true);
    }

    static Inventory fetchCached(Context context, String host) throws Exception {
        return fetchCached(context, null, host);
    }

    static Inventory fetchCached(Context context, String hostUuid, String host) throws Exception {
        return fetchInventory(context, hostUuid, host, false);
    }

    private static Inventory fetchInventory(Context context, String hostUuid, String host, boolean refresh) throws Exception {
        if (host == null || host.trim().isEmpty()) throw new IOException("Host address is missing");
        String hostId = resolveHostId(context, hostUuid);
        CachedInventory slot = inventoryCache.compute(host, (key, existing) ->
                existing != null && java.util.Objects.equals(existing.hostId, hostId)
                        ? existing : new CachedInventory(hostId));
        java.util.concurrent.FutureTask<Inventory> read;
        synchronized (slot) {
            if (!refresh && slot.inventory != null && android.os.SystemClock.elapsedRealtime() - slot.storedAt <= INVENTORY_CACHE_MS)
                return slot.inventory;
            if (slot.pending == null) slot.pending = new java.util.concurrent.FutureTask<>(() -> {
                Inventory result;
                try { result = fetchWithNetworkFallback(context, hostId, host); }
                catch (Exception firstFailure) {
                    // A cold Tailscale route can become reachable on the second read.
                    Thread.sleep(PEER_RETRY_DELAY_MS);
                    result = fetchWithNetworkFallback(context, hostId, host);
                }
                synchronized (slot) {
                    slot.inventory = result;
                    slot.storedAt = android.os.SystemClock.elapsedRealtime();
                }
                return result;
            });
            read = slot.pending;
        }
        read.run(); // FutureTask runs the network request once, even if a launch joins prewarming.
        try { return read.get(); }
        catch (InterruptedException interrupted) { Thread.currentThread().interrupt(); throw interrupted; }
        catch (java.util.concurrent.ExecutionException wrapped) {
            if (wrapped.getCause() instanceof Exception) throw (Exception) wrapped.getCause();
            throw new IOException("Cannot read display inventory", wrapped.getCause());
        }
        finally { synchronized (slot) { if (slot.pending == read && read.isDone()) slot.pending = null; } }
    }

    static boolean lastInventoryWasLegacy(String host) {
        CachedInventory slot = host == null ? null : inventoryCache.get(host);
        if (slot == null) return false;
        synchronized (slot) { return slot.inventory != null && !slot.inventory.supportsSessionDisplays; }
    }

    static void invalidate(String host) {
        if (host != null) inventoryCache.remove(host);
    }

    private static Inventory fetchWithNetworkFallback(Context context, String hostUuid, String host) throws Exception {
        Network directNetwork = NetHelper.getBindableLocalNetworkForAddress(context, NetHelper.stripIpv6Zone(host));
        try {
            return fetchOnce(context, hostUuid, host, directNetwork);
        } catch (Exception directNetworkFailure) {
            // Xiaomi and some VPN builds expose the Wi-Fi route but reject a socket that is
            // explicitly bound to it. This mirrors the pairing/app-list fallback: only in that
            // case should the inventory request retry on Android's ordinary default route.
            if (directNetwork == null || !NetHelper.isNetworkBindingDenied(directNetworkFailure)) throw directNetworkFailure;
            NetHelper.noteDirectNetworkBindingDenied(directNetwork);
            return fetchOnce(context, hostUuid, host, null);
        }
    }

    private static Inventory fetchOnce(Context context, String hostUuid, String host, Network directNetwork) throws Exception {
        if (host == null || host.trim().isEmpty()) throw new IOException("Host address is missing");
        HttpURLConnection connection = openCompanion(context, host, "/v1/displays", directNetwork, null, hostUuid);
        connection.setRequestMethod("GET");
        connection.setConnectTimeout(PEER_CONNECT_TIMEOUT_MS);
        connection.setReadTimeout(5000);
        connection.setUseCaches(false);
        connection.setInstanceFollowRedirects(false);
        connection.setRequestProperty("Accept", "application/json");
        try {
            int status = connection.getResponseCode();
            if (status == HttpURLConnection.HTTP_FORBIDDEN) throw new IOException("Host 拒绝了设备身份，请检查配对记录。");
            if (status == HttpURLConnection.HTTP_UNAVAILABLE) throw new IOException("Host 串流服务暂不可用，请在电脑上检查引擎状态。");
            if (status != HttpURLConnection.HTTP_OK) throw new IOException("Host 请求失败（HTTP " + status + "）。");
            byte[] payload;
            try (BufferedInputStream input = new BufferedInputStream(connection.getInputStream());
                 ByteArrayOutputStream output = new ByteArrayOutputStream()) {
                byte[] buffer = new byte[4096];
                int total = 0;
                int read;
                while ((read = input.read(buffer)) != -1) {
                    total += read;
                    if (total > MAX_RESPONSE_BYTES) throw new IOException("Display response is too large");
                    output.write(buffer, 0, read);
                }
                payload = output.toByteArray();
            }

            return parseInventory(new String(payload, StandardCharsets.UTF_8));
        } finally {
            connection.disconnect();
        }
    }

    static Inventory parseInventory(String json) throws Exception {
            JSONObject root = new JSONObject(json);
            JSONArray values = root.getJSONArray("displays");
            List<Display> displays = new ArrayList<>();
            for (int i = 0; i < values.length(); i++) {
                JSONObject value = values.getJSONObject(i);
                int captureIndex = value.getInt("captureIndex");
                if (MonitorSelectionPolicy.normalize(captureIndex) < 0) continue;
                String deviceId = value.optString("deviceId", "").trim();
                String name = value.optString("name", "").trim();
                if (deviceId.isEmpty()) continue;
                if (name.isEmpty()) name = value.optString("windowsName", "").trim();
                if (name.isEmpty()) name = "Display " + (captureIndex + 1);
                List<Integer> scaleOptions = new ArrayList<>();
                JSONArray scaleValues = value.optJSONArray("scaleOptions");
                if (scaleValues != null) {
                    for (int optionIndex = 0; optionIndex < scaleValues.length(); optionIndex++) {
                        int option = scaleValues.optInt(optionIndex, 0);
                        if (isWindowsScale(option) && !scaleOptions.contains(option)) scaleOptions.add(option);
                    }
                }
                int scalePercent = value.optInt("scalePercent", 0);
                if (!isWindowsScale(scalePercent)) scalePercent = 0;
                displays.add(new Display(captureIndex, deviceId, name,
                        value.optBoolean("isPrimary"), value.optBoolean("isVirtual"),
                        value.optInt("width", 0), value.optInt("height", 0),
                        value.optBoolean("isSelected"), scalePercent, scaleOptions));
                Display display = displays.get(displays.size() - 1);
                display.sessionOutputKey = value.isNull("sessionOutputKey") ? "" : value.optString("sessionOutputKey").trim();
                display.supportsExclusiveCapture = value.optBoolean("supportsExclusiveCapture", true);
                // Earlier macOS Hosts list only active Quartz displays and omit desktop coordinates.
                display.activeWithoutBounds = value.optBoolean("isActive",
                        deviceId.startsWith("macos:") && !display.supportsExclusiveCapture && !value.has("bounds"));
                JSONObject rect = value.optJSONObject("bounds");
                if (rect != null && rect.has("x") && rect.has("y") && rect.optInt("width") > 0 && rect.optInt("height") > 0)
                    displays.get(displays.size() - 1).bounds = new DesktopLayout.Bounds(
                            rect.getInt("x"), rect.getInt("y"), rect.getInt("width"), rect.getInt("height"));
                displays.get(displays.size() - 1).refreshRate = (int) Math.round(value.optDouble("refreshRate", 0));
                JSONArray actualModes = value.optJSONArray("modes");
                if (actualModes != null) for (int index = 0; index < actualModes.length(); index++) {
                    JSONObject mode = actualModes.getJSONObject(index);
                    int w = mode.optInt("width"), h = mode.optInt("height"), fps = mode.optInt("fps");
                    if (w >= 640 && h >= 360 && fps >= 30 && fps <= 480)
                        displays.get(displays.size() - 1).modes.add(new Mode(w, h, fps));
                }
            }
            List<Resolution> virtualResolutions = new ArrayList<>();
            JSONArray modes = root.optJSONArray("virtualResolutions");
            if (modes != null) {
                for (int i = 0; i < modes.length(); i++) {
                    JSONObject mode = modes.optJSONObject(i);
                    if (mode == null) continue;
                    int width = mode.optInt("width", 0);
                    int height = mode.optInt("height", 0);
                    if (width >= 640 && height >= 360) {
                        virtualResolutions.add(new Resolution(width, height));
                    }
                }
            }
            List<Integer> virtualRefreshRates = new ArrayList<>();
            JSONArray rates = root.optJSONArray("virtualRefreshRates");
            if (rates != null) {
                for (int i = 0; i < rates.length(); i++) {
                    int rate = rates.optInt(i, 0);
                    if (rate >= 30 && rate <= 360) virtualRefreshRates.add(rate);
                }
            }
            Inventory inventory = new Inventory(root.optBoolean("exclusiveDisplay"), displays,
                    virtualResolutions, virtualRefreshRates);
            inventory.supportsSessionOutputKeys = root.optBoolean("supportsSessionOutputKeys");
            inventory.supportsSessionDisplays = root.optBoolean("supportsSessionDisplays");
            inventory.supportsWindowGathering = root.optBoolean("supportsWindowGathering", false);
            inventory.supportsDisplayScaling = root.optBoolean("supportsDisplayScaling", false);
            JSONObject managed = root.optJSONObject("managedVirtualDisplay");
            if (managed != null) {
                inventory.managedVirtualDisplayId = managed.optString("deviceId");
                if (!inventory.managedVirtualDisplayId.isEmpty()) {
                    for (Display display : displays) {
                        display.managedVirtual = display.virtual
                                && display.deviceId.equalsIgnoreCase(inventory.managedVirtualDisplayId);
                    }
                }
            }
            return inventory;
    }

    private static boolean isWindowsScale(int value) {
        return value == 100 || value == 125 || value == 150 || value == 175 ||
                value == 200 || value == 225 || value == 250 || value == 300 ||
                value == 350 || value == 400 || value == 450 || value == 500;
    }

    static JSONObject buildSelection(String deviceId, boolean exclusive, int width, int height) throws Exception {
        return buildSelection(deviceId, exclusive, width, height, 0);
    }

    static Mode preparedManagedMode(Context context, String host, String deviceId) throws Exception {
        return preparedManagedMode(context, null, host, deviceId);
    }

    static Mode preparedManagedMode(Context context, String hostUuid, String host, String deviceId) throws Exception {
        Inventory inventory = fetch(context, hostUuid, host);
        if (inventory.exclusive) {
            for (Display display : inventory.displays) {
                if (display.managedVirtual && display.selected && display.isActive()
                        && display.deviceId.equalsIgnoreCase(deviceId)) {
                    int fps = display.refreshRate > 0 ? Math.min(display.refreshRate, 240) : 60;
                    return new Mode(display.width, display.height, fps);
                }
            }
        }
        throw new IOException("Host did not confirm the active Super Screen mode");
    }

    static JSONObject buildSelection(String deviceId, boolean exclusive, int width, int height,
                                     int scalePercent) throws Exception {
        if (width < 0 || height < 0 || ((width == 0) != (height == 0)) || (!exclusive && width != 0))
            throw new IOException("Invalid display resolution");
        if (exclusive && (deviceId == null || deviceId.trim().isEmpty()))
            throw new IOException("Virtual display ID required");
        if (scalePercent != 0 && ((deviceId == null || deviceId.trim().isEmpty()) ||
                !isWindowsScale(scalePercent))) throw new IOException("Invalid Windows display scale");
        JSONObject request = new JSONObject();
        request.put("deviceId", deviceId == null ? JSONObject.NULL : deviceId);
        request.put("exclusive", exclusive);
        if (width > 0 && height > 0) {
            request.put("width", width);
            request.put("height", height);
            request.put("fps", 60);
        }
        if (scalePercent > 0) request.put("scalePercent", scalePercent);
        return request;
    }

    static void validateSelectionResponse(String json) throws Exception {
        JSONObject result = new JSONObject(json);
        if (!"ready".equals(result.optString("status"))) throw new IOException("Host did not confirm display readiness");
    }
    static void select(Context context, String host, String deviceId, boolean exclusive,
                       int width, int height, boolean gatherWindows,
                       int scalePercent, int fps, String requestId, String permit) throws Exception {
        select(context, null, host, deviceId, exclusive, width, height, gatherWindows, scalePercent, fps, requestId, permit);
    }

    static void select(Context context, String hostUuid, String host, String deviceId, boolean exclusive,
                       int width, int height, boolean gatherWindows,
                       int scalePercent, int fps, String requestId, String permit) throws Exception {
        Network network = NetHelper.getBindableLocalNetworkForAddress(context, NetHelper.stripIpv6Zone(host));
        try { selectOnce(context, hostUuid, host, deviceId, exclusive, width, height, gatherWindows, scalePercent, fps, requestId, permit, network); }
        catch (Exception failure) {
            if (network == null || !NetHelper.isNetworkBindingDenied(failure)) throw failure;
            NetHelper.noteDirectNetworkBindingDenied(network);
            selectOnce(context, hostUuid, host, deviceId, exclusive, width, height, gatherWindows, scalePercent, fps, requestId, permit, null);
        }
    }

    private static void selectOnce(Context context, String hostUuid, String host, String deviceId, boolean exclusive,
                       int width, int height, boolean gatherWindows,
                       int scalePercent, int fps, String requestId, String permit, Network network) throws Exception {
        if (host == null || host.trim().isEmpty()) throw new IOException("Host address is missing");
        HttpURLConnection connection = openCompanion(context, host, "/v1/displays/select", network, null, hostUuid);
        connection.setRequestMethod("POST");
        connection.setConnectTimeout(PEER_CONNECT_TIMEOUT_MS);
        connection.setReadTimeout(25000);
        connection.setUseCaches(false);
        connection.setInstanceFollowRedirects(false);
        connection.setDoOutput(true);
        connection.setRequestProperty("Content-Type", "application/json; charset=utf-8");
        JSONObject request = buildSelection(deviceId, exclusive, width, height, scalePercent);
        request.put("requestId", requestId);
        if (permit != null) request.put("accessPermit", permit);
        if (exclusive && width > 0) request.put("fps", fps > 0 ? fps : 60);
        if (gatherWindows) request.put("gatherWindows", true);
        byte[] payload = request.toString().getBytes(StandardCharsets.UTF_8);
        connection.setFixedLengthStreamingMode(payload.length);
        try {
            try (OutputStream output = connection.getOutputStream()) {
                output.write(payload);
            }
            int status = connection.getResponseCode();
            if (status == HttpURLConnection.HTTP_CONFLICT) {
                String reason = "";
                boolean retrySamePermit = false;
                try (java.io.InputStream body = connection.getErrorStream()) {
                    if (body != null) {
                        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
                        byte[] buffer = new byte[256];
                        int count;
                        while ((count = body.read(buffer)) != -1 && bytes.size() + count <= 2048)
                            bytes.write(buffer, 0, count);
                        JSONObject detail = new JSONObject(bytes.toString("UTF-8"));
                        reason = detail.optString("error");
                        retrySamePermit = detail.optBoolean("retrySamePermit", false);
                    }
                } catch (org.json.JSONException ignored) { }
                if (reason.equals("display_recovery_failed"))
                    throw new IOException("请在电脑 Host 的显示设置中点击“修复桌面布局”，再重新连接。");
                if (reason.equals("retained_application"))
                    throw new IOException("电脑仍保留原应用。可用原屏幕恢复，或先结束应用再更换屏幕。");
                throw new StreamActiveException("display_recovering".equals(reason), retrySamePermit);
            }
            if (status == HttpURLConnection.HTTP_FORBIDDEN) throw new IOException("Host 拒绝了设备身份，请检查配对记录。");
            if (status == HttpURLConnection.HTTP_UNAVAILABLE) throw new IOException("Host 串流服务暂不可用，请在电脑上检查引擎状态。");
            if (status != HttpURLConnection.HTTP_OK) throw new IOException("Host 请求失败（HTTP " + status + "）。");
            try (BufferedInputStream input = new BufferedInputStream(connection.getInputStream());
                 ByteArrayOutputStream output = new ByteArrayOutputStream()) {
                byte[] buffer = new byte[512]; int count;
                while ((count = input.read(buffer)) != -1) {
                    if (output.size() + count > 4096) throw new IOException("Invalid preparation response");
                    output.write(buffer, 0, count);
                }
                validateSelectionResponse(new String(output.toByteArray(), StandardCharsets.UTF_8));
            }
        } finally {
            connection.disconnect();
        }
    }

    static final class SessionError extends IOException {
        final String reason;
        SessionError(String reason) { super(reason); this.reason = reason; }
    }

    static Mode confirmedDesktopMode(JSONObject response, String key, Mode requested, String desktopField) throws SessionError {
        JSONObject desktop = response.optJSONObject(desktopField);
        JSONObject actual = desktop == null ? null : desktop.optJSONObject("current");
        JSONObject video = response.optJSONObject("encodedVideo");
        if (actual == null || !key.equals(desktop.optString("key")) || actual.optInt("width") != requested.width ||
                actual.optInt("height") != requested.height || actual.optInt("fps") <= 0 || video == null ||
                video.optInt("width") != requested.width || video.optInt("height") != requested.height)
            throw new SessionError("outputs_changed");
        return new Mode(requested.width, requested.height, actual.optInt("fps"));
    }

    static Mode confirmedSessionSwitchMode(JSONObject response, boolean superScreen) throws SessionError {
        JSONObject desktop = response.optJSONObject(superScreen ? "virtualDesktop" : "captureDesktop");
        if (desktop == null) desktop = response.optJSONObject("captureDesktop");
        JSONObject actual = desktop == null ? null : desktop.optJSONObject("current");
        JSONObject video = response.optJSONObject("encodedVideo");
        int width = video != null && video.optInt("width") > 0
                ? video.optInt("width") : (actual == null ? 0 : actual.optInt("width"));
        int height = video != null && video.optInt("height") > 0
                ? video.optInt("height") : (actual == null ? 0 : actual.optInt("height"));
        int fps = video != null && video.optInt("fps") > 0
                ? video.optInt("fps") : (actual == null ? 60 : Math.max(1, actual.optInt("fps", 60)));
        if (width <= 0 || height <= 0) throw new SessionError("outputs_changed");
        return new Mode(width, height, fps);
    }

    static JSONObject sessionDisplays(Context context, String host, String sessionId, String action,
                                      String key, int expectedCount, boolean automaticRead) throws Exception {
        return sessionDisplays(context, host, sessionId, action, key, expectedCount, automaticRead, null);
    }

    static JSONObject sessionDisplays(Context context, String host, String sessionId, String action,
                                      String key, int expectedCount, boolean automaticRead, Mode mode) throws Exception {
        JSONObject request = new JSONObject().put("sessionId", sessionId).put("action", action);
        if (key != null && !key.isEmpty()) request.put("key", key);
        if (expectedCount >= 0) request.put("expectedCount", expectedCount);
        if (mode != null && mode.width > 0 && mode.height > 0) {
            request.put("width", mode.width).put("height", mode.height);
        }
        if (mode != null && mode.fps > 0 && ("stream-mode".equals(action)
                || "resize-display-stream".equals(action)
                || "resize-stream".equals(action)
                || "enter-super-screen".equals(action)
                || "exit-super-screen".equals(action))) {
            request.put("fps", mode.fps);
        }
        boolean changesVirtualDevice = "extend-virtual".equals(action)
                || "close-virtual-extension".equals(action)
                || "enter-super-screen".equals(action)
                || "exit-super-screen".equals(action);
        int timeout = automaticRead ? PEER_CONNECT_TIMEOUT_MS : changesVirtualDevice ? 30_000 : 15_000;
        JSONObject result = postSession(context, host, "/v1/displays/session", request, timeout, null, null);
        invalidate(host);
        return result;
    }

    static JSONObject findSessionOutput(DisplayInventoryClient.Inventory inventory,
            DisplayInventoryClient.Display display, JSONArray outputs) {
        if (outputs == null) return null;
        boolean keyed = !display.sessionOutputKey.isEmpty();
        if (keyed && inventory.displays.stream().filter(d ->
                display.sessionOutputKey.equalsIgnoreCase(d.sessionOutputKey)).count() != 1) return null;
        if (!keyed && inventory.supportsSessionOutputKeys) return null;
        if (!keyed && inventory.displays.stream().filter(d -> d.name.equals(display.name)
                && d.virtual == display.virtual).count() != 1) return null;
        JSONObject match = null;
        for (int i = 0; i < outputs.length(); i++) {
            JSONObject output = outputs.optJSONObject(i);
            if (output == null) continue;
            boolean same = keyed ? display.sessionOutputKey.equalsIgnoreCase(output.optString("key"))
                    : display.name.equals(output.optString("name")) && display.virtual == output.optBoolean("virtual");
            if (!same || display.virtual != output.optBoolean("virtual")) continue;
            if (match != null) return null;
            match = output;
        }
        return match;
    }

    interface CaptureRequest {
        JSONObject send(String deviceId) throws Exception;
    }

    static Display confirmSessionCapture(Inventory inventory, Display requested, CaptureRequest command) throws Exception {
        Display target = null;
        for (Display display : inventory.displays) {
            if (!display.deviceId.equalsIgnoreCase(requested.deviceId) || display.virtual != requested.virtual) continue;
            if (target != null) throw new SessionError("outputs_changed");
            target = display;
        }
        if (target == null || !target.isActive() || (!requested.sessionOutputKey.isEmpty()
                && !requested.sessionOutputKey.equalsIgnoreCase(target.sessionOutputKey))) throw new SessionError("outputs_changed");

        JSONArray outputs = command.send(null).optJSONArray("outputs");
        JSONObject row = findSessionOutput(inventory, target, outputs);
        String current = capturedOutputKey(outputs);
        if (row == null || row.isNull("key") || row.optString("key").trim().isEmpty() || !row.optBoolean("active")
                || !row.optBoolean("captureAllowed", true)) throw new SessionError("outputs_changed");
        String expected = row.optString("key");
        if (!expected.equalsIgnoreCase(current)) {
            JSONObject reply = command.send(target.deviceId);
            if (!expected.equalsIgnoreCase(capturedOutputKey(reply.optJSONArray("outputs"))))
                throw new SessionError("outputs_changed");
        }
        return target;
    }

    private static String capturedOutputKey(JSONArray outputs) throws SessionError {
        if (outputs == null) throw new SessionError("outputs_changed");
        String active = null;
        java.util.Set<String> keys = new java.util.HashSet<>();
        for (int i = 0; i < outputs.length(); i++) {
            JSONObject row = outputs.optJSONObject(i);
            if (row == null || row.isNull("key")) throw new SessionError("outputs_changed");
            String key = row.optString("key").trim();
            if (key.isEmpty() || !keys.add(key.toLowerCase(java.util.Locale.ROOT))) throw new SessionError("outputs_changed");
            if (row.optBoolean("capture")) {
                if (active != null || !row.optBoolean("active")) throw new SessionError("outputs_changed");
                active = key;
            }
        }
        if (active == null) throw new SessionError("outputs_changed");
        return active;
    }

    static JSONObject inputGeometry(Context context, String host, String sessionId, String action, com.limelight.nvstream.http.NvHTTP paired, String hostId, boolean capabilitiesOnly) throws Exception {
        JSONObject request = new JSONObject().put("sessionId", sessionId).put("action", action);
        if (capabilitiesOnly) request.put("capabilitiesOnly", true);
        return postSession(context, host, "/v1/displays/input-status", request, 2200, paired, hostId);
    }

    private static JSONObject postSession(Context context, String host, String path, JSONObject request,
                                          int timeout, com.limelight.nvstream.http.NvHTTP paired, String hostId) throws Exception {
        byte[] body = request.toString().getBytes(StandardCharsets.UTF_8);
        String cleanHost = NetHelper.stripIpv6Zone(host);
        Network network = NetHelper.getBindableLocalNetworkForAddress(context, cleanHost);
        for (;;) {
            HttpURLConnection connection = openCompanion(context, cleanHost, path, network, paired, hostId);
            boolean writing = false;
            try {
                connection.setRequestMethod("POST");
                connection.setUseCaches(false);
                connection.setInstanceFollowRedirects(false);
                connection.setConnectTimeout(PEER_CONNECT_TIMEOUT_MS);
                connection.setReadTimeout(timeout);
                connection.setDoOutput(true);
                connection.setRequestProperty("Content-Type", "application/json; charset=utf-8");
                connection.setFixedLengthStreamingMode(body.length);
                try (OutputStream output = connection.getOutputStream()) {
                    writing = true;
                    output.write(body);
                }
                int status = connection.getResponseCode();
                if (status == 404) throw new SessionError("unsupported");
                try (java.io.InputStream input = status == 200 ? connection.getInputStream() : connection.getErrorStream();
                     ByteArrayOutputStream bytes = new ByteArrayOutputStream()) {
                    byte[] buffer = new byte[1024]; int count;
                    while (input != null && (count = input.read(buffer)) != -1) {
                        if (bytes.size() + count > MAX_RESPONSE_BYTES) throw new IOException("Invalid screen response");
                        bytes.write(buffer, 0, count);
                    }
                    JSONObject result = new JSONObject(bytes.toString("UTF-8"));
                    if (status != 200) throw new SessionError(result.optString("error"));
                    return result;
                }
            } catch (Exception error) {
                if (writing || network == null || !NetHelper.isNetworkBindingDenied(error)) throw error;
                NetHelper.noteDirectNetworkBindingDenied(network);
                network = null;
            } finally { connection.disconnect(); }
        }
    }

    // Called on the stream shutdown worker after the user confirms a display change.
    static boolean beginSwitch(Context context, String host, String requestId) {
        if (host == null || requestId == null || requestId.isEmpty()) return false;
        try {
            postSession(context, host, "/v1/displays/lease", new JSONObject()
                    .put("requestId", requestId).put("action", "switch"), 1500, null, null);
            return true;
        } catch (Exception unavailable) {
            return false;
        }
    }

    static void abort(Context context, String hostId, String host, String requestId) {
        if (host == null || requestId == null || requestId.isEmpty()) return;
        new Thread(() -> {
            try {
                postSession(context, host, "/v1/displays/lease", new JSONObject()
                        .put("requestId", requestId).put("action", "abort"), 5000, null, hostId);
            } catch (Exception ignored) { /* The Host's bounded lease still restores on expiry. */ }
        }, "PiuLink display abort").start();
    }

    private static String resolveHostId(Context context, String explicitHostId) {
        if (explicitHostId != null && !explicitHostId.trim().isEmpty()) {
            return explicitHostId.trim();
        }
        return sessionHostId(context);
    }

    private static String sessionHostId(Context context) {
        if (context instanceof com.limelight.AppView || context instanceof com.limelight.Game) {
            return ((android.app.Activity) context).getIntent().getStringExtra(com.limelight.AppView.UUID_EXTRA);
        }
        return null;
    }

    private static HttpURLConnection openCompanion(Context context, String host, String path, Network network,
            com.limelight.nvstream.http.NvHTTP paired, String hostId) throws Exception {
        if (paired == null) {
            com.limelight.nvstream.http.ComputerDetails computer = pairedComputer(context, hostId, host);
            hostId = computer.uuid;
            paired = new com.limelight.nvstream.http.NvHTTP(
                    new com.limelight.nvstream.http.ComputerDetails.AddressTuple(host, 48989), 48984, "",
                    computer.serverCert, com.limelight.binding.PlatformBinding.getCryptoProvider(context));
        }
        int port = com.limelight.piulink.access.DeviceAccessFlow.companionPort(context, hostId, host);
        URL url = new URL("https://" + NetHelper.formatAuthorityHost(host) + ":" + port + path);
        javax.net.ssl.HttpsURLConnection connection = (javax.net.ssl.HttpsURLConnection)
                (network == null ? url.openConnection() : network.openConnection(url));
        paired.configurePairedCompanion(connection);
        return connection;
    }

    private static com.limelight.nvstream.http.ComputerDetails pairedComputer(Context context, String hostUuid, String host) throws Exception {
        com.limelight.computers.ComputerDatabaseManager database = new com.limelight.computers.ComputerDatabaseManager(context);
        try {
            com.limelight.nvstream.http.ComputerDetails matched = null;
            boolean matchedPiuLinkPort = false;
            String expectedId = resolveHostId(context, hostUuid);
            for (com.limelight.nvstream.http.ComputerDetails computer : database.getAllComputers()) {
                // A selected historical address or P2P listener need not appear in the database.
                // Always authenticate the session's Host using its saved certificate.
                if (expectedId != null) {
                    if (expectedId.equalsIgnoreCase(computer.uuid)) {
                        matched = computer;
                        break;
                    }
                    continue;
                }
                // Unpaired hosts (e.g. co-located Sunshine discovered via mDNS on the same IP)
                // cannot authenticate display-companion mTLS and must not make identity ambiguous.
                if (computer.serverCert == null) {
                    continue;
                }
                boolean hostMatches = false;
                boolean hasPiuLinkPort = false;
                for (com.limelight.nvstream.http.ComputerDetails.AddressTuple address : new com.limelight.nvstream.http.ComputerDetails.AddressTuple[] {
                        computer.localAddress, computer.remoteAddress, computer.manualAddress, computer.ipv6Address }) {
                    if (address != null && address.address.equalsIgnoreCase(host)) {
                        hostMatches = true;
                        if (address.port == 48989) {
                            hasPiuLinkPort = true;
                        }
                    }
                }
                if (!hostMatches) {
                    continue;
                }
                if (matched == null) {
                    matched = computer;
                    matchedPiuLinkPort = hasPiuLinkPort;
                } else if (!matched.uuid.equals(computer.uuid)) {
                    if (hasPiuLinkPort && !matchedPiuLinkPort) {
                        matched = computer;
                        matchedPiuLinkPort = true;
                    } else if (!hasPiuLinkPort && matchedPiuLinkPort) {
                        // Prefer the paired PiuLink Host (port 48989) over co-located Sunshine (47989).
                    } else {
                        throw new IOException("Ambiguous Host identity");
                    }
                }
            }
            if (matched == null || matched.serverCert == null) throw new IOException("Pair this Host before controlling displays");
            return matched;
        } finally { database.close(); }
    }
}
