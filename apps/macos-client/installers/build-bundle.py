"""Build the native macOS PiuLink bundle with independent Rust Host and Client helpers."""

import argparse
from datetime import datetime, timezone
import json
from pathlib import Path
import platform
import plistlib
import shutil
import struct
import subprocess
import tempfile
import time
import uuid
import xml.etree.ElementTree as ET

import svt_av1
from mac_app_icon import ICON_NAME, build_app_icon

INSTALLERS = Path(__file__).resolve().parent
ROOT = INSTALLERS.parents[2]
HOST = ROOT / "engines/rust/integration/macos-host"
PROJECT = INSTALLERS.parent / "src/PiuLink.Mac/PiuLink.Mac.csproj"
RUNTIMES = {"osx-arm64": "arm64", "osx-x64": "x86_64"}
HOST_ID = "labs.atipiu.piulink.mac.host"
VIRTUAL_HID = "com.apple.developer.hid.virtual.device"
CLIENT_SYMBOLS = {
    "_pl_audio_recover", "_pl_block_readiness", "_pl_frame_stage",
    "_pl_nal_fragment_policy", "_pl_rtsp_parse", "_pl_video_recover",
    "_pl_client_engine_start", "_pl_client_engine_request_idr",
}


MACHO_MAGIC = {
    b"\xfe\xed\xfa\xce", b"\xce\xfa\xed\xfe",
    b"\xfe\xed\xfa\xcf", b"\xcf\xfa\xed\xfe",
    b"\xca\xfe\xba\xbe", b"\xbe\xba\xfe\xca",
    b"\xca\xfe\xba\xbf", b"\xbf\xba\xfe\xca",
}


def run(*args):
    subprocess.run(args, check=True)


def sign(path, identity, *options, hardened_runtime=False):
    flags = ["--force"]
    if identity == "-":
        flags.append("--timestamp=none")
    else:
        flags.append("--timestamp")
        if hardened_runtime:
            flags.extend(["--options", "runtime"])
    run("codesign", *flags, "--sign", identity, *options, path)


def write_entitlements(path, data):
    with path.open("wb") as stream:
        plistlib.dump(data, stream)
    return path


def sign_bundle_inside_out(bundle_path, identity, bundle_entitlements=None, hardened_runtime=False):
    """Sign nested Mach-O libraries, frameworks, and finally the app bundle without --deep."""
    executable_dir = bundle_path / "Contents/MacOS"
    machos = [
        p for p in bundle_path.rglob("*")
        if p.is_file() and not p.is_symlink() and is_macho(p) and p.parent != executable_dir
    ]
    for item in sorted(machos, key=lambda p: len(p.parts), reverse=True):
        sign(item, identity, hardened_runtime=hardened_runtime)
    frameworks = sorted(
        (p for p in bundle_path.rglob("*.framework") if p.is_dir() and not p.is_symlink()),
        key=lambda p: len(p.parts),
        reverse=True,
    )
    for fw in frameworks:
        sign(fw, identity, hardened_runtime=hardened_runtime)
    extra = ["--entitlements", bundle_entitlements] if bundle_entitlements is not None else []
    sign(bundle_path, identity, *extra, hardened_runtime=hardened_runtime)


def is_macho(path):
    try:
        with path.open("rb") as binary:
            return binary.read(4) in MACHO_MAGIC
    except OSError:
        return False


def strip_macho_debug(path):
    if is_macho(path):
        subprocess.run(["xcrun", "strip", "-S", str(path)], capture_output=True)


def thin_and_strip_macho(root, arch):
    """Keep only the target slice and strip debug symbols before codesigning."""
    for path in root.rglob("*"):
        if not path.is_file() or path.is_symlink() or not is_macho(path):
            continue
        info = subprocess.run(["xcrun", "lipo", "-info", str(path)], capture_output=True, text=True)
        if info.returncode == 0 and "Architectures in the fat file:" in info.stdout:
            arches = info.stdout.rsplit(":", 1)[-1].split()
            if arch in arches and len(arches) > 1:
                thinned = path.with_name(f".{path.name}.thin.{arch}")
                try:
                    run("xcrun", "lipo", "-thin", arch, str(path), "-output", str(thinned))
                    shutil.copymode(path, thinned)
                    thinned.replace(path)
                finally:
                    thinned.unlink(missing_ok=True)
        strip_macho_debug(path)


def prune_qt_bloat(root):
    """Remove headers, debug bundles, static archives, and qmake metadata before thinning/signing."""
    for candidate in sorted(root.rglob("*"), key=lambda p: len(p.parts), reverse=True):
        if candidate.name == "Headers" or candidate.suffix in (".dSYM", ".prl", ".a", ".debug"):
            if candidate.is_symlink() or candidate.is_file():
                candidate.unlink(missing_ok=True)
            elif candidate.is_dir():
                shutil.rmtree(candidate, ignore_errors=True)


def gamepad_profile_entitlements(profile):
    if not isinstance(profile, dict) or not isinstance(profile.get("Entitlements"), dict):
        raise ValueError("The Host provisioning profile has no valid entitlements dictionary.")
    entitlements = profile.get("Entitlements", {})
    app_id = entitlements.get("com.apple.application-identifier")
    teams = profile.get("TeamIdentifier", [])
    prefixes = profile.get("AppIdentifierPrefix", teams)
    expires = profile.get("ExpirationDate")
    certificates = profile.get("DeveloperCertificates")
    if (entitlements.get(VIRTUAL_HID) is not True
            or not isinstance(app_id, str)
            or not isinstance(prefixes, list)
            or not any(isinstance(prefix, str) and app_id == f"{prefix}.{HOST_ID}" for prefix in prefixes)
            or not isinstance(expires, datetime)
            or expires.replace(tzinfo=timezone.utc) <= datetime.now(timezone.utc)
            or not isinstance(certificates, list)
            or not certificates
            or not all(isinstance(certificate, bytes) for certificate in certificates)):
        raise ValueError(f"Expected an unexpired provisioning profile for {HOST_ID} with the virtual HID entitlement.")
    result = {VIRTUAL_HID: True, "com.apple.application-identifier": app_id}
    if (team := entitlements.get("com.apple.developer.team-identifier")) is not None:
        if not isinstance(teams, list) or team not in teams:
            raise ValueError("The Host provisioning profile has conflicting team identifiers.")
        result["com.apple.developer.team-identifier"] = team
    return result


def sign_host(bundle, identity, gamepad_profile):
    if gamepad_profile is None:
        sign(bundle, identity)
        return
    profile_path, profile, entitlements = gamepad_profile
    shutil.copy2(profile_path, bundle / "Contents/embedded.provisionprofile")
    with tempfile.TemporaryDirectory(prefix="piulink-host-sign-") as staging:
        staging = Path(staging)
        entitlement_file = staging / "host.entitlements"
        entitlement_file.write_bytes(plistlib.dumps(entitlements))
        sign(bundle, identity, "--entitlements", entitlement_file)
        certificate_prefix = staging / "signing-cert"
        run("codesign", "-d", f"--extract-certificates={certificate_prefix}", bundle)
        if (staging / "signing-cert0").read_bytes() not in profile["DeveloperCertificates"]:
            raise ValueError("The Host provisioning profile does not authorize the selected signing identity.")


def app_info(bundle, executable, identifier, name, version, minimum, **extra):
    with (bundle / "Contents/Info.plist").open("wb") as plist:
        plistlib.dump(dict(
            CFBundleExecutable=executable, CFBundleIdentifier=identifier,
            CFBundleName=name, CFBundleDisplayName=name, CFBundlePackageType="APPL",
            CFBundleVersion=version, CFBundleShortVersionString=version,
            CFBundleInfoDictionaryVersion="6.0", LSMinimumSystemVersion=minimum,
            NSHighResolutionCapable=True, **extra,
        ), plist)


def check_receiver(bundle, architectures):
    executable = bundle / "Contents/MacOS/PiuLinkStream"
    for arch in architectures:
        run("xcrun", "lipo", executable, "-verify_arch", arch)
        symbols = subprocess.check_output(["xcrun", "nm", "-arch", arch, "-gUj", executable], text=True)
        if not CLIENT_SYMBOLS.issubset(symbols.splitlines()):
            raise RuntimeError(f"Rust receiver symbols missing from {arch}: {executable}")
    if platform.machine() in architectures:
        run(executable, "--help")


def give_apphost_build_uuid(executable):
    # .NET publishes the SDK template's LC_UUID unchanged. macOS uses this UUID
    # for Local Network attribution, so give each packaged app its own UUID.
    mach_header = struct.Struct("<8I")
    load_command = struct.Struct("<2I")
    mh_magic_64, lc_uuid = 0xFEEDFACF, 0x1B
    with executable.open("r+b") as binary:
        magic, _, _, _, count, size, _, _ = mach_header.unpack(binary.read(mach_header.size))
        if magic != mh_magic_64:
            raise RuntimeError(f"Expected a thin 64-bit Mach-O executable: {executable}")
        end = mach_header.size + size
        offset = mach_header.size
        for _ in range(count):
            if offset + load_command.size > end:
                break
            binary.seek(offset)
            command, length = load_command.unpack(binary.read(load_command.size))
            if length < load_command.size or offset + length > end:
                break
            if command == lc_uuid and length == load_command.size + 16:
                binary.write(uuid.uuid4().bytes)
                return
            offset += length
    raise RuntimeError(f"Missing valid LC_UUID in {executable}")


def build_capture(bundle, capture, arch, identity):
    library = capture.with_name(svt_av1.LIBRARY)
    notices = bundle / "Contents/Resources/ThirdParty/SVT-AV1"
    with tempfile.TemporaryDirectory(prefix="piulink-av1-") as temporary:
        scratch = Path(temporary)
        headers = svt_av1.stage(arch, scratch, library, notices)
        wrapper = scratch / "Av1Encoder.o"
        target = f"{arch}-apple-macosx13.0"
        includes = (f"-I{headers.parent}", f"-I{headers}")
        run("xcrun", "clang", "-target", target, "-std=c11", "-O2", *includes,
            "-c", HOST / "Av1Encoder.c", "-o", wrapper)
        run("xcrun", "swiftc", "-swift-version", "6", "-target", target, "-parse-as-library", "-O", "-D", "PIULINK_AV1",
            "-Xcc", includes[0], "-Xcc", includes[1], "-import-objc-header", HOST / "Av1Encoder.h",
            HOST / "Capture.swift", HOST / "Av1Capture.swift", wrapper,
            "-L", library.parent, "-lSvtAv1Enc", "-o", capture)
    if svt_av1.INSTALL_NAME not in svt_av1.load_commands(capture):
        raise RuntimeError("PiuLinkCapture is missing its local SVT-AV1 library reference.")
    strip_macho_debug(library)
    strip_macho_debug(capture)
    sign(library, identity)
    sign(capture, identity, "--identifier", "labs.atipiu.piulink.mac.capture")
    run("codesign", "--verify", "--strict", library)
    run("codesign", "--verify", "--strict", capture)


def build_host(bundle, version, arch, cargo_output, identity, gamepad_profile, preview_virtual_displays, opus_archive):
    target = f"{'aarch64' if arch == 'arm64' else arch}-apple-darwin"
    binaries = bundle / "Contents/MacOS"
    binaries.mkdir(parents=True)
    run("cargo", "build", "--manifest-path", ROOT / "engines/rust/host/Cargo.toml", "--release", "--locked",
        "--target", target, "--target-dir", cargo_output, "--bin", "piulink-stream-host")
    run("cargo", "build", "--manifest-path", HOST / "Cargo.toml", "--release", "--locked",
        "--target", target, "--target-dir", cargo_output, "--bin", "PiuLinkDirectoryTransfer")
    host = binaries / "PiuLinkHost"
    directory_transfer = binaries / "PiuLinkDirectoryTransfer"
    capture = binaries / "PiuLinkCapture"
    audio = binaries / "PiuLinkAudioCapture"
    clipboard = binaries / "PiuLinkClipboard"
    microphone = binaries / "PiuLinkMicrophone"
    shutil.copy2(cargo_output / target / "release/piulink-stream-host", host)
    shutil.copy2(cargo_output / target / "release/PiuLinkDirectoryTransfer", directory_transfer)
    build_capture(bundle, capture, arch, identity)
    run("xcrun", "swiftc", "-swift-version", "6", "-target", f"{arch}-apple-macosx13.0",
        "-parse-as-library", "-O", HOST / "AudioCapture.swift", HOST / "SurroundCapture.swift", "-o", audio)
    run("xcrun", "swiftc", "-swift-version", "6", "-target", f"{arch}-apple-macosx12.0",
        "-parse-as-library", "-O", HOST / "Clipboard.swift", "-o", clipboard)
    run("xcrun", "swiftc", "-swift-version", "6", "-target", f"{arch}-apple-macosx13.0",
        "-parse-as-library", "-O", HOST / "Microphone.swift", "-o", microphone)
    app_info(bundle, "PiuLinkHost", HOST_ID, "PiuLink Host", version, "13.0",
             LSBackgroundOnly=True,
             NSAudioCaptureUsageDescription="Capture system audio from the default playback device for streaming.",
             NSBonjourServices=["_nvstream._tcp"],
             NSLocalNetworkUsageDescription="Stream this Mac to a paired device on your network.")
    for executable in (host, directory_transfer, capture, audio, clipboard, microphone):
        run("xcrun", "lipo", executable, "-verify_arch", arch)
    for binary_item in (host, directory_transfer, audio, clipboard, microphone):
        strip_macho_debug(binary_item)
    sign(audio, identity, "--identifier", "labs.atipiu.piulink.mac.audio-capture")
    if opus_archive is not None:
        opus = binaries / "libPiuLinkOpus.dylib"
        exports = ("encoder_create", "encoder_ctl", "encode_float", "encoder_destroy", "packet_pad")
        export_flags = [item for name in exports for item in ("-Xlinker", "-exported_symbol", "-Xlinker", "_opus_multistream_" + name)]
        run("xcrun", "clang", "-target", f"{arch}-apple-macos13.0", "-dynamiclib", "-Xlinker", "-force_load",
            "-Xlinker", opus_archive, "-install_name", "@loader_path/libPiuLinkOpus.dylib", *export_flags, "-o", opus)
        run("xcrun", "lipo", opus, "-verify_arch", arch)
        strip_macho_debug(opus)
        sign(opus, identity)
    sign(clipboard, identity, "--identifier", "labs.atipiu.piulink.mac.clipboard")
    sign(microphone, identity, "--identifier", "labs.atipiu.piulink.mac.microphone")
    sign(directory_transfer, identity, "--identifier", "labs.atipiu.piulink.mac.directory-transfer")
    if preview_virtual_displays:
        virtual_display = binaries / "PiuLinkVirtualDisplay"
        run("xcrun", "clang", "-target", f"{arch}-apple-macos13.0", "-fobjc-arc", "-fblocks", "-O2",
            "-framework", "CoreGraphics", "-framework", "Foundation", HOST / "VirtualDisplay.m", "-o", virtual_display)
        run("xcrun", "lipo", virtual_display, "-verify_arch", arch)
        strip_macho_debug(virtual_display)
        sign(virtual_display, identity, "--identifier", "labs.atipiu.piulink.mac.virtual-display")
    # Give macOS a stable bundle identifier for the Host's privacy permissions.
    sign_host(bundle, identity, gamepad_profile)
    run("codesign", "--verify", "--strict", bundle)
    if platform.machine() == arch:
        run(host, "--help")
        run(directory_transfer, "--help")
        run(capture, "--help")
        run(clipboard, "--help")
        run(microphone, "--help")
        if preview_virtual_displays:
            status = json.loads(subprocess.check_output([virtual_display, "--check"], timeout=5))
            if not isinstance(status, dict) or not isinstance(status.get("available"), bool):
                raise RuntimeError("The virtual display helper returned an invalid availability result.")


def run_hdiutil_with_retry(*args, attempts=6):
    cmd = ["hdiutil", *[str(a) for a in args]]
    for attempt in range(1, attempts + 1):
        res = subprocess.run(cmd)
        if res.returncode == 0:
            return
        if attempt == attempts:
            raise subprocess.CalledProcessError(res.returncode, cmd)
        time.sleep(3 * attempt)


def create_dmg(bundle, dmg_path):
    """Build a compressed drag-and-drop disk image preserving .app symlinks and signatures."""
    dmg_path.unlink(missing_ok=True)
    with tempfile.TemporaryDirectory(prefix="piulink-dmg-", dir=dmg_path.parent) as staging:
        stage = Path(staging)
        volume = stage / "volume"
        volume.mkdir()
        run("ditto", bundle, volume / bundle.name)
        (volume / "Applications").symlink_to("/Applications")
        temp_dmg = stage / dmg_path.name
        run_hdiutil_with_retry(
            "create", "-volname", "PiuLink", "-srcfolder", str(volume),
            "-ov", "-format", "ULMO", str(temp_dmg),
        )
        time.sleep(2)
        run_hdiutil_with_retry("verify", str(temp_dmg))
        temp_dmg.replace(dmg_path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--runtime", action="append", choices=RUNTIMES,
                        help="repeat to build multiple architectures (default: both)")
    parser.add_argument("--receiver-bundle", type=Path,
                        help="reuse a previously built PiuLinkStream.app with the required Rust symbols")
    parser.add_argument("--opus-archive", type=Path,
                        help="pinned Moonlight libopus.a to enable Host surround when reusing a receiver bundle")
    parser.add_argument("--sign-identity", default="-",
                        help="local codesign identity (defaults to an ad hoc signature)")
    parser.add_argument("--bundle-id", default="labs.atipiu.piulink.mac",
                        help="CFBundleIdentifier for PiuLink.app (default: labs.atipiu.piulink.mac)")
    parser.add_argument("--app-store", action="store_true",
                        help="build a client-only sandboxed bundle for Mac App Store (omits PiuLinkHost.app and in-app updater)")
    parser.add_argument("--hardened-runtime", action="store_true",
                        help="enable Hardened Runtime (--options runtime) when signing with a non-ad-hoc identity")
    parser.add_argument("--provisioning-profile", type=Path,
                        help="Mac App Store provisioning profile to embed at Contents/embedded.provisionprofile")
    parser.add_argument("--installer-identity",
                        help="Apple Installer signing identity for productbuild .pkg output (used with --app-store)")
    parser.add_argument("--host-gamepad-profile", type=Path,
                        help="Apple provisioning profile authorizing virtual HID for the Host executable")
    parser.add_argument("--preview-virtual-displays", action="store_true",
                        help="include the experimental virtual display helper for direct-distribution builds")
    args = parser.parse_args()
    if platform.system() != "Darwin":
        parser.error("The native macOS Host and Client bundle must be built on macOS.")
    gamepad_profile = None
    if args.host_gamepad_profile is not None:
        if args.sign_identity == "-":
            parser.error("--host-gamepad-profile requires its approved --sign-identity.")
        profile_path = args.host_gamepad_profile.resolve()
        try:
            profile = plistlib.loads(subprocess.check_output(["security", "cms", "-D", "-i", profile_path]))
            gamepad_profile = profile_path, profile, gamepad_profile_entitlements(profile)
        except (ValueError, OSError, subprocess.CalledProcessError) as error:
            parser.error(str(error))
    output = args.output.resolve()
    runtimes = list(dict.fromkeys(args.runtime or RUNTIMES))
    for rid in runtimes:
        if (output / rid / "PiuLink.app").exists():
            parser.error(f"Choose a fresh output directory: {output / rid}")
    output.mkdir(parents=True, exist_ok=True)
    version = ET.parse(PROJECT).findtext("./PropertyGroup/Version")
    if not version:
        raise RuntimeError(f"Missing app version in {PROJECT}")
    opus_archive = args.opus_archive.resolve(strict=True) if args.opus_archive is not None else None
    if args.receiver_bundle:
        receiver = args.receiver_bundle.resolve()
    else:
        native = output / "native"
        run("python3", INSTALLERS / "build-engine.py", native)
        receiver = native / "PiuLinkStream.app"
        if opus_archive is None:
            opus_archive = native / "source/libs/mac/lib/libopus.a"
    check_receiver(receiver, [RUNTIMES[rid] for rid in runtimes])
    for rid in runtimes:
        arch = RUNTIMES[rid]
        hardened_runtime = args.hardened_runtime or (args.sign_identity != "-")
        bundle_id = args.bundle_id
        signature_label = "appstore" if args.app_store else ("unsigned" if args.sign_identity == "-" else "signed")
        archive = output / f"PiuLink-Mac-{version}-{rid}-{signature_label}.zip"
        dmg = output / f"PiuLink-Mac-{version}-{rid}-{signature_label}.dmg"
        pkg = output / f"PiuLink-Mac-{version}-{rid}-{signature_label}.pkg"
        if archive.exists() or dmg.exists() or pkg.exists():
            parser.error(f"Choose a fresh output directory: {archive}")
        with tempfile.TemporaryDirectory(prefix=f"{rid}-", dir=output) as staging:
            stage = Path(staging)
            bundle = stage / "PiuLink.app"
            binaries = bundle / "Contents/MacOS"
            helpers = bundle / "Contents/Helpers"
            resources = bundle / "Contents/Resources"
            for directory in (binaries, helpers, resources):
                directory.mkdir(parents=True, exist_ok=True)
            app_entitlements = None
            child_entitlements = None
            if args.app_store:
                app_entitlements = write_entitlements(stage / "PiuLink.entitlements", {
                    "com.apple.security.app-sandbox": True,
                    "com.apple.security.network.client": True,
                    "com.apple.security.network.server": True,
                    "com.apple.security.files.user-selected.read-write": True,
                    "com.apple.security.device.audio-input": True,
                    "com.apple.security.cs.allow-jit": True,
                    "com.apple.security.cs.allow-unsigned-executable-memory": True,
                })
                child_entitlements = write_entitlements(stage / "PiuLinkHelper.entitlements", {
                    "com.apple.security.app-sandbox": True,
                    "com.apple.security.inherit": True,
                })
            elif hardened_runtime and args.sign_identity != "-":
                app_entitlements = write_entitlements(stage / "PiuLink.entitlements", {
                    "com.apple.security.device.audio-input": True,
                    "com.apple.security.cs.allow-jit": True,
                    "com.apple.security.cs.allow-unsigned-executable-memory": True,
                })
            publish_cmd = [
                "dotnet", "publish", PROJECT, "-c", "Release", "-r", rid, "--self-contained", "true",
                "-p:UseAppHost=true", "-p:PublishTrimmed=false", "-p:DebugType=None",
                "-p:DebugSymbols=false", "-o", binaries,
            ]
            if args.app_store:
                publish_cmd.append("-p:PiuLinkAppStore=true")
            run(*publish_cmd)
            run("xcrun", "lipo", binaries / "PiuLink.Mac", "-verify_arch", arch)
            give_apphost_build_uuid(binaries / "PiuLink.Mac")
            matte_webview = helpers / "PiuLinkMatteWebView.dylib"
            (binaries / matte_webview.name).rename(matte_webview)
            run("xcrun", "lipo", matte_webview, "-verify_arch", arch)
            strip_macho_debug(matte_webview)
            sign(matte_webview, args.sign_identity, "--identifier", f"{bundle_id}.matte-webview",
                 hardened_runtime=hardened_runtime)
            # Keep managed assemblies out of the signed code directory. The
            # apphost resolves the assembly link and finds the runtime beside it.
            managed = resources / "managed"
            managed.mkdir()
            for entry in binaries.iterdir():
                if entry.name != "PiuLink.Mac":
                    entry.rename(managed / entry.name)
            thin_and_strip_macho(managed, arch)
            tunnel = managed / "piulink-direct"
            for item in managed.rglob("*"):
                if item.is_file() and not item.is_symlink() and item != tunnel and is_macho(item):
                    sign(item, args.sign_identity, hardened_runtime=hardened_runtime)
            run("xcrun", "lipo", tunnel, "-verify_arch", arch)
            strip_macho_debug(tunnel)
            tunnel_opts = ["--identifier", f"{bundle_id}.direct-tunnel"]
            if child_entitlements is not None:
                tunnel_opts.extend(["--entitlements", child_entitlements])
            sign(tunnel, args.sign_identity, *tunnel_opts, hardened_runtime=hardened_runtime)
            (binaries / "PiuLink.Mac.dll").symlink_to("../Resources/managed/PiuLink.Mac.dll")
            build_app_icon(resources / ICON_NAME)
            plist_extras = {
                "NSMicrophoneUsageDescription": "Share this Mac’s microphone with your paired host when you turn on microphone sharing.",
                "CFBundleIconFile": ICON_NAME,
                "LSApplicationCategoryType": "public.app-category.utilities",
                "NSBonjourServices": ["_nvstream._tcp"],
                "NSLocalNetworkUsageDescription": "Connect to PiuLink devices on the local network.",
            }
            if not args.app_store:
                plist_extras["NSAudioCaptureUsageDescription"] = (
                    "Capture system audio from the default playback device for streaming."
                )
            app_info(bundle, "PiuLink.Mac", bundle_id, "PiuLink", version, "12.0", **plist_extras)
            if args.provisioning_profile is not None:
                shutil.copy2(args.provisioning_profile.resolve(strict=True),
                             bundle / "Contents/embedded.provisionprofile")
            shutil.copy2(INSTALLERS.parent / "README.md", resources)
            receiver_copy = helpers / "PiuLinkStream.app"
            run("ditto", receiver, receiver_copy)
            prune_qt_bloat(receiver_copy)
            thin_and_strip_macho(receiver_copy, arch)
            if args.app_store or hardened_runtime:
                sign_bundle_inside_out(receiver_copy, args.sign_identity,
                                       bundle_entitlements=child_entitlements,
                                       hardened_runtime=hardened_runtime)
            else:
                sign(receiver_copy, args.sign_identity, "--deep")
            capture = helpers / "PiuLinkMicrophoneCapture"
            run("xcrun", "swiftc", "-swift-version", "5", "-target", f"{arch}-apple-macosx12.0",
                "-parse-as-library", "-O", INSTALLERS / "MicrophoneCapture.swift", "-o", capture)
            strip_macho_debug(capture)
            capture_entitlements = child_entitlements
            if hardened_runtime and not args.app_store:
                capture_entitlements = write_entitlements(stage / "PiuLinkMicrophoneCapture.entitlements",
                                                         {"com.apple.security.device.audio-input": True})
            capture_opts = ["--identifier", f"{bundle_id}.microphone-capture"]
            if capture_entitlements is not None:
                capture_opts.extend(["--entitlements", capture_entitlements])
            sign(capture, args.sign_identity, *capture_opts, hardened_runtime=hardened_runtime)
            signer = helpers / "PiuLinkDeviceSigner"
            run("xcrun", "swiftc", "-swift-version", "6", "-target", f"{arch}-apple-macosx12.0",
                "-parse-as-library", "-O", INSTALLERS / "DeviceSigner.swift", "-o", signer)
            strip_macho_debug(signer)
            signer_opts = ["--identifier", f"{bundle_id}.device-signer"]
            if child_entitlements is not None:
                signer_opts.extend(["--entitlements", child_entitlements])
            sign(signer, args.sign_identity, *signer_opts, hardened_runtime=hardened_runtime)
            if not args.app_store:
                build_host(helpers / "PiuLinkHost.app", version, arch, output / "rust-target", args.sign_identity,
                           gamepad_profile, args.preview_virtual_displays, opus_archive)
            bundle_opts = ["--entitlements", app_entitlements] if app_entitlements is not None else []
            sign(bundle, args.sign_identity, *bundle_opts, hardened_runtime=hardened_runtime)
            run("codesign", "--verify", "--deep", "--strict", bundle)
            temporary_archive = stage / archive.name
            run("ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", bundle, temporary_archive)
            # Check the distributable after extraction, including framework
            # symlinks and nested code signatures retained by the archive.
            archive_check = stage / "archive-check"
            run("ditto", "-x", "-k", temporary_archive, archive_check)
            recovered = archive_check / bundle.name
            run("codesign", "--verify", "--deep", "--strict", recovered)
            if platform.machine() == arch and not args.app_store:
                probe = subprocess.run([recovered / "Contents/MacOS/PiuLink.Mac", "--probe-host"],
                                       capture_output=True, timeout=8)
                result = json.loads(probe.stdout)
                if probe.returncode != 2 or not isinstance(result, dict) or result.get("error") != "invalid_arguments":
                    raise RuntimeError("The extracted frontend did not start in headless probe mode.")
            (output / rid).mkdir(parents=True, exist_ok=True)
            bundle.rename(output / rid / bundle.name)
            temporary_archive.rename(archive)
        if args.app_store:
            if args.installer_identity:
                run("productbuild", "--component", output / rid / bundle.name, "/Applications",
                    "--sign", args.installer_identity, pkg)
                run("shasum", "-a", "256", pkg)
            run("shasum", "-a", "256", archive)
        else:
            create_dmg(output / rid / bundle.name, dmg)
            run("shasum", "-a", "256", archive)
            run("shasum", "-a", "256", dmg)


if __name__ == "__main__":
    main()
