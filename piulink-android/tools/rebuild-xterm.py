"""Rebuild the Android SSH terminal's bundled xterm.js from the pinned upstream source.

Requires Git, Node.js and Corepack. Yarn installs the upstream lockfile in a temporary checkout.
"""
from hashlib import sha256
from pathlib import Path
from tempfile import TemporaryDirectory
import os
import shutil
import subprocess

TAG = "5.5.0"
REVISION = "9ba6c00a195c95fcf8292a2b9084d91450e5daae"
ORIGINAL = "1f991ac3b4b283ebf96e60ae23a00a52765dd3a2e46fa6fdda9f1aab032f7495"
PATCHED = "4447a7b8ae6affb6bcb5caad0ab57a61924508fa74377b06eb6ecb0a21184e87"
TOOLS = Path(__file__).resolve().parent
DESTINATION = TOOLS.parent / "app/src/main/assets/terminal/vendor/xterm.js"


def build(checkout, expected):
    subprocess.run(["node", "node_modules/typescript/bin/tsc", "-b", "src/browser"], cwd=checkout, check=True)
    subprocess.run(["node", "node_modules/webpack-cli/bin/cli.js", "--config", "webpack.config.js"],
                   cwd=checkout, check=True)
    bundle = (checkout / "lib/xterm.js").read_bytes()
    actual = sha256(bundle).hexdigest()
    if actual != expected:
        raise ValueError(f"Unexpected xterm.js SHA-256: {actual} (expected {expected})")
    return bundle


def main():
    corepack = shutil.which("corepack.cmd" if os.name == "nt" else "corepack")
    if corepack is None:
        raise SystemExit("Corepack is required to install the upstream locked Yarn dependencies.")
    with TemporaryDirectory(prefix="piulink-xterm-") as tmp:
        checkout = Path(tmp) / "xterm"
        subprocess.run(["git", "-c", "core.autocrlf=false", "clone", "--depth", "1", "--branch", TAG,
                        "https://github.com/xtermjs/xterm.js.git", str(checkout)], check=True)
        revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=checkout, text=True).strip()
        if revision != REVISION:
            raise ValueError(f"Unexpected upstream source revision: {revision}")
        subprocess.run([corepack, "yarn@1.22.22", "install", "--frozen-lockfile", "--ignore-scripts",
                        "--ignore-engines", "--network-timeout", "60000"], cwd=checkout, check=True)
        build(checkout, ORIGINAL)
        subprocess.run(["git", "apply", "--ignore-space-change", str(TOOLS / "xterm-5.5.0.patch")],
                       cwd=checkout, check=True)
        bundle = build(checkout, PATCHED)
        if DESTINATION.read_bytes() != bundle:
            DESTINATION.write_bytes(bundle)
        print(f"{PATCHED}  {DESTINATION.name}")


if __name__ == "__main__":
    main()
