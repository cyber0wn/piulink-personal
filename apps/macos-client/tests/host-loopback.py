"""Smoke-test a packaged macOS PiuLink Host with its bundled Rust Client."""

import argparse
from array import array
from collections import deque
from contextlib import ExitStack
import http.client
import json
import math
import os
from pathlib import Path
import queue
import re
import secrets
import shutil
import signal
import socket
import subprocess
import tempfile
import threading
import time
import uuid
import wave
import xml.etree.ElementTree as ET


def read_server_info(address, port):
    connection = http.client.HTTPConnection(address, port, timeout=5)
    try:
        connection.request("GET", "/serverinfo")
        reply = connection.getresponse()
        body = reply.read(65_537)
        if reply.status != 200 or len(body) > 65_536:
            raise RuntimeError("Host did not provide a bounded serverinfo response.")
        return ET.fromstring(body)
    except (ValueError, OSError, http.client.HTTPException, ET.ParseError) as error:
        raise RuntimeError("Could not read the fixture Host's serverinfo response.") from error
    finally:
        connection.close()


class Process:
    def __init__(self, args, environment, directory):
        self.process = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=subprocess.STDOUT, text=True, errors="replace", env=environment,
                                        start_new_session=True, cwd=directory)
        self.directory = directory.resolve()
        self.log = None
        self.lines = queue.Queue()
        self.tail = deque(maxlen=30)
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()

    def read(self):
        for line in self.process.stdout:
            line = line.rstrip()
            self.tail.append(line)
            if line.startswith("Redirecting log output to "):
                candidate = Path(line.removeprefix("Redirecting log output to ")).resolve()
                if candidate.parent == self.directory and re.fullmatch(r"Moonlight-\d+\.log", candidate.name):
                    self.log = candidate
            self.lines.put(line)
        self.lines.put(None)

    def log_lines(self):
        if self.log is None:
            return []
        try:
            return self.log.read_text(errors="replace").splitlines()
        except OSError:
            return []

    def expect(self, expression, timeout, include_seen=False):
        if include_seen:
            for line in self.tail.copy():
                if match := re.search(expression, line):
                    return match
        deadline = time.monotonic() + timeout
        while (remaining := deadline - time.monotonic()) > 0:
            try:
                line = self.lines.get(timeout=min(remaining, 0.2))
                if line is not None and (match := re.search(expression, line)):
                    return match
            except queue.Empty:
                line = ""
            for recent in self.log_lines():
                if match := re.search(expression, recent):
                    return match
            if line is None:
                break
        raise RuntimeError(f"Did not observe {expression!r}.\n" + "\n".join([*self.tail, *self.log_lines()[-30:]]))

    def send(self, command):
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()

    def success(self, timeout):
        code = self.process.wait(timeout=timeout)
        self.reader.join(timeout=1)
        if code:
            raise RuntimeError(f"Process exited with {code}.\n" + "\n".join(self.tail))

    def close_mac_window(self):
        if self.process.poll() is not None:
            return
        # A native quit allows Qt to finish writing its portable paired identity.
        action = ("import AppKit; import Darwin; "
                  "let pid = pid_t(CommandLine.arguments.last!)!; "
                  "exit(NSRunningApplication(processIdentifier: pid)?.terminate() == true ? 0 : 1)")
        try:
            subprocess.run(["xcrun", "swift", "-e", action, str(self.process.pid)], check=True, timeout=12)
            self.process.wait(timeout=8)
        except (OSError, subprocess.SubprocessError):
            self.close()

    def close(self):
        if self.process.poll() is not None:
            return
        try:
            os.killpg(self.process.pid, signal.SIGTERM)
        except (ProcessLookupError, PermissionError):
            self.process.terminate()
        try:
            self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(self.process.pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError):
                self.process.kill()
            self.process.wait()


def available_loopback_port(address, family):
    for _ in range(32):
        port = 41000 + secrets.randbelow(5000)
        try:
            with ExitStack() as stack:
                for transport, offsets in ((socket.SOCK_STREAM, (-5, 0, 21, 22)), (socket.SOCK_DGRAM, (9, 10, 11))):
                    for offset in offsets:
                        listener = stack.enter_context(socket.socket(family, transport))
                        listener.bind((address, port + offset))
            return port
        except OSError:
            continue
    raise RuntimeError("Could not allocate an isolated loopback port range.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("--port", type=int, help="port for the temporary Host (headless tests choose an isolated port)")
    parser.add_argument("--headless", action="store_true", help="decode synthetic video without a desktop display")
    client_route = parser.add_mutually_exclusive_group()
    client_route.add_argument("--shared-rust-client", action="store_true",
                              help="verify the shared Rust client transport with synthetic H.264 or HEVC SDR and stereo PCM")
    client_route.add_argument("--shared-rust-fallback", action="store_true",
                              help="request the shared Rust client and verify compatibility playback for an unsupported mode")
    parser.add_argument("--ipv6", action="store_true", help="run the Host and Client over IPv6 loopback")
    parser.add_argument("--codec", choices=("h264", "hevc", "av1"), default="h264")
    parser.add_argument("--verify-hdr", action="store_true",
                        help="verify authenticated HDR signaling and decode a synthetic HEVC Main10 PQ stream")
    parser.add_argument("--verify-yuv444", action="store_true",
                        help="verify HEVC RExt and decode actual YUV 4:4:4 at 8-bit, or 10-bit with --verify-hdr")
    parser.add_argument("--display-id", type=int, help="capture a specific active macOS display")
    parser.add_argument("--verify-audio", action="store_true",
                        help="verify decoded synthetic audio in headless mode, or play a brief quiet stereo system test tone")
    parser.add_argument("--audio-config", choices=("stereo", "5.1-surround", "7.1-surround"), default="stereo",
                        help="request and verify the exact surround layout with the headless fixture")
    parser.add_argument("--verify-device-management", action="store_true",
                        help="disable, re-enable, and revoke the temporary paired client")
    parser.add_argument("--verify-session-management", action="store_true",
                        help="check active-session details and disconnect the temporary stream")
    parser.add_argument("--verify-session-guardian", action="store_true",
                        help="observe the automatic cleanup of a disconnected loopback stream")
    parser.add_argument("--verify-protected-access", action="store_true",
                        help="use temporary protected approvals and reject a replayed streaming lease")
    parser.add_argument("--verify-physical-display-mode", action="store_true",
                        help="change a synthetic physical output and verify restoration on disconnect")
    parser.add_argument("--verify-virtual-displays", action="store_true",
                        help="create, capture and remove synthetic virtual outputs, including disconnect cleanup")
    parser.add_argument("--verify-virtual-display-mode", action="store_true",
                        help="verify combined virtual desktop and encoder resize, rollback, and single-mode fallback")
    args = parser.parse_args()
    av1 = args.codec == "av1"
    helpers = args.bundle.resolve() / "Contents/Helpers"
    host = helpers / "PiuLinkHost.app/Contents/MacOS"
    client = helpers / "PiuLinkStream.app/Contents/MacOS/PiuLinkStream"
    if args.headless and (args.display_id is not None or args.port in (47989, 48989)):
        parser.error("Headless loopback uses synthetic video and audio on a nondefault port.")
    shared_mode = not av1 and not args.verify_hdr and not args.verify_yuv444 and args.audio_config == "stereo"
    if args.shared_rust_client and (not args.headless or not shared_mode):
        parser.error("The shared Rust client test requires --headless with H.264 or HEVC SDR and stereo.")
    if args.shared_rust_fallback and (not args.headless or shared_mode):
        parser.error("The shared Rust fallback test requires --headless with AV1, HDR, 4:4:4, or surround.")
    if av1 and not args.headless:
        parser.error("AV1 Main8 verification requires --headless.")
    if args.verify_hdr and (not args.headless or args.codec != "hevc"):
        parser.error("HDR verification requires --headless and --codec hevc.")
    if args.verify_yuv444 and (not args.headless or args.codec != "hevc"):
        parser.error("4:4:4 verification requires --headless --codec hevc.")
    if not args.headless and args.audio_config != "stereo":
        parser.error("Surround verification requires --headless.")
    audio_channels = {"stereo": 2, "5.1-surround": 6, "7.1-surround": 8}[args.audio_config]
    verify_headless_audio = args.verify_audio or args.shared_rust_client or audio_channels > 2
    if args.verify_protected_access and not args.headless:
        parser.error("Protected-access verification requires --headless and a temporary profile.")
    if args.verify_session_guardian and (not args.headless or not args.verify_protected_access):
        parser.error("Session guardian verification requires --headless and --verify-protected-access.")
    if args.verify_physical_display_mode and not args.verify_protected_access:
        parser.error("Physical mode verification requires --headless and --verify-protected-access.")
    if args.verify_virtual_displays and not args.verify_protected_access:
        parser.error("Virtual display verification requires --headless and --verify-protected-access.")
    if args.verify_virtual_display_mode and not args.verify_virtual_displays:
        parser.error("Virtual mode verification requires --verify-virtual-displays.")
    address, family = ("::1", socket.AF_INET6) if args.ipv6 else ("127.0.0.1", socket.AF_INET)
    port = args.port if args.port is not None else available_loopback_port(address, family) if args.headless else 48989
    if not 1024 <= port <= 65500:
        parser.error("The Host port must be between 1024 and 65500.")
    endpoint = f"[{address}]" if args.ipv6 else address
    endpoint = f"{endpoint}:{port}"
    processes = []
    with tempfile.TemporaryDirectory(prefix="piulink-loopback-") as temporary:
        home = Path(temporary)
        (home / "Library/Preferences").mkdir(parents=True)
        (home / "portable.dat").touch()
        env = dict(os.environ, HOME=temporary, CFFIXED_USER_HOME=temporary,
                   XDG_CONFIG_HOME=str(home / "config"), XDG_DATA_HOME=str(home / "data"),
                   SDL_AUDIODRIVER="dummy")
        env.pop("PIULINK_MAC_RUST_CLIENT", None)
        env.pop("PIULINK_TEST_HEADLESS_HDR", None)
        if args.verify_hdr:
            env["PIULINK_TEST_HEADLESS_HDR"] = "1"
        env.pop("PIULINK_TEST_HEADLESS_YUV444", None)
        if args.verify_yuv444:
            env["PIULINK_TEST_HEADLESS_YUV444"] = "1"
        env.pop("PIULINK_TEST_HEADLESS_AV1", None)
        env.pop("PIULINK_TEST_HEADLESS_AV1_CAPTURE", None)
        if av1:
            env["PIULINK_TEST_HEADLESS_AV1"] = "1"
            env["PIULINK_TEST_HEADLESS_AV1_CAPTURE"] = str(host / "PiuLinkCapture")
        mode_state = home / "fixture-display-mode"
        env.pop("PIULINK_TEST_PHYSICAL_MODE_STATE", None)
        if args.verify_physical_display_mode:
            mode_state.write_text("1", encoding="utf-8")
            env["PIULINK_TEST_PHYSICAL_MODE_STATE"] = str(mode_state)
        virtual_root = home / "fixture-virtual-displays"
        env.pop("PIULINK_TEST_VIRTUAL_DISPLAY_ROOT", None)
        if args.verify_virtual_displays:
            virtual_root.mkdir(mode=0o700)
            virtual_helper = home / "PiuLinkVirtualDisplay"
            shutil.copyfile(Path(__file__).with_name("HeadlessVirtualDisplay.py"), virtual_helper)
            virtual_helper.chmod(0o700)
            env["PIULINK_TEST_VIRTUAL_DISPLAY_ROOT"] = str(virtual_root)
        capture = host / "PiuLinkCapture"
        if args.headless:
            capture = home / "PiuLinkHeadlessCapture"
            subprocess.run(["xcrun", "swiftc", "-O", "-parse-as-library",
                            Path(__file__).with_name("HeadlessCapture.swift"), "-o", capture],
                           check=True, timeout=90)
        try:
            displays = json.loads(subprocess.check_output([capture, "--list-displays"], timeout=8, env=env))
        except (OSError, subprocess.SubprocessError, ValueError):
            parser.error("Cannot enumerate the capture helper's displays.")
        if not isinstance(displays, list) or not displays:
            parser.error("No active desktop display. Unlock the Mac or use --headless.")
        if args.display_id is not None and not any(
            isinstance(display, dict) and display.get("id") == args.display_id for display in displays
        ):
            parser.error("The requested display is not active.")

        def launch(*command, qt_command=False, display_lease=None):
            environment = dict(env)
            if qt_command:
                environment.update(TMPDIR=temporary, PIULINK_QT_HEADLESS="1")
                environment.pop("PIULINK_DISPLAY_LEASE", None)
                if display_lease is not None:
                    environment["PIULINK_DISPLAY_LEASE"] = display_lease
            if qt_command and args.headless:
                environment.update(QT_QPA_PLATFORM="offscreen", QT_QUICK_BACKEND="software",
                                   SDL_VIDEODRIVER="dummy")
                environment["PIULINK_TEST_HEADLESS_LOOPBACK"] = "1"
                if args.shared_rust_client or args.shared_rust_fallback:
                    environment["PIULINK_MAC_RUST_CLIENT"] = "1"
            process = Process(command, environment, home)
            processes.append(process)
            return process

        display = ["--display-id", str(args.display_id)] if args.display_id is not None else []
        test_mode = ["--headless-capture"] if args.headless else []
        if args.verify_virtual_displays:
            test_mode.extend(("--virtual-displays", "true"))
        server = launch(host / "PiuLinkHost", "--profile", home / "host", "--capture", capture,
                        "--bind", address, "--port", str(port),
                        "--name", f"PiuLink Loopback {secrets.token_hex(4)}", *display, *test_mode)
        try:
            server.expect(r"^Host ready: ", 30)
            info = read_server_info(address, port)
            host_id = info.findtext("uniqueid") or ""
            if not host_id:
                raise RuntimeError("Host did not advertise its uniqueid.")
            if args.verify_yuv444 or av1:
                bit_depth, required_codec = (10, 0x100000) if args.verify_hdr else (8, 0x80000)
                capability = f"{bit_depth}-bit HEVC RExt 4:4:4"
                if av1:
                    required_codec = 0x10000
                    capability = "AV1 Main8"
                try:
                    codecs = int(info.findtext("ServerCodecModeSupport") or "0", 10)
                except ValueError as error:
                    raise RuntimeError("Host advertised an invalid video codec mask.") from error
                if codecs < 0 or not (codecs & required_codec):
                    raise RuntimeError(f"Host did not advertise {capability}.")
            if args.verify_virtual_displays:
                request = str(uuid.uuid4())
                server.send(f"virtual-create {request} 1920 1080 60")
                created = json.loads(server.expect(rf"^Virtual displays reply {request} (.+)$", 8)[1])
                owner_files = set(virtual_root.glob("virtual-*.json"))
                if created.get("ok") is not True or len(owner_files) != 1:
                    raise RuntimeError(f"The local owner could not create a synthetic display: {created}")
            from host_loopback_access import ProtectedAccess
            display_id = displays[0]["id"]
            protected_access = ProtectedAccess(server, home, port, display_id, address)
            if args.verify_protected_access:
                first_lease = protected_access.verify_and_prepare(host_id, port)
                print("Protected Host rejected denied or reused approval and accepted a one-time permit", flush=True)
            else:
                first_lease = protected_access.authorize_and_enroll(host_id, port)
            browser = launch(client, "list", endpoint, qt_command=True)
            browser.success(25)
            if any(line.strip() == "Desktop" for line in browser.tail):
                print("Device access enrollment and authenticated Desktop listing passed", flush=True)
            elif args.headless:
                raise RuntimeError("The paired Client did not list the Host's Desktop app.")
            else:
                print("Device access enrollment passed. The Qt list command returned early; testing Desktop launch directly.",
                      flush=True)

            codec, expected_slice = {"h264": ("H.264", "AVC"), "hevc": ("HEVC", "HEVC"), "av1": ("AV1", None)}[args.codec]
            def start_desktop():
                nonlocal first_lease
                lease = first_lease
                first_lease = None
                if lease is None:
                    lease = protected_access.prepare()
                decoder = ["--video-decoder", "software", "--no-vsync", "--no-frame-pacing",
                           "--audio-config", args.audio_config] if args.headless else []
                hdr = ["--hdr"] if args.verify_hdr else ["--no-hdr"] if av1 else []
                chroma = ["--yuv444" if args.verify_yuv444 else "--no-yuv444"] if args.headless else []
                process = launch(client, "stream", endpoint, "Desktop", "--720", "--fps", "30",
                                 "--video-codec", codec, "--display-mode", "windowed", "--no-quit-after",
                                 *decoder, *hdr, *chroma, qt_command=True, display_lease=lease)
                server.expect(r"^Streaming to ", 40)
                if args.headless:
                    process.expect(r"^PIULINK_TEST_HEADLESS_FRAME_DECODED$", 20)
                if args.shared_rust_client:
                    process.expect(r"PiuLink shared Rust client stream started", 12, include_seen=True)
                else:
                    if args.shared_rust_fallback:
                        process.expect(r"PiuLink compatibility client selected", 12, include_seen=True)
                    process.expect(r"Received first video packet", 20)
                    if expected_slice is not None:
                        process.expect(f"Rust Annex B first reference slice: {expected_slice}", 20)
                if args.headless:
                    server.expect(r"^PIULINK_TEST_HEADLESS_INPUT_RECEIVED$", 12)
                    if av1:
                        process.expect(r"^PIULINK_TEST_HEADLESS_AV1_FRAME_DECODED$", 12, include_seen=True)
                    if verify_headless_audio:
                        channel_suffix = "" if audio_channels == 2 else f" {audio_channels}"
                        process.expect(rf"^PIULINK_TEST_HEADLESS_AUDIO_DECODED{channel_suffix}$", 12, include_seen=True)
                    if args.verify_hdr:
                        process.expect(r"^PIULINK_TEST_HEADLESS_HDR_CONTROL$", 12, include_seen=True)
                        process.expect(r"^PIULINK_TEST_HEADLESS_HDR_FRAME_DECODED$", 12, include_seen=True)
                    if args.verify_yuv444:
                        process.expect(r"^PIULINK_TEST_HEADLESS_YUV444_FRAME_DECODED$", 12, include_seen=True)
                return process, lease

            playback, lease = start_desktop()
            if args.headless:
                if av1:
                    print("Loopback Client decoded AV1 Main profile 8-bit planar YUV 4:2:0 video", flush=True)
                else:
                    print(f"Loopback Client decoded synthetic {codec} video from the packaged Rust Host", flush=True)
                print("Host received the Client's authenticated synthetic mouse movement", flush=True)
                if verify_headless_audio:
                    print(f"Loopback Client decoded distinct tones in all {audio_channels} {args.audio_config} channels without audio output",
                          flush=True)
                if args.verify_hdr:
                    print("Client received authenticated HDR control and decoded 10-bit BT.2020 PQ video", flush=True)
                if args.verify_yuv444:
                    print(f"Client decoded {bit_depth}-bit HEVC RExt with three full-resolution YUV 4:4:4 planes", flush=True)
            else:
                print(f"Loopback Client received and parsed the bundled Rust Host's {codec} desktop stream", flush=True)
            if args.verify_audio and not args.headless:
                tone = home / "loopback-tone.wav"
                frames = array("h", (
                    int(500 * math.sin(2 * math.pi * frequency * sample / 48000))
                    for sample in range(48000 * 2)
                    for frequency in (719, 1193)
                ))
                with wave.open(str(tone), "wb") as output:
                    output.setparams((2, 2, 48000, 0, "NONE", "not compressed"))
                    output.writeframes(frames.tobytes())
                subprocess.run(["/usr/bin/afplay", tone], check=True, timeout=5)
                playback.expect(r"Received first audio packet", 12)
                print("Loopback Client received system audio packets", flush=True)

            def session_reply(command, target=""):
                request = str(uuid.uuid4())
                server.send(f"{command} {request} {target}".rstrip())
                return json.loads(server.expect(rf"^Session reply {request} (.+)$", 12)[1])

            if args.verify_session_guardian:
                reply = session_reply("session-guardian", "true")
                preference = home / "host/session-guardian.json"
                if not reply.get("ok") or reply.get("guardianEnabled") is not True or json.loads(preference.read_text()) is not True:
                    raise RuntimeError(f"Host did not enable the session guardian: {reply}")
                active = reply.get("session")
                if not active or active["phase"] != "streaming":
                    raise RuntimeError("Enabling the guardian affected the active session")
                playback.close()
                deadline = time.monotonic() + 20
                while time.monotonic() < deadline:
                    overview = session_reply("session")
                    if overview.get("retainedSessionId") == active["id"]:
                        break
                    time.sleep(0.2)
                else:
                    raise RuntimeError(f"Disconnected session was never retained: {overview}")
                observed_at = time.monotonic()
                server.expect(rf"^Session guardian released {active['id']}$", 14)
                elapsed = time.monotonic() - observed_at
                if elapsed < 11.5 or session_reply("session").get("retainedSessionId") is not None:
                    raise RuntimeError(f"Guardian did not clear the matching retained session after its grace period: {elapsed:.2f}s")
                print(f"Session guardian cleared the same retained session after {elapsed:.2f}s", flush=True)
                disabled = session_reply("session-guardian", "false")
                if not disabled.get("ok") or json.loads(preference.read_text()) is not False:
                    raise RuntimeError(f"Host could not disable and save the session guardian: {disabled}")
                playback, lease = start_desktop()
                new_session = session_reply("session")
                if new_session.get("guardianEnabled") is not False or new_session["session"]["id"] == active["id"]:
                    raise RuntimeError(f"Host did not create a new independent session: {new_session}")
                print("Disabling the guardian and reconnecting after cleanup passed", flush=True)

            if args.verify_session_management or args.verify_protected_access:
                overview = session_reply("session")
                active = overview.get("session")
                if not overview.get("ok") or active is None or active["phase"] != "streaming":
                    raise RuntimeError(f"Host did not report the live stream: {overview}")
                if args.verify_session_management:
                    stale = session_reply("disconnect-session", str(uuid.uuid4()))
                    if stale.get("ok") or session_reply("session").get("session") != active:
                        raise RuntimeError("A stale disconnect request affected the current stream")
                if args.verify_physical_display_mode:
                    protected_access.verify_physical_display_mode(lease)
                    if mode_state.read_text(encoding="utf-8") != "2":
                        raise RuntimeError("The fixture did not apply the acknowledged physical mode.")
                if args.verify_virtual_displays:
                    protected_access.verify_virtual_displays(lease, virtual_root if args.verify_virtual_display_mode else None)
                    if len(set(virtual_root.glob("virtual-*.json")) - owner_files) != 1:
                        raise RuntimeError("The fixture should retain one temporary output before disconnect.")
                stopped = session_reply("disconnect-session", active["id"])
                if not stopped.get("ok") or stopped.get("session") is not None:
                    raise RuntimeError(f"Host did not disconnect the selected session: {stopped}")
                playback.close()
                if args.verify_physical_display_mode:
                    for _ in range(40):
                        if mode_state.read_text(encoding="utf-8") == "1":
                            break
                        time.sleep(0.1)
                    else:
                        raise RuntimeError("The fixture did not restore the original physical mode.")
                    print("Authenticated physical display mode and encoder changed; disconnect restored the fixture", flush=True)
                if args.verify_virtual_displays:
                    for _ in range(40):
                        if set(virtual_root.glob("virtual-*.json")) == owner_files:
                            break
                        time.sleep(0.1)
                    else:
                        raise RuntimeError("Disconnect did not remove only the session's virtual output.")
                    print("Authenticated virtual display creation, capture, removal and disconnect cleanup passed", flush=True)
                    if args.verify_virtual_display_mode:
                        print("Virtual desktop and encoder resized together, with rollback and single-mode fallback", flush=True)
                if args.verify_protected_access:
                    protected_access.verify_consumed(lease)
                    print("Host rejected replay of the lease consumed by the protected stream", flush=True)
                if args.verify_session_management or args.verify_device_management:
                    playback, lease = start_desktop()
                    restarted = session_reply("session").get("session")
                    if not restarted or restarted["id"] == active["id"]:
                        raise RuntimeError("The next stream did not receive its own session ID")
                    if args.verify_session_management:
                        print("Session overview, stale disconnect protection, and reconnect passed", flush=True)

            if args.verify_device_management:
                def devices(command, target=""):
                    request = str(uuid.uuid4())
                    server.send(f"{command} {request} {target}".rstrip())
                    response = json.loads(server.expect(rf"^Device reply {request} (.+)$", 12)[1])
                    if not response.get("ok"):
                        raise RuntimeError(f"Host rejected {command}: {response}")
                    return response["devices"]

                def require_idle():
                    if read_server_info(address, port).findtext("currentgame") != "0":
                        raise RuntimeError("Host still reports an active stream after device access changed")

                paired = devices("devices")
                if len(paired) != 1 or paired[0].get("enabled") is not True:
                    raise RuntimeError("Expected one enabled device after device access enrollment")
                device = paired[0]["id"]
                disabled = devices("device-enabled", f"{device} false")
                if disabled != [dict(paired[0], enabled=False)]:
                    raise RuntimeError("Host did not preserve the disabled pairing")
                require_idle()
                playback.close()
                if devices("device-enabled", f"{device} true") != paired:
                    raise RuntimeError("Host did not re-enable the original pairing")
                start_desktop()
                if devices("unpair", device):
                    raise RuntimeError("Host retained the revoked pairing")
                require_idle()
                print("Device disable, re-enable, and revoke passed on live loopback streams", flush=True)
        except (RuntimeError, subprocess.TimeoutExpired) as error:
            raise RuntimeError(f"{error}\nHost log:\n" + "\n".join(server.tail)) from error
        finally:
            for process in reversed(processes[1:]):
                process.close()
            try:
                if server.process.poll() is None:
                    server.send("quit")
                    server.success(8)
            finally:
                server.close()


if __name__ == "__main__":
    main()
