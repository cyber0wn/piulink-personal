"""Sync website catalog, SRI integrity manifest, and GitHub README from updates/channels.json."""
import argparse
import base64
from datetime import date
import json
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
REPO_URL = "https://github.com/ATIpiu/PiuLink-Community"


def sri_from_hex(sha256_hex: str) -> str:
    return "sha256-" + base64.b64encode(bytes.fromhex(sha256_hex)).decode("ascii")


def release_url(entry: dict) -> str:
    return f"{REPO_URL}/releases/download/{entry['tag']}/{entry['name']}"


def replace_once(text: str, pattern: str, replacement: str, label: str) -> str:
    updated, count = re.subn(pattern, replacement, text, count=1, flags=re.S)
    if count != 1:
        raise ValueError(f"Expected 1 match for {label}, got {count}")
    return updated


def update_package_block(catalog: str, pkg_id: str, entry: dict, portable: dict | None = None) -> str:
    # Locate the exact object block starting with `id: "<pkg_id>"`
    marker = f'id: "{pkg_id}"'
    start = catalog.find(marker)
    if start < 0:
        raise ValueError(f"Package id not found in catalog.js: {pkg_id}")
    # Find the enclosing `{` before marker and matching `}` after marker
    brace_start = catalog.rfind("{", 0, start)
    depth = 0
    brace_end = -1
    for i in range(brace_start, len(catalog)):
        ch = catalog[i]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                brace_end = i + 1
                break
    if brace_end < 0:
        raise ValueError(f"Unclosed package object for {pkg_id}")

    block = catalog[brace_start:brace_end]
    portable_idx = block.find("portable:")
    head = block if portable_idx < 0 else block[:portable_idx]
    tail = "" if portable_idx < 0 else block[portable_idx:]

    head = replace_once(head, r'version:\s*"[^"]+"', f'version: "{entry["version"]}"', f"{pkg_id}.version")
    head = replace_once(head, r"bytes:\s*\d+", f'bytes: {entry["bytes"]}', f"{pkg_id}.bytes")
    head = replace_once(
        head,
        r'url:\s*published\("[^"]+",\s*"[^"]+"\)',
        f'url: published("{entry["tag"]}", "{entry["name"]}")',
        f"{pkg_id}.url",
    )

    if portable is not None:
        if not tail:
            raise ValueError(f"Expected portable block for {pkg_id}")
        tail = replace_once(tail, r"bytes:\s*\d+", f'bytes: {portable["bytes"]}', f"{pkg_id}.portable.bytes")
        tail = replace_once(
            tail,
            r'url:\s*published\("[^"]+",\s*"[^"]+"\)',
            f'url: published("{portable["tag"]}", "{portable["name"]}")',
            f"{pkg_id}.portable.url",
        )

    return catalog[:brace_start] + head + tail + catalog[brace_end:]


def sync_catalog(channels: dict, release_date: str) -> None:
    path = ROOT / "sites/downloads/src/catalog.js"
    text = path.read_text("utf-8")

    display_date = release_date.replace("-", ".")
    text = replace_once(text, r'date:\s*"\d{4}-\d{2}-\d{2}"', f'date: "{release_date}"', "edition.date")
    text = replace_once(
        text, r'displayDate:\s*"\d{4}\.\d{2}\.\d{2}"', f'displayDate: "{display_date}"', "edition.displayDate"
    )
    text = replace_once(
        text,
        r'export function unixDownload\(file\)\s*\{\s*return published\("[^"]+",\s*file\);',
        f'export function unixDownload(file) {{\n  return published("{channels["linux-universal"]["tag"]}", file);',
        "unixDownload",
    )

    package_specs = [
        ("win-suite", None),
        ("android-client", None),
        ("android-arm64", None),
        ("mac-arm64", None),
        ("mac-x64", None),
        ("ios-client", None),
        ("harmony-client", None),
        ("linux-suite", None),
        ("linux-x64", "linux-x64-portable"),
        ("linux-arm64", "linux-arm64-portable"),
        ("linux-host", "linux-host-portable"),
    ]
    for pkg_id, portable_id in package_specs:
        text = update_package_block(
            text,
            pkg_id,
            channels[pkg_id],
            channels[portable_id] if portable_id else None,
        )

    source_tags = [
        ("apps/macos-client", channels["mac-arm64"]["tag"]),
        ("apps/ios-client", channels["ios-client"]["tag"]),
        ("apps/harmony-client", channels["harmony-client"]["tag"]),
    ]
    for subdir, tag in source_tags:
        text = replace_once(
            text,
            rf'source:\s*repository \+ "/tree/[^/]+/{re.escape(subdir)}"',
            f'source: repository + "/tree/{tag}/{subdir}"',
            f"source:{subdir}",
        )

    path.write_text(text, "utf-8", newline="\n")


def sync_device(channels: dict) -> None:
    path = ROOT / "sites/downloads/src/device.js"
    text = path.read_text("utf-8")
    linux_uni = channels["linux-universal"]
    text = replace_once(
        text,
        r'(id:\s*"linux-universal".*?version:\s*)"[^"]+"',
        rf'\g<1>"{linux_uni["version"]}"',
        "device.linux-universal.version",
    )
    text = replace_once(
        text,
        r'(id:\s*"linux-universal".*?bytes:\s*)\d+',
        rf'\g<1>{linux_uni["bytes"]}',
        "device.linux-universal.bytes",
    )
    text = replace_once(
        text,
        r'(id:\s*"linux-universal".*?url:\s*unixDownload\()"[^"]+"\)',
        rf'\g<1>"{linux_uni["name"]}")',
        "device.linux-universal.url",
    )
    path.write_text(text, "utf-8", newline="\n")


def sync_integrity(channels: dict) -> None:
    keys = [
        "win-suite",
        "android-client",
        "android-arm64",
        "mac-arm64",
        "mac-x64",
        "ios-client",
        "harmony-client",
        "linux-suite",
        "linux-x64",
        "linux-x64-portable",
        "linux-arm64",
        "linux-arm64-portable",
        "linux-host",
        "linux-host-portable",
        "linux-universal",
    ]
    integrity = {}
    for key in keys:
        entry = channels[key]
        integrity[release_url(entry)] = sri_from_hex(entry["sha256"])

    path = ROOT / "sites/downloads/src/release-integrity.json"
    ordered = {k: integrity[k] for k in sorted(integrity)}
    path.write_text(json.dumps(ordered, indent=2) + "\n", "utf-8", newline="\n")


def sync_readme(channels: dict) -> None:
    path = ROOT / "README.md"
    text = path.read_text("utf-8")

    table_rows = [
        (
            r"\| Windows x64 \| \[整合版 EXE\]\([^)]+\) \| \[[^\]]+\]\([^)]+\) \|",
            f'| Windows x64 | [整合版 EXE](https://blog.atipiu.org/piulink/?platform=windows#downloads) | [{channels["win-suite"]["version"]}]({REPO_URL}/releases/tag/{channels["win-suite"]["tag"]}) |',
            "README Windows row",
        ),
        (
            r"\| Android \| \[通用或 ARM64 APK\]\([^)]+\) \| \[[^\]]+\]\([^)]+\) \|",
            f'| Android | [通用或 ARM64 APK](https://blog.atipiu.org/piulink/?platform=android#downloads) | [{channels["android-client"]["version"]}]({REPO_URL}/releases/tag/{channels["android-client"]["tag"]}) |',
            "README Android row",
        ),
        (
            r"\| iPhone / iPad \| \[ARM64 未签名 IPA\]\([^)]+\) \| \[[^\]]+\]\([^)]+\) \|",
            f'| iPhone / iPad | [ARM64 未签名 IPA](https://blog.atipiu.org/piulink/?platform=ios#downloads) | [{channels["ios-client"]["version"]}]({REPO_URL}/releases/tag/{channels["ios-client"]["tag"]}) |',
            "README iOS row",
        ),
        (
            r"\| 鸿蒙 \| \[ARM64 / x86_64 未签名 HAP\]\([^)]+\) \| \[[^\]]+\]\([^)]+\) \|",
            f'| 鸿蒙 | [ARM64 / x86_64 未签名 HAP](https://blog.atipiu.org/piulink/?platform=harmony#downloads) | [{channels["harmony-client"]["version"]}]({REPO_URL}/releases/tag/{channels["harmony-client"]["tag"]}) |',
            "README Harmony row",
        ),
        (
            r"\| macOS \| \[Apple Silicon 或 Intel ZIP\]\([^)]+\) \| \[[^\]]+\]\([^)]+\) \|",
            f'| macOS | [Apple Silicon 或 Intel ZIP](https://blog.atipiu.org/piulink/?platform=macos#downloads) | [{channels["mac-arm64"]["version"]}]({REPO_URL}/releases/tag/{channels["mac-arm64"]["tag"]}) |',
            "README macOS row",
        ),
        (
            r"\| Linux \| \[整合版、独立客户端和被控端\]\([^)]+\) \| \[ARM64 客户端 [^\]]+\]\([^)]+\) / \[整合版 [^\]]+\]\([^)]+\) \|",
            f'| Linux | [整合版、独立客户端和被控端](https://blog.atipiu.org/piulink/?platform=linux#downloads) | [ARM64 客户端 {channels["linux-arm64"]["version"]}]({REPO_URL}/releases/tag/{channels["linux-arm64"]["tag"]}) / [整合版 {channels["linux-suite"]["version"]}]({REPO_URL}/releases/tag/{channels["linux-suite"]["tag"]}) |',
            "README Linux row",
        ),
    ]
    for pattern, replacement, label in table_rows:
        text = replace_once(text, pattern, replacement, label)

    capability_updates = [
        (r"(\| macOS \| )\d+\.\d+\.\d+", rf'\g<1>{channels["mac-arm64"]["version"]}', "README macOS capability"),
        (r"(\| iOS / iPadOS \| )\d+\.\d+\.\d+", rf'\g<1>{channels["ios-client"]["version"]}', "README iOS capability"),
        (
            r"(\| HarmonyOS NEXT \| 原生客户端 )\d+\.\d+\.\d+",
            rf'\g<1>{channels["harmony-client"]["version"]}',
            "README Harmony capability",
        ),
    ]
    for pattern, replacement, label in capability_updates:
        text = replace_once(text, pattern, replacement, label)

    path.write_text(text, "utf-8", newline="\n")


def main() -> None:
    parser = argparse.ArgumentParser(description="Sync website catalog, SRI integrity, and README from updates/channels.json.")
    parser.add_argument("--date", default=date.today().isoformat(), help="Edition date YYYY-MM-DD (default: today)")
    args = parser.parse_args()

    channels = json.loads((ROOT / "updates/channels.json").read_text("utf-8"))
    sync_catalog(channels, args.date)
    sync_device(channels)
    sync_integrity(channels)
    sync_readme(channels)
    print(
        "Synced public surfaces from updates/channels.json:",
        f"win={channels['win-suite']['version']}",
        f"android={channels['android-client']['version']}",
        f"mac={channels['mac-arm64']['version']}",
        f"ios={channels['ios-client']['version']}",
        f"harmony={channels['harmony-client']['version']}",
        f"linux-arm64={channels['linux-arm64']['version']}",
    )


if __name__ == "__main__":
    main()
