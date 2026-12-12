"""Index supported installers from a GitHub release after verifying their GitHub digests."""
import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import shutil, subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
REPO = "ATIpiu/PiuLink-Community"
VERSION = r"(?P<v>\d+\.\d+\.\d+)"
FORMATS = {
    "win-suite": rf"PiuLink-Windows-{VERSION}-win-x64\.exe",
    "android-client": rf"PiuLink-Android-{VERSION}-nonRoot-universal-release\.apk",
    "android-arm64": rf"PiuLink-Android-{VERSION}-nonRoot-arm64-v8a-release\.apk",
    "harmony-client": rf"PiuLink-HarmonyOS-{VERSION}-unsigned\.hap",
    "ios-client": rf"PiuLink-iOS-{VERSION}-arm64-unsigned\.ipa",
    "mac-universal": rf"PiuLink-Mac-{VERSION}-universal-unsigned\.zip",
    "linux-universal": rf"PiuLink-Client-{VERSION}-linux-universal\.tar\.gz",
    "linux-suite": rf"piulink-suite_{VERSION}-1_amd64\.deb",
    "linux-host": rf"piulink-host_{VERSION}-1_amd64\.deb",
    "linux-host-portable": rf"PiuLink-Host-{VERSION}-ubuntu26\.04-x64\.tar\.gz",
}
for arch, deb in [("arm64", "arm64"), ("x64", "amd64")]:
    FORMATS["mac-" + arch] = rf"PiuLink-Mac-{VERSION}-osx-{arch}-unsigned\.zip"
    FORMATS["linux-" + arch] = rf"piulink-client_{VERSION}-1_{deb}\.deb"
    FORMATS["linux-" + arch + "-portable"] = rf"PiuLink-Client-{VERSION}-linux-{arch}\.tar\.gz"


def harmony_compatible_map(record, maps):
    # 0.1.3/0.1.4 read the entire 4 MiB inflate buffer on some HarmonyOS
    # versions. JSON whitespace keeps those installed clients upgradeable.
    blocks = gzip.decompress((maps / (record["mapSha256"] + ".gz")).read_bytes())
    if len(blocks) > 4 << 20:
        raise ValueError("HarmonyOS block map exceeds the client limit")
    packed = gzip.compress(blocks.ljust(4 << 20, b" "), compresslevel=6, mtime=0)
    digest = hashlib.sha256(packed).hexdigest()
    (maps / (digest + ".gz")).write_bytes(packed)
    return {**record, "mapSha256": digest}


def resolve_tunnel_target_dir() -> Path:
    cache_root = os.environ.get("PIULINK_RUST_CACHE_ROOT", "").strip()
    if cache_root:
        return Path(cache_root) / "tunnel"
    cargo_target = os.environ.get("CARGO_TARGET_DIR", "").strip()
    if cargo_target:
        return Path(cargo_target)
    return ROOT / "work" / "rust-tunnel-target"


def sha256_file(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def find_verified_local_asset(name: str, expected_digest: str, expected_size: int, local_dirs: list[Path]) -> Path | None:
    for directory in local_dirs:
        candidate = directory / name
        if not candidate.is_file() or candidate.stat().st_size != expected_size:
            continue
        if "sha256:" + sha256_file(candidate) == expected_digest:
            return candidate
    return None


def main(tags: list[str], local_dirs: list[Path] | None = None):
    local_dirs = [d.resolve() for d in (local_dirs or [])]
    for tag in tags:
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,150}", tag):
            raise ValueError(f"Invalid release tag: {tag}")

    dist = ROOT / "updates"
    catalog = dist / "channels.json"
    channels = json.loads(catalog.read_text("utf-8"))
    target_dir = resolve_tunnel_target_dir()
    exe_name = "piulink-update-map.exe" if sys.platform == "win32" else "piulink-update-map"

    subprocess.run(
        [
            "cargo",
            "build",
            "--release",
            "--locked",
            "--manifest-path",
            str(ROOT / "engines/rust/tunnel/Cargo.toml"),
            "--bin",
            "piulink-update-map",
            "--target-dir",
            str(target_dir),
        ],
        check=True,
    )
    builder = target_dir / "release" / exe_name
    if not builder.is_file():
        raise FileNotFoundError(f"Built piulink-update-map not found at {builder}")

    with tempfile.TemporaryDirectory() as folder:
        temp = Path(folder)
        for tag in tags:
            release = json.loads(
                subprocess.check_output(["gh", "release", "view", tag, "-R", REPO, "--json", "assets,isDraft"])
            )
            if release["isDraft"]:
                raise ValueError(f"Publish the release before indexing: {tag}")
            for asset in release["assets"]:
                name = asset["name"]
                for channel, pattern in FORMATS.items():
                    match = re.fullmatch(pattern, name)
                    if not match:
                        continue
                    version = match["v"]
                    old = channels.get(channel)
                    if old and tuple(map(int, old["version"].split("."))) >= tuple(map(int, version.split("."))):
                        break
                    if not 0 < asset["size"] <= 1 << 30:
                        raise ValueError("Unexpected asset size")
                    file = find_verified_local_asset(name, asset["digest"], asset["size"], local_dirs)
                    if file is None:
                        subprocess.run(
                            ["gh", "release", "download", tag, "-R", REPO, "--pattern", name, "--dir", temp],
                            check=True,
                        )
                        file = temp / name
                        digest = sha256_file(file)
                        if "sha256:" + digest != asset["digest"] or file.stat().st_size != asset["size"]:
                            raise ValueError(f"GitHub digest mismatch for {name}")
                    else:
                        print(f"Reusing verified local asset for {tag}: {file}")
                    record = json.loads(subprocess.check_output([builder, file, dist / "maps", version, tag]))
                    channels[channel] = (
                        harmony_compatible_map(record, dist / "maps") if channel == "harmony-client" else record
                    )
                    if channel == "win-suite":
                        # Earlier standalone installations still request their original channel.
                        for legacy in ("win-host", "win-client"):
                            channels[legacy] = record
                    break
    # Keep previous maps available to downloads that are already in progress.
    new = catalog.with_suffix(".tmp")
    new.write_text(json.dumps(channels, indent=2) + "\n", "utf-8")
    new.replace(catalog)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tags", nargs="+", help="One or more GitHub release tags to index.")
    parser.add_argument(
        "--local-dir",
        dest="local_dirs",
        action="append",
        default=[],
        help="Optional local directory containing built installers to reuse if SHA-256 and size match GitHub.",
    )
    parsed = parser.parse_args()
    main(parsed.tags, [Path(p) for p in parsed.local_dirs])
