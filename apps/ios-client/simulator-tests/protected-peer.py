"""Run the normal iOS enrollment and streaming UI against a disposable, headless PiuLink Host."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import runpy
import secrets
import socket
import subprocess
import tempfile
import uuid

HERE = Path(__file__).resolve().parent


def run(args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--device", required=True, help="booted, dedicated iOS Simulator UDID")
    parser.add_argument("--host", type=Path, required=True, help="native macOS PiuLinkHost binary")
    parser.add_argument("--tools-dir", type=Path, default=HERE.parents[1] / "macos-client/tests")
    parser.add_argument("--result", type=Path, required=True)
    args = parser.parse_args()
    tools = runpy.run_path(str(args.tools_dir / "host-loopback.py"))
    run_id = str(uuid.uuid4())
    password = secrets.token_hex(12)
    result = args.result.resolve()
    with tempfile.TemporaryDirectory(prefix="piulink-ios-peer-") as temp:
        root = Path(temp)
        capture = root / "PiuLinkHeadlessCapture"
        run(["xcrun", "swiftc", "-O", "-parse-as-library", args.tools_dir / "HeadlessCapture.swift",
             "-o", capture], timeout=120)
        port = tools["available_loopback_port"]("127.0.0.1", socket.AF_INET)
        server = tools["Process"]([args.host.resolve(), "--profile", root / "host", "--capture", capture,
                                   "--bind", "127.0.0.1", "--port", str(port), "--headless-capture",
                                   "--name", "PiuLink iOS " + run_id[:8]], os.environ.copy(), root)
        try:
            server.expect(r"^Host ready: ", 30)
            trust = root / "host/host.pem"
            pem = subprocess.check_output(["openssl", "x509", "-noout", "-pubkey", "-in", trust])
            public = subprocess.check_output(["openssl", "pkey", "-pubin", "-outform", "der"], input=pem)
            fingerprint = hashlib.sha256(public).hexdigest()
            owner_id = str(uuid.uuid4())
            server.send("device-access-set " + owner_id + " " + json.dumps({"enabled": True, "password": password}))
            reply = json.loads(server.expect(r"^Device access reply " + owner_id + r" (.+)$", 10)[1])
            if not reply.get("ok"):
                raise RuntimeError("The disposable Host could not enable device enrollment.")
            env = dict(os.environ, TEST_RUNNER_PIULINK_QA_RUN=run_id, TEST_RUNNER_PIULINK_QA_PASSWORD=password,
                       TEST_RUNNER_PIULINK_QA_FINGERPRINT=fingerprint,
                       TEST_RUNNER_PIULINK_QA_ENDPOINT=f"127.0.0.1:{port}")
            run(["xcodebuild", "-quiet", "test", "-scheme", "Checks", "-destination", "id=" + args.device,
                 "-parallel-testing-enabled", "NO", "-only-testing:Checks/ProtectedStreamingChecks",
                 "-resultBundlePath", result], cwd=HERE, env=env, timeout=320)
            summary = json.loads(subprocess.check_output(
                ["xcrun", "xcresulttool", "get", "test-results", "summary", "--path", result]))
            if summary.get("passedTests") != 1 or summary.get("skippedTests"):
                raise RuntimeError("XCTest did not complete the enrollment and streaming interaction.")
            server.expect(r"^PIULINK_TEST_HEADLESS_PRIMARY_CLICK$", 8)
            container = Path(subprocess.check_output(["xcrun", "simctl", "get_app_container", args.device,
                                                      "labs.atipiu.piulink.ios", "data"], text=True).strip())
            for name in ("video", "audio"):
                if not (container / "Library/Caches" / f"qa-{run_id}-{name}").is_file():
                    raise RuntimeError("Missing simulator media callback: " + name)
            print("Authorized iOS stream submitted video, queued non-silent PCM and delivered a primary click.")
        finally:
            server.close()


if __name__ == "__main__":
    main()
