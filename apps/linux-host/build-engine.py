"""Build the unified pure-Rust Linux Host streaming engine (piulink-stream-host)."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys


def main() -> None:
    argsv = sys.argv[1:]
    # The suite consumes Sunshine's configuration, web assets and admin API.
    # Preserve both the documented three-path form and an explicit suite mode.
    if argsv[:1] == ["suite"] or (len(argsv) >= 3 and all(not item.startswith("-") for item in argsv[:3])):
        suite = Path(__file__).resolve().with_name("suite-sender") / "build.py"
        subprocess.run([sys.executable, str(suite), *(argsv[1:] if argsv[0] == "suite" else argsv)], check=True)
        return
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("payload", type=Path, help="output directory for staged Linux Host binaries")
    parser.add_argument("--target", type=str, default="", help="optional Rust target triple")
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parents[2]
    manifest = repo_root / "engines" / "rust" / "host" / "Cargo.toml"
    cargo = shutil.which("cargo") or str(Path.home() / ".cargo" / "bin" / "cargo")

    cmd = [cargo, "build", "--locked", "--release", "--manifest-path", str(manifest), "--bin", "piulink-stream-host"]
    if args.target:
        cmd += ["--target", args.target]
    cmd += ["--message-format=json-render-diagnostics"]
    output = subprocess.check_output(cmd, text=True)
    built = next(Path(item["executable"]) for line in output.splitlines()
                 if (item := json.loads(line)).get("reason") == "compiler-artifact"
                 and item.get("executable") and item["target"]["name"] == "piulink-stream-host")
    payload = args.payload.resolve()
    payload.mkdir(parents=True, exist_ok=True)
    shutil.copy2(built, payload / "piulink-stream-host")
    os.chmod(payload / "piulink-stream-host", 0o755)
    print(f"Staged unified Linux Rust Host engine at {payload / 'piulink-stream-host'}")


if __name__ == "__main__":
    main()
