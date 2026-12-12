package com.limelight.piulink;

import org.json.JSONArray;
import org.json.JSONObject;
import org.junit.Test;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Paths;
import static org.junit.Assert.*;

public class CompanionContractTest {
    @Test public void explicitMicrophoneBackendsRequirePairedHostSupport() throws Exception {
        JSONObject legacy = new JSONObject().put("active", true);
        assertNull(SessionInputHints.microphoneSupported(legacy, null));
        assertTrue(SessionInputHints.microphoneDemand(legacy, null));
        assertFalse(SessionInputHints.microphoneDemand(legacy, "usbip"));
        assertEquals(Boolean.FALSE, SessionInputHints.microphoneSupported(legacy, "usbip"));
        JSONObject offered = new JSONObject().put("supported", true).put("backends", new JSONArray().put("usbip"));
        assertEquals(Boolean.TRUE, SessionInputHints.microphoneSupported(offered, "usbip"));
        assertEquals(Boolean.FALSE, SessionInputHints.microphoneSupported(offered, "wasapi"));
        offered.put("supported", false);
        assertEquals(Boolean.FALSE, SessionInputHints.microphoneSupported(offered, "usbip"));
    }

    @Test public void liveCaptureRequiresTheHostToAcknowledgeTheRequestedOutput() throws Exception {
        DisplayInventoryClient.Display main = new DisplayInventoryClient.Display(0, "macos:1", "Studio", true, false, 1920, 1080, true);
        DisplayInventoryClient.Display side = new DisplayInventoryClient.Display(1, "macos:2", "Studio", false, false, 1440, 900, false);
        main.activeWithoutBounds = side.activeWithoutBounds = true;
        main.sessionOutputKey = "111";
        side.sessionOutputKey = "222";
        DisplayInventoryClient.Inventory inventory = new DisplayInventoryClient.Inventory(false,
                java.util.Arrays.asList(main, side), java.util.Collections.emptyList(), java.util.Collections.emptyList());
        inventory.supportsSessionOutputKeys = true;
        JSONObject before = sessionFixture("111", true), after = sessionFixture("222", true);
        java.util.List<String> calls = new java.util.ArrayList<>();
        assertSame(side, DisplayInventoryClient.confirmSessionCapture(inventory, side, device -> {
            calls.add(device); return device == null ? before : after;
        }));
        assertEquals(java.util.Arrays.asList(null, "macos:2"), calls);
        assertSame(side, DisplayInventoryClient.confirmSessionCapture(inventory, side, device -> {
            assertNull(device); return after;
        }));
        for (JSONObject invalid : java.util.Arrays.asList(before, new JSONObject(), sessionFixture("", true))) {
            try {
                DisplayInventoryClient.confirmSessionCapture(inventory, side, device -> device == null ? before : invalid);
                fail("Unconfirmed target was accepted");
            } catch (DisplayInventoryClient.SessionError expected) { assertEquals("outputs_changed", expected.reason); }
        }
        JSONObject denied = sessionFixture("111", false);
        try {
            DisplayInventoryClient.confirmSessionCapture(inventory, side, device -> { assertNull(device); return denied; });
            fail("Protected target was offered");
        } catch (DisplayInventoryClient.SessionError expected) { assertEquals("outputs_changed", expected.reason); }
        JSONObject missing = new JSONObject();
        missing.put("deviceId", "macos:2").put("captureIndex", 0).put("sessionOutputKey", JSONObject.NULL);
        assertEquals("", DisplayInventoryClient.parseInventory(new JSONObject()
                .put("displays", new JSONArray().put(missing)).toString()).displays.get(0).sessionOutputKey);
    }

    private static JSONObject sessionFixture(String captured, boolean sideAllowed) throws Exception {
        JSONArray outputs = new JSONArray();
        for (String key : java.util.Arrays.asList("111", "222"))
            outputs.put(new JSONObject().put("name", "Studio").put("key", key).put("active", true)
                    .put("capture", key.equals(captured)).put("captureAllowed", !"222".equals(key) || sideAllowed));
        return new JSONObject().put("outputs", outputs);
    }

    @Test public void sameNamedMacDisplaysUseTheirOwnPermissionsAndSessionKeys() throws Exception {
        JSONObject root = fixture().getJSONObject("inventory");
        JSONArray screens = root.getJSONArray("displays");
        screens.getJSONObject(0).put("name", "Studio").put("sessionOutputKey", "aaa");
        screens.getJSONObject(1).put("name", "Studio").put("sessionOutputKey", "bbb");
        DisplayInventoryClient.Inventory inventory = DisplayInventoryClient.parseInventory(root.toString());
        DisplayInventoryClient.Display first = inventory.displays.get(0), second = inventory.displays.get(1);
        JSONObject allowed = new JSONObject().put("key", "bbb").put("name", "Studio").put("captureAllowed", true)
                .put("active", true).put("removeAllowed", true);
        JSONObject protectedScreen = new JSONObject().put("key", "aaa").put("name", "Studio")
                .put("active", true).put("captureAllowed", false).put("removeAllowed", false);
        JSONArray outputs = new JSONArray().put(allowed).put(protectedScreen);
        assertSame(protectedScreen, DisplayInventoryClient.findSessionOutput(inventory, first, outputs));
        assertSame(allowed, DisplayInventoryClient.findSessionOutput(inventory, second, outputs));
        assertFalse(SessionDisplayControls.canCapture(inventory, first, null, outputs));
        assertFalse(SessionDisplayControls.canCapture(inventory, first, protectedScreen, outputs));
        assertFalse(SessionDisplayControls.canToggleOutput(protectedScreen));
        assertTrue(SessionDisplayControls.canCapture(inventory, second, allowed, outputs));
        assertTrue(SessionDisplayControls.canToggleOutput(allowed));
        first.sessionOutputKey = "";
        assertNull(DisplayInventoryClient.findSessionOutput(inventory, first, outputs));
        assertFalse(SessionDisplayControls.canCapture(inventory, first, null, outputs));
        protectedScreen.remove("captureAllowed");
        protectedScreen.remove("removeAllowed");
        assertTrue(SessionDisplayControls.canCapture(inventory, first, null, outputs));
        assertTrue(SessionDisplayControls.canToggleOutput(protectedScreen));
    }

    @Test public void liveResizeRequiresMatchingCaptureAndWindowsReadback() throws Exception {
        DisplayInventoryClient.Mode requested = new DisplayInventoryClient.Mode(2560, 1440, 60);
        JSONObject current = new JSONObject().put("width", 2560).put("height", 1440).put("fps", 120);
        JSONObject desktop = new JSONObject().put("key", "capture").put("current", current);
        JSONObject state = new JSONObject().put("virtualDesktop", desktop).put("encodedVideo", current);
        assertEquals(120, DisplayInventoryClient.confirmedDesktopMode(state, "capture", requested, "virtualDesktop").fps);
        assertEquals(120, DisplayInventoryClient.confirmedDesktopMode(new JSONObject().put("captureDesktop", desktop)
                .put("encodedVideo", current), "capture", requested, "captureDesktop").fps);
        try {
            DisplayInventoryClient.confirmedDesktopMode(new JSONObject().put("virtualDesktop", desktop)
                    .put("encodedVideo", new JSONObject().put("width", 1920).put("height", 1080)), "capture", requested, "virtualDesktop");
            fail("Desktop-only resize accepted as encoded video");
        } catch (DisplayInventoryClient.SessionError error) { assertEquals("outputs_changed", error.reason); }
        for (JSONObject invalid : new JSONObject[] { new JSONObject(), new JSONObject().put("virtualDesktop",
                new JSONObject().put("key", "stale").put("current", current)), new JSONObject().put("virtualDesktop",
                new JSONObject().put("key", "capture").put("current", new JSONObject().put("width", 1920).put("height", 1080))) }) {
            try {
                DisplayInventoryClient.confirmedDesktopMode(invalid, "capture", requested, "virtualDesktop");
                fail("Unconfirmed resize updated the viewport");
            } catch (DisplayInventoryClient.SessionError error) { assertEquals("outputs_changed", error.reason); }
        }
    }

    @Test public void directionalSwitchUsesSignedWindowsCoordinatesAndSkipsUnknownGeometry() throws Exception {
        java.util.List<DisplayInventoryClient.Display> screens =
                DisplayInventoryClient.parseInventory(fixture().getJSONObject("inventory").toString()).displays;
        assertEquals(-1920, screens.get(0).bounds.x);
        assertEquals(120, screens.get(0).bounds.y);
        assertNull(screens.get(2).bounds);
        assertEquals(0, DesktopLayout.onlyOtherActive(screens, 1));
        assertEquals(1, DesktopLayout.onlyOtherActive(screens, 0));
        assertEquals(-1, DesktopLayout.onlyOtherActive(screens, 2));
        assertEquals(-1, DesktopLayout.onlyOtherActive(screens.subList(0, 1), 0));
        screens.get(2).bounds = new DesktopLayout.Bounds(1920, 0, 1280, 720);
        assertEquals(0, DesktopLayout.onlyOtherActive(screens, 1)); // inactive with remembered Windows coordinates
        DisplayInventoryClient.Display third = new DisplayInventoryClient.Display(3, "third", "Third", false, false, 1280, 720, false);
        third.bounds = screens.get(2).bounds;
        screens.add(third);
        assertEquals(-1, DesktopLayout.onlyOtherActive(screens, 1));
        screens.remove(third);
        screens.get(2).bounds = null;
        assertEquals(0, DesktopLayout.neighbor(screens, 1, DesktopLayout.Direction.LEFT));
        assertEquals(1, DesktopLayout.neighbor(screens, 0, DesktopLayout.Direction.RIGHT));
        assertEquals(-1, DesktopLayout.neighbor(screens, 2, DesktopLayout.Direction.RIGHT));
        screens.get(0).bounds = new DesktopLayout.Bounds(0, -1080, 1920, 1080);
        assertEquals(0, DesktopLayout.neighbor(screens, 1, DesktopLayout.Direction.UP));
        assertEquals(-1, DesktopLayout.neighbor(screens, 1, DesktopLayout.Direction.LEFT));
    }

    @Test public void unnamedPhysicalDisplayIsStillConnectable() throws Exception {
        JSONObject root = fixture().getJSONObject("inventory");
        JSONArray displays = root.getJSONArray("displays");
        JSONObject physical = displays.getJSONObject(0);
        physical.put("name", "");
        physical.put("windowsName", "DISPLAY1");
        root.put("displays", new JSONArray().put(physical));
        DisplayInventoryClient.Inventory inventory = DisplayInventoryClient.parseInventory(root.toString());
        assertEquals(1, inventory.displays.size());
        assertEquals("DISPLAY1", inventory.displays.get(0).name);
        assertNull(DisplayInventoryClient.defaultDisplay(inventory, "missing-vdd", false));
        physical.remove("windowsName");
        assertEquals("Display 1", DisplayInventoryClient.parseInventory(root.toString()).displays.get(0).name);
    }
    @Test public void missingExplicitTargetStopsAndAutomaticUsesPhysical() {
        DisplayInventoryClient.Display first = new DisplayInventoryClient.Display(0, "first", "Monitor", false, false, 1920, 1080, false);
        DisplayInventoryClient.Display primary = new DisplayInventoryClient.Display(1, "primary", "Monitor", true, false, 1920, 1080, false);
        DisplayInventoryClient.Inventory inventory = new DisplayInventoryClient.Inventory(true,
                java.util.Arrays.asList(first, primary), java.util.Collections.emptyList(), java.util.Collections.emptyList());
        assertNull(DisplayInventoryClient.defaultDisplay(inventory, "removed-vdd", false));
        assertSame(primary, DisplayInventoryClient.defaultDisplay(inventory, "", false));
        assertSame(first, DisplayInventoryClient.defaultDisplay(inventory, "FIRST", false));
        assertNull(DisplayInventoryClient.defaultDisplay(inventory, "", true));
    }
    @Test public void aNewConnectionUsesAnActiveDesktopWithoutApplyingAnIdleVirtualProfile() {
        DisplayInventoryClient.Display virtual = new DisplayInventoryClient.Display(0, "v", "VDD", false, true, 0, 0, true);
        DisplayInventoryClient.Display unplugged = new DisplayInventoryClient.Display(1, "old", "Screen", false, false, 0, 0, false);
        DisplayInventoryClient.Display current = new DisplayInventoryClient.Display(2, "active", "Screen", true, false, 1920, 1080, false);
        DisplayInventoryClient.Inventory inventory = new DisplayInventoryClient.Inventory(true,
                java.util.Arrays.asList(virtual, unplugged, current), java.util.Collections.emptyList(), java.util.Collections.emptyList());
        assertSame(current, DisplayInventoryClient.defaultDisplay(inventory, "", false));
        assertSame(current, DisplayInventoryClient.defaultDisplay(inventory, "v", false));
        assertSame(virtual, DisplayInventoryClient.defaultDisplay(inventory, "", true));
        assertSame(virtual, DisplayInventoryClient.defaultDisplay(inventory, current.deviceId, true));
        assertSame(virtual, DisplayInventoryClient.defaultDisplay(inventory, "reinstalled", true));
        assertNull(DisplayInventoryClient.defaultDisplay(inventory, "old", false));
    }
    @Test public void macVirtualDesktopCanSwitchWithoutExclusiveTopologyOrDesktopBounds() throws Exception {
        JSONArray rows = new JSONArray();
        for (int index = 0; index < 2; index++) {
            JSONObject row = new JSONObject().put("deviceId", "macos:" + index)
                    .put("captureIndex", index).put("width", 1600).put("height", 900)
                    .put("supportsExclusiveCapture", false).put("isVirtual", index == 1);
            rows.put(row);
        }
        DisplayInventoryClient.Inventory inventory = DisplayInventoryClient.parseInventory(
                new JSONObject().put("displays", rows).toString());
        DisplayInventoryClient.Display display = DisplayInventoryClient.defaultDisplay(inventory, "macos:1", false);
        assertTrue(display.virtual && display.isActive());
        assertNull(DisplayInventoryClient.defaultDisplay(inventory, "macos:1", true));
        assertEquals(1, DesktopLayout.onlyOtherActive(inventory.displays, 0));
        inventory.displays.get(0).bounds = new DesktopLayout.Bounds(0, 0, 1600, 900);
        assertEquals(-1, DesktopLayout.neighbor(inventory.displays, 0, DesktopLayout.Direction.RIGHT));
    }
    @Test public void managedSuperScreenIsSelectableWhileWindowsHasNoModeForIt() throws Exception {
        final String logical = "2be77985-808d-4ab4-8d1a-4428aa45642c";
        JSONObject wire = fixture().getJSONObject("inventory");
        JSONArray displays = wire.getJSONArray("displays");
        JSONObject legacy = displays.getJSONObject(2);
        JSONObject managed = new JSONObject().put("deviceId", logical).put("name", "Super Screen")
                .put("isVirtual", true).put("captureIndex", displays.length());
        displays.put(managed);
        wire.put("managedVirtualDisplay", new JSONObject().put("deviceId", logical).put("enabled", false));
        DisplayInventoryClient.Inventory idle = DisplayInventoryClient.parseInventory(wire.toString());
        DisplayInventoryClient.Display choice = DisplayInventoryClient.defaultDisplay(idle, legacy.getString("deviceId"), true);
        assertEquals(logical, choice.deviceId);
        assertTrue(choice.managedVirtual);
        assertFalse(choice.isActive());
        assertTrue(choice.modes.isEmpty());
        assertFalse(DisplayInventoryClient.buildSelection(choice.deviceId, true, 0, 0, 0).has("width"));

        managed.put("isSelected", true).put("width", 2560).put("height", 1440).put("refreshRate", 143.97)
                .put("bounds", new JSONObject().put("x", 0).put("y", 0).put("width", 2560).put("height", 1440));
        DisplayInventoryClient.Inventory active = DisplayInventoryClient.parseInventory(wire.toString());
        choice = DisplayInventoryClient.defaultDisplay(active, "", true);
        assertTrue(choice.selected && choice.isActive());
        assertEquals(144, choice.refreshRate);
    }

    @Test public void liveControlsRequireTheCapabilityAdvertisedByTheHost() throws Exception {
        JSONObject legacy = fixture().getJSONObject("inventory");
        legacy.remove("supportsSessionDisplays");
        assertFalse(DisplayInventoryClient.parseInventory(legacy.toString()).supportsSessionDisplays);
        legacy.put("supportsSessionDisplays", true);
        assertTrue(DisplayInventoryClient.parseInventory(legacy.toString()).supportsSessionDisplays);
    }

    @Test public void windowsSessionOutputKeysDoNotChangeAndroidCaptureTargets() throws Exception {
        JSONObject legacy = fixture().getJSONObject("inventory");
        legacy.remove("supportsSessionOutputKeys");
        JSONArray oldDisplays = legacy.getJSONArray("displays");
        for (int i = 0; i < oldDisplays.length(); i++) oldDisplays.getJSONObject(i).remove("sessionOutputKey");
        DisplayInventoryClient.Inventory original = DisplayInventoryClient.parseInventory(legacy.toString());

        JSONObject extended = new JSONObject(legacy.toString()).put("supportsSessionOutputKeys", true);
        JSONArray outputs = extended.getJSONArray("displays");
        outputs.getJSONObject(0).put("sessionOutputKey", "A".repeat(64));
        outputs.getJSONObject(1).put("sessionOutputKey", "B".repeat(64));
        outputs.getJSONObject(2).put("sessionOutputKey", JSONObject.NULL);
        DisplayInventoryClient.Inventory received = DisplayInventoryClient.parseInventory(extended.toString());

        assertEquals(original.supportsSessionDisplays, received.supportsSessionDisplays);
        assertEquals(original.displays.size(), received.displays.size());
        for (int i = 0; i < original.displays.size(); i++) {
            DisplayInventoryClient.Display before = original.displays.get(i);
            DisplayInventoryClient.Display after = received.displays.get(i);
            assertEquals(before.deviceId, after.deviceId);
            assertEquals(before.captureIndex, after.captureIndex);
            assertEquals(before.selected, after.selected);
        }
        assertEquals(original.displays.get(0).deviceId, DisplayInventoryClient.defaultDisplay(received, "", false).deviceId);
    }

    private JSONObject fixture() throws Exception {
        return new JSONObject(new String(Files.readAllBytes(Paths.get(System.getProperty("piulink.companionContract"))), StandardCharsets.UTF_8));
    }
    @Test public void readsActualHostInventoryWithoutMergingSameNamedMonitors() throws Exception {
        DisplayInventoryClient.Inventory inventory = DisplayInventoryClient.parseInventory(fixture().getJSONObject("inventory").toString());
        assertEquals(3, inventory.displays.size());
        assertEquals(inventory.displays.get(0).name, inventory.displays.get(1).name);
        assertNotEquals(inventory.displays.get(0).deviceId, inventory.displays.get(1).deviceId);
        assertTrue(inventory.displays.get(2).virtual);
        assertTrue(inventory.displays.get(2).selected);
        assertEquals(0, inventory.displays.get(2).width); // An inactive VDD publishes null dimensions.
        assertTrue(inventory.exclusive);
        assertTrue(inventory.virtualRefreshRates.contains(120));
        assertTrue(inventory.supportsDisplayScaling);
        assertTrue(inventory.displays.get(2).scaleOptions.isEmpty()); // No fabricated DPI choices for an unreadable target
    }
    @Test public void producesRequestsAcceptedByHost() throws Exception {
        JSONArray requests = fixture().getJSONArray("selectionRequests");
        for (int i = 0; i < requests.length(); i++) {
            JSONObject expected = requests.getJSONObject(i);
            JSONObject actual = DisplayInventoryClient.buildSelection(expected.isNull("deviceId") ? null : expected.getString("deviceId"),
                    expected.getBoolean("exclusive"), expected.optInt("width"), expected.optInt("height"));
            assertEquals(expected.length(), actual.length());
            java.util.Iterator<String> keys = expected.keys();
            while (keys.hasNext()) {
                String key = keys.next();
                assertEquals(expected.get(key), actual.get(key));
            }
        }
        DisplayInventoryClient.validateSelectionResponse(fixture().getJSONObject("ready").toString());
    }
    @Test public void rejectsFalseSuccessAndInvalidDimensions() throws Exception {
        for (String reply : new String[] { "{}", "{\"status\":\"error\"}", "<html>login</html>" }) {
            try { DisplayInventoryClient.validateSelectionResponse(reply); fail("False readiness accepted"); }
            catch (java.io.IOException | org.json.JSONException expected) { }
        }
        try { DisplayInventoryClient.buildSelection(null, false, 1920, 0); fail("Partial resolution accepted"); }
        catch (java.io.IOException expected) { }
        JSONObject scaled = DisplayInventoryClient.buildSelection(
                "33333333-3333-3333-3333-333333333333", true, 1920, 1080, 150);
        assertEquals(150, scaled.getInt("scalePercent"));
        try { DisplayInventoryClient.buildSelection("display", false, 0, 0, 110); fail("Invalid scale accepted"); }
        catch (java.io.IOException expected) { }
    }

    @Test public void virtualCaptureDesktopResizeAndPreferredModePreserveResolution() throws Exception {
        JSONObject modernVirtualResize = new JSONObject()
                .put("captureDesktop", new JSONObject().put("key", "vdd-1")
                        .put("current", new JSONObject().put("width", 2560).put("height", 1440).put("fps", 120)))
                .put("outputs", new JSONArray()
                        .put(new JSONObject().put("key", "phys-1").put("virtual", false).put("capture", false))
                        .put(new JSONObject().put("key", "vdd-1").put("virtual", true).put("capture", true)));
        assertTrue(SessionDisplayControls.isVirtualDesktopResult(modernVirtualResize, "vdd-1"));
        assertTrue(SessionDisplayControls.isVirtualDesktopResult(modernVirtualResize, ""));

        JSONObject physicalResize = new JSONObject()
                .put("captureDesktop", new JSONObject().put("key", "phys-1")
                        .put("current", new JSONObject().put("width", 1920).put("height", 1080).put("fps", 60)))
                .put("virtualDesktop", new JSONObject().put("key", "vdd-ext")
                        .put("current", new JSONObject().put("width", 1920).put("height", 1080).put("fps", 60)))
                .put("outputs", new JSONArray()
                        .put(new JSONObject().put("key", "phys-1").put("virtual", false).put("capture", true))
                        .put(new JSONObject().put("key", "vdd-ext").put("virtual", true).put("capture", false)));
        assertFalse(SessionDisplayControls.isVirtualDesktopResult(physicalResize, "phys-1"));
        assertFalse(SessionDisplayControls.isVirtualDesktopResult(physicalResize, ""));

        java.util.List<DisplayInventoryClient.Mode> modes = java.util.Arrays.asList(
                new DisplayInventoryClient.Mode(1920, 1080, 60),
                new DisplayInventoryClient.Mode(2560, 1440, 60),
                new DisplayInventoryClient.Mode(2560, 1440, 90));
        DisplayInventoryClient.Mode chosen = MonitorSelection.selectPreferredVirtualMode("2560x1440", 120, modes);
        assertEquals("2560x1440", chosen.resolution());
        assertEquals(90, chosen.fps);
    }
}
