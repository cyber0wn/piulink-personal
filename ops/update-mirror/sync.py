#!/usr/bin/env python3
"""Synchronize only the public update catalog. Payloads are served by the CDN."""
import json
import os
from pathlib import Path
import re
import tempfile
from urllib.request import HTTPRedirectHandler, Request, build_opener

ROOT = Path("/srv/piulink-update-catalog")
CATALOG = "https://raw.githubusercontent.com/ATIpiu/PiuLink-Community/refs/heads/main/updates/channels.json"
CDN = "https://gh-proxy.org/https://github.com/ATIpiu/PiuLink-Community/releases/download/"
LIMIT = 16 << 10
SAFE = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,150}")
HASH = re.compile(r"[a-f0-9]{64}")
VERSION = re.compile(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)")


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def field(record, key, pattern):
    value = record.get(key)
    if not isinstance(value, str) or not pattern.fullmatch(value):
        raise ValueError(f"invalid catalog {key}")
    return value


def sync():
    request = Request(CATALOG, headers={"User-Agent": "PiuLink-update-catalog/1", "Accept-Encoding": "identity"})
    with build_opener(NoRedirect()).open(request, timeout=15) as response:
        raw = response.read(LIMIT + 1)
    if len(raw) > LIMIT:
        raise ValueError("oversized update catalog")
    catalog = json.loads(raw)
    if not isinstance(catalog, dict) or not 1 <= len(catalog) <= 64:
        raise ValueError("invalid catalog")
    for channel, release in catalog.items():
        if not SAFE.fullmatch(channel) or not isinstance(release, dict):
            raise ValueError("invalid update channel")
        field(release, "version", VERSION)
        tag = field(release, "tag", SAFE)
        name = field(release, "name", SAFE)
        field(release, "sha256", HASH)
        field(release, "mapSha256", HASH)
        length = release.get("bytes")
        if type(length) is not int or not 1 <= length <= 1 << 30:
            raise ValueError("invalid installer size")
        release["cdnUrl"] = CDN + tag + "/" + name
    canonical = json.dumps(catalog, separators=(",", ":")).encode("utf-8") + b"\n"
    if len(canonical) > LIMIT:
        raise ValueError("generated catalog is oversized")
    final = ROOT / "channels.json"
    if final.is_file() and final.read_bytes() == canonical:
        return
    with tempfile.NamedTemporaryFile(dir=ROOT, delete=False) as output:
        pending = Path(output.name)
        try:
            output.write(canonical)
            output.flush()
            os.fsync(output.fileno())
            pending.chmod(0o644)
            os.replace(pending, final)
        finally:
            pending.unlink(missing_ok=True)
    print(f"Published {len(catalog)} channels in {len(canonical)} bytes; no release files transferred")


if __name__ == "__main__":
    sync()
