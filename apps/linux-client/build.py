"""Publish the shared Avalonia desktop client as a portable Linux archive."""
import argparse
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import xml.etree.ElementTree as ET


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runtime", choices=("linux-x64", "linux-arm64"), default="linux-x64")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--engine-payload", type=Path, help="Native receiver built by build-engine.py")
    args = parser.parse_args()
    project = Path(__file__).resolve().parents[1] / "macos-client/src/PiuLink.Mac/PiuLink.Mac.csproj"
    version = ET.parse(project).findtext("./PropertyGroup/Version")
    args.output.mkdir(parents=True, exist_ok=True)
    archive = args.output / f"PiuLink-Client-{version}-{args.runtime}.tar.gz"
    if archive.exists():
        parser.error(f"Archive already exists: {archive}")
    engine_files = ("PiuLink-Stream", "stream-engine-LICENSE", "gamecontrollerdb.txt", "gamecontrollerdb-LICENSE")
    if args.engine_payload:
        if any(not (args.engine_payload / name).is_file() for name in engine_files):
            parser.error("The receiver payload is incomplete")
        with (args.engine_payload / "PiuLink-Stream").open("rb") as executable:
            header = executable.read(20)
        machine = 0x3E if args.runtime == "linux-x64" else 0xB7
        if header[:6] != b"\x7fELF\x02\x01" or int.from_bytes(header[18:20], "little") != machine:
            parser.error(f"The receiver must be a native {args.runtime} executable")
    with tempfile.TemporaryDirectory(dir=args.output) as stage:
        payload = Path(stage) / "PiuLink"
        subprocess.run(["dotnet", "publish", str(project), "-c", "Release", "-r", args.runtime,
                        "--self-contained", "true", "-p:DebugType=None", "-p:DebugSymbols=false", "-o", str(payload)], check=True)
        if not (payload / "PiuLink.Linux").is_file():
            raise FileNotFoundError("Linux apphost missing from publish output")
        if args.engine_payload:
            engine = payload / "engine"
            engine.mkdir(exist_ok=True)
            for name in engine_files:
                shutil.copyfile(args.engine_payload / name, engine / name)
        strip_bin = shutil.which("strip")
        if strip_bin:
            for candidate in (payload / "piulink-direct", payload / "engine/PiuLink-Stream"):
                if candidate.is_file():
                    subprocess.run([strip_bin, "--strip-unneeded", str(candidate)], check=True)
            for item in payload.rglob("*"):
                if not item.is_file() or item.is_symlink():
                    continue
                if item.name.endswith(".so") or ".so." in item.name:
                    with item.open("rb") as elf:
                        if elf.read(4) == b"\x7fELF":
                            subprocess.run([strip_bin, "--strip-debug", str(item)], check=False)
        staging_archive = Path(stage) / archive.name
        with tarfile.open(staging_archive, "w:gz", compresslevel=9) as bundle:
            for item in sorted(payload.rglob("*")):
                if item.is_file():
                    info = bundle.gettarinfo(str(item), str(item.relative_to(payload.parent)).replace("\\", "/"))
                    info.mode = 0o755 if item.name in ("PiuLink.Linux", "piulink-direct", "PiuLink-Stream") else 0o644
                    info.mtime = info.uid = info.gid = 0
                    info.uname = info.gname = ""
                    with item.open("rb") as source:
                        bundle.addfile(info, source)
        staging_archive.rename(archive)
    print(archive)


if __name__ == "__main__":
    main()
