#!/usr/bin/env python3
"""Run the Linux launcher against a local sender fixture as an ordinary user."""
import hashlib
import json
import os
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

if os.getuid() == 0:
    raise SystemExit("Use an unprivileged fixture user.")
source = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as temp:
    root = Path(temp)
    launcher = root / "piulink-host"
    launcher.write_text(source.read_text())
    for name, body in {
        "xrandr": "exit 0",
        "fixture-host": "printf '0\\n'",
        "fixture-sender": 'printf "%s\\n" "$@" >> "$TRACE"; exit 1',
        "openssl": 'printf "%s\\n" "$@" "${piulink_engine_secret:-}" >> "$TRACE"; exec /usr/bin/openssl "$@"',
    }.items():
        target = root / name
        target.write_text("#!/bin/sh\n" + body + "\n")
        target.chmod(0o755)

    for legacy in (False, True):
        data = root / ("existing profile" if legacy else "first profile")
        engine = data / "config" / "sunshine"
        engine.mkdir(parents=True)
        auth = data / "engine-auth"
        state = engine / "sunshine_state.json"
        baseline = '{"root":{"named_devices":[{"name":"fixture"}]}}'
        state.write_text(baseline)
        if legacy:
            auth.write_text("piulink\nretained-test-credential\n")
            auth.chmod(0o600)
        trace = data / "fixture-arguments"
        env = dict(os.environ, PIULINK_DATA=str(data), HOME=str(root), DISPLAY=":fixture",
            PIULINK_DOTNET=str(root/"fixture-host"), PIULINK_SUNSHINE=str(root/"fixture-sender"),
            TRACE=str(trace), piulink_engine_secret="inherited-fixture",
            PATH=str(root)+":"+os.environ["PATH"])
        previous = None
        for _ in range(2):
            trace.write_text("")
            result = subprocess.run(["bash", str(launcher), "run"], env=env,
                capture_output=True, timeout=15)
            assert result.returncode == 1 and trace.stat().st_size, result.stderr
            lines = auth.read_text().splitlines()
            assert len(lines) == 2 and lines[0] == "piulink"
            password = lines[1]
            args = trace.read_text().splitlines()
            assert "--creds" not in args and password not in trace.read_text()
            assert any(arg.startswith("output_name=") for arg in args)
            assert state.read_text() == baseline
            if previous is not None: assert previous == password
            previous = password
            if legacy:
                assert password == "retained-test-credential"
                assert not any(arg.startswith("credentials_file=") for arg in args)
            else:
                override, = [arg.split("=", 1)[1] for arg in args if arg.startswith("credentials_file=")]
                verifier = Path(override)
                doc = json.loads(verifier.read_text())
                expected = hashlib.sha256((password + doc["salt"]).encode()).digest()[::-1].hex().upper()
                assert doc["username"] == "piulink" and doc["password"] == expected
                assert all(stat.S_IMODE(path.stat().st_mode) == 0o600 for path in (auth, verifier))
        print("PASS", ("existing credential" if legacy else "fresh hashed credential"),
              "two launches, sender and openssl arguments, paired state retained")
