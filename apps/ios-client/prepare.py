"""Prepare the PiuLink iPhone Xcode project from its exact upstream revision."""
import argparse
import os
import sys
from pathlib import Path
import shutil
import subprocess
import tempfile


UPSTREAM = "https://github.com/moonlight-stream/moonlight-ios.git"
REVISION = "02dc9780496eeeac6d01c8bbdccb8b6fe71ef28a"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="new directory for the editable Xcode project")
    parser.add_argument("--sources-only", action="store_true", help="apply patches without building the Apple transport framework")
    parser.add_argument("--app-store", action="store_true",
                        help="configure for App Store distribution (removes in-app IPA updater UI and defines PIULINK_APP_STORE=1)")
    parser.add_argument("--bundle-id", help="override the iOS app PRODUCT_BUNDLE_IDENTIFIER (default: labs.atipiu.piulink.ios)")
    parser.add_argument("--team-id", help="set DEVELOPMENT_TEAM in the generated Xcode project")
    args = parser.parse_args()
    dest = args.output.resolve()
    if dest.exists():
        parser.error(f"Choose a new directory to preserve existing work: {dest}")
    sources = Path(__file__).resolve().parent
    dest.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dest.parent) as temp:
        checkout = Path(temp) / "src"
        subprocess.run(["git", "init", "-q", str(checkout)], check=True)

        def git(*args):
            subprocess.run(["git", "-C", str(checkout), *args], check=True)

        git("config", "core.autocrlf", "false")
        git("remote", "add", "origin", UPSTREAM)
        git("fetch", "--depth=1", "origin", REVISION)
        git("checkout", "--detach", REVISION)
        git("submodule", "update", "--init", "--recursive", "--depth", "1")
        def apply_patch(name, *options):
            patch = Path(temp) / (name + ".patch")
            patch.write_bytes((sources / patch.name).read_bytes().replace(b"\r\n", b"\n"))
            git("apply", *options, str(patch))

        for name in ("piulink-ios", "rendezvous", "p2p", "diagnostics", "updates", "peer-confirmation"):
            apply_patch(name)
        subprocess.run([sys.executable, sources.parents[1] / "packages/client-security/prepare.py", "ios", checkout], check=True)
        apply_patch("device-access")
        apply_patch("presentation")
        apply_patch("video-size", "--unidiff-zero")
        apply_patch("scene-lifecycle")
        apply_patch("android-home")
        subprocess.run([sys.executable, sources / "prepare-key-mapping.py", checkout], check=True)
        apply_patch("android-settings")
        apply_patch("video-mode-persistence")
        apply_patch("android-stream-menu")
        apply_patch("android-stream-touchpad")
        apply_patch("android-device-layout")
        apply_patch("display-selection")
        apply_patch("android-stream-video-mode")
        apply_patch("video-mode-reconnect")
        apply_patch("ui-audit")
        apply_patch("trackpad-zoom")
        apply_patch("super-screen")
        apply_patch("live-mode-preference")
        apply_patch("shared-rust-session")
        apply_patch("companion-port")
        apply_patch("manual-host-port")
        apply_patch("focus-added-host")
        apply_patch("prepair-companion-route", "--unidiff-zero")
        apply_patch("host-reachability")
        apply_patch("host-help")
        apply_patch("published-app-label")
        apply_patch("stream-keyboard-focus", "--unidiff-zero")
        apply_patch("direct-first-invite")
        apply_patch("scan-host-invitation", "--unidiff-zero")
        apply_patch("scan-host-invitation-localization", "--unidiff-zero")
        apply_patch("live-host-display", "--unidiff-zero")
        apply_patch("shared-rust-eligible", "--unidiff-zero")
        apply_patch("space-gray-bento", "--unidiff-zero")
        apply_patch("bento-accessibility", "--unidiff-zero")
        apply_patch("cloud-home", "--unidiff-zero")
        apply_patch("settings-preset-selection", "--unidiff-zero")
        apply_patch("shared-rust-audio-diagnostics", "--unidiff-zero")
        apply_patch("live-bitrate", "--unidiff-zero")
        apply_patch("picture-in-picture", "--unidiff-zero")
        apply_patch("picture-in-picture-opt-in", "--unidiff-zero")
        apply_patch("picture-in-picture-manual", "--unidiff-zero")
        apply_patch("prepared-resume", "--unidiff-zero")
        apply_patch("library-layout", "--unidiff-zero")
        apply_patch("titanium-stream-menu", "--unidiff-zero")
        apply_patch("windows-live-super-screen", "--unidiff-zero")
        apply_patch("windows-physical-mode", "--unidiff-zero")
        apply_patch("windows-capture-feedback")
        apply_patch("stream-keyboard-accessibility", "--unidiff-zero")
        apply_patch("titanium-home", "--unidiff-zero")
        apply_patch("device-remarks", "--unidiff-zero")
        apply_patch("dedicated-host-port", "--unidiff-zero")
        apply_patch("lan-only-invitations", "--unidiff-zero")
        apply_patch("matte-glass")
        apply_patch("matte-device-workspace")
        apply_patch("matte-connection-pages")
        apply_patch("matte-native-parity")
        apply_patch("matte-saved-routes")
        apply_patch("matte-host-tools")
        apply_patch("matte-web-home")
        apply_patch("stream-keyboard-compact")
        apply_patch("stream-viewport-layout")
        apply_patch("bonjour-lan-probe")
        apply_patch("paired-lan-port-recovery")
        apply_patch("dualsense-capability")
        import plistlib
        info = checkout / "Limelight/Limelight-Info.plist"
        info_data = plistlib.loads(info.read_bytes())
        info_data["NSMicrophoneUsageDescription"] = "点按共享麦克风后，PiuLink 将本机声音发送给当前配对的串流主机。"
        info.write_bytes(plistlib.dumps(info_data, sort_keys=False))
        for name in ("PLAndroidTheme.h", "PLAndroidHome.h", "PLDiagnostics.h", "PLDiagnostics.m", "PLUpdate.h", "PLUpdate.m",
                     "PLDeviceAccess.h", "PLDeviceAccess.m", "PLMobileBridge.h", "PLMobileBridge.m", "PLHostDevices.h", "PLHostDevices.m",
                     "PLStreamEngine.h", "PLStreamEngine.m", "PLSharedRustRoute.h", "PLInviteScanner.h", "PLInviteScanner.m",
                     "PLPictureInPicture.h", "PLPreparedResume.h", "PLSendFile.h", "PLMatteWebHome.h", "PLMatteWebActions.inc"):
            shutil.copyfile(sources / name, checkout / "Limelight" / name)
        for asset in ("PLHostCover.imageset", "PLRailMark.imageset"):
            shutil.copytree(sources / asset, checkout / "Limelight/Images.xcassets" / asset)
        for ext in ("h", "m"):
            key = "PLAppleDeviceKey." + ext
            shutil.copyfile(sources.parents[1] / "packages/client-core/qt-access" / key, checkout / "Limelight" / key)
        rust_root = sources.parents[1] / "engines/rust"
        rust_staged = checkout / "PiuLinkRust"
        staged = rust_staged / "integration"
        shutil.copytree(rust_root / "integration", staged, ignore=shutil.ignore_patterns("target", "__pycache__", "*.pyc"))
        for sibling in ("client-core", "client-engine", "tunnel"):
            shutil.copytree(rust_root / sibling, rust_staged / sibling, ignore=shutil.ignore_patterns("target", "__pycache__", "*.pyc"))
        subprocess.run([sys.executable, staged / "portable/client.py", "ios",
                        checkout / "moonlight-common/moonlight-common-c/src"], check=True)
        xcode = checkout / "Moonlight.xcodeproj/project.pbxproj"
        lines = xcode.read_text().splitlines(keepends=True)
        # Mirror the iOS target membership of the existing update helper.
        lines = [entry for line in lines for entry in
                 ([line, line.replace("PLUpdate.m", "PLDeviceAccess.m").replace("504C55504454", "504C41434353"),
                   line.replace("PLUpdate.m", "PLAppleDeviceKey.m").replace("504C55504454", "504C41504B59"),
                   line.replace("PLUpdate.m", "PLKeyMappings.m").replace("504C55504454", "504C4B45594D"),
                   line.replace("PLUpdate.m", "PLMobileBridge.m").replace("504C55504454", "504C4D4F424C"),
                   line.replace("PLUpdate.m", "PLStreamEngine.m").replace("504C55504454", "504C5354524D"),
                   line.replace("PLUpdate.m", "PLHostDevices.m").replace("504C55504454", "504C48444556"),
                   line.replace("PLUpdate.m", "PLInviteScanner.m").replace("504C55504454", "504C51525343")]
                  if "PLUpdate.m" in line else [line])]
        # Set the iOS build number in the editable project as well as CI.
        project_text = "".join(lines)
        import re
        project_text, count = re.subn(
            r"(CURRENT_PROJECT_VERSION = )1(;(?:(?![{}]).)*?MARKETING_VERSION = 0\.1\.6;)",
            r"\g<1>123\2", project_text, flags=re.DOTALL)
        if count != 2:
            raise ValueError("Unexpected iOS build version settings")
        project_text = project_text.replace("MARKETING_VERSION = 0.1.6;", "MARKETING_VERSION = 0.1.19;")
        # Xcode's recommended deployment target changes across SDKs. Keep the iOS
        # app target in sync with the Rust library and documented minimum.
        project_text, count = re.subn(
            r'IPHONEOS_DEPLOYMENT_TARGET = "\$\(RECOMMENDED_IPHONEOS_DEPLOYMENT_TARGET\)";'
            r'(?=(?:(?![{}]).)*?PRODUCT_BUNDLE_IDENTIFIER = labs\.atipiu\.piulink\.ios;)',
            'IPHONEOS_DEPLOYMENT_TARGET = 15.0;', project_text, flags=re.DOTALL)
        if count != 2:
            raise ValueError("Unexpected iOS deployment target settings")
        project_text = project_text.replace("Mobile.xcframework", "PiuLinkCore.xcframework")
        if args.app_store:
            project_text, macro_count = re.subn(
                r'(PRODUCT_BUNDLE_IDENTIFIER = labs\.atipiu\.piulink\.ios;)',
                r'\1\n\t\t\t\tGCC_PREPROCESSOR_DEFINITIONS = (\n\t\t\t\t\t"$(inherited)",\n\t\t\t\t\t"PIULINK_APP_STORE=1",\n\t\t\t\t);',
                project_text,
            )
            if macro_count != 2:
                raise ValueError("Unexpected iOS target configurations for PIULINK_APP_STORE macro")
        if args.bundle_id:
            project_text, bid_count = re.subn(
                r'PRODUCT_BUNDLE_IDENTIFIER = labs\.atipiu\.piulink\.ios;',
                f'PRODUCT_BUNDLE_IDENTIFIER = {args.bundle_id};',
                project_text,
            )
            if bid_count != 2:
                raise ValueError("Unexpected iOS bundle identifier settings")
        if args.team_id:
            project_text, team_count = re.subn(
                r'DEVELOPMENT_TEAM = "";',
                f'DEVELOPMENT_TEAM = {args.team_id};',
                project_text,
            )
            if team_count < 2:
                raise ValueError("Unexpected iOS development team settings")
        xcode.write_text(project_text)
        # The GameStream static library is compiled by its own Xcode project.
        common_project = checkout / "moonlight-common/moonlight-common.xcodeproj/project.pbxproj"
        common_text = common_project.read_text()
        recommended_target = 'IPHONEOS_DEPLOYMENT_TARGET = "$(RECOMMENDED_IPHONEOS_DEPLOYMENT_TARGET)";'
        if common_text.count(recommended_target) != 2:
            raise ValueError("Unexpected Moonlight library iOS deployment target settings")
        common_project.write_text(common_text.replace(recommended_target, 'IPHONEOS_DEPLOYMENT_TARGET = 15.0;'))
        matte_cmd = [sys.executable, sources / "prepare-matte-web.py", checkout]
        if args.app_store:
            matte_cmd.append("--app-store")
        subprocess.run(matte_cmd, check=True)
        if args.app_store:
            settings_vc = checkout / "Limelight/ViewControllers/SettingsViewController.m"
            settings_text = settings_vc.read_text(encoding="utf-8")
            settings_text = settings_text.replace(
                "@[appearance, clientHeading, updates, diagnostics, guide,",
                "@[appearance, clientHeading, diagnostics, guide,",
            )
            settings_vc.write_text(settings_text, encoding="utf-8")
        stream_vc = checkout / "Limelight/ViewControllers/StreamFrameViewController.m"
        vc_text = stream_vc.read_text(encoding="utf-8")
        vc_text = vc_text.replace(
            'PLClientText(@"Physical display resolution", @"实体屏幕分辨率")',
            'PLClientText(@"Resolution", @"分辨率")',
        ).replace(
            'PLClientText(@"Video resolution", @"视频分辨率")',
            'PLClientText(@"Resolution", @"分辨率")',
        ).replace(
            '[NSString stringWithFormat:@"%@ × %@ · %ld Hz", current[@"width"], current[@"height"], (long)rate]',
            'rate > 0 ? [NSString stringWithFormat:@"%@ × %@ · %ld Hz", current[@"width"], current[@"height"], (long)rate] : [NSString stringWithFormat:@"%@ × %@", current[@"width"], current[@"height"]]',
        ).replace(
            '            if (self.applyVideoMode) {\n                [_streamMenuContent addArrangedSubview:[self streamVideoModePickerForFrameRates:NO]];',
            '            if (self.applyVideoMode) {\n                if (!physicalDisplay) [_streamMenuContent addArrangedSubview:[self streamVideoModePickerForFrameRates:NO]];',
        )
        stream_vc.write_bytes(vc_text.encode("utf-8"))
        apply_patch("live-session-video-mode")
        apply_patch("host-devices")
        if not args.sources_only:
            if sys.platform != "darwin":
                parser.error("Building the iOS transport requires Xcode. Use --sources-only to inspect the sources.")
            subprocess.run([sys.executable, staged / "portable/apple.py", "ios", Path(temp) / "apple-core"], check=True)
            shutil.copytree(Path(temp) / "apple-core/PiuLinkCore.xcframework", checkout / "PiuLinkCore.xcframework")
            transport = sources.parents[1] / "engines/rust/tunnel"
            shutil.copytree(transport / "licenses", checkout / "PiuLink-Transport-Licenses")
        shutil.copyfile(sources / "PiuLink.png", checkout / "Limelight/Images.xcassets/AppIcon.appiconset/PiuLink.png")
        shutil.move(str(checkout), str(dest))
    print(dest / "Moonlight.xcodeproj")


if __name__ == "__main__":
    main()
