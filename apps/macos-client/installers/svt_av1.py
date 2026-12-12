"""Stage the pinned SVT-AV1 encoder for a macOS Host build."""

from hashlib import sha256
from io import BytesIO
from pathlib import Path
import shutil
import subprocess
import tarfile
from urllib.request import urlopen
from zipfile import ZipFile


VERSION = "4.0.1"
LIBRARY = "libSvtAv1Enc.dylib"
INSTALL_NAME = f"@loader_path/{LIBRARY}"
PACKAGES = {
    "arm64": (
        "https://conda.anaconda.org/conda-forge/osx-arm64/svt-av1-4.0.1-h0cb729a_0.conda",
        "bdef3c1c4d2a396ad4f7dc64c5e9a02d4c5a21ff93ed07a33e49574de5d2d18d",
    ),
    "x86_64": (
        "https://conda.anaconda.org/conda-forge/osx-64/svt-av1-4.0.1-h991f03e_0.conda",
        "5f8c150f558437364bfe6dade1a81cf1b3fe8ba291d8d8db01f889c32a310f08",
    ),
}
MAX_PACKAGE_BYTES = 16 * 1024 * 1024


def decompress(data):
    if executable := shutil.which("zstd"):
        return subprocess.run([executable, "-dc"], input=data, stdout=subprocess.PIPE, check=True).stdout
    try:
        import zstandard
    except ImportError:
        raise RuntimeError("Building the Host AV1 encoder requires zstd or the Python zstandard module.") from None
    with zstandard.ZstdDecompressor().stream_reader(BytesIO(data)) as stream:
        return stream.read()


def copy_file(source, target):
    target.parent.mkdir(parents=True, exist_ok=True)
    with source, target.open("wb") as output:
        shutil.copyfileobj(source, output)


def load_commands(path):
    output = subprocess.check_output(["xcrun", "otool", "-L", path], text=True)
    return [line.split()[0] for line in output.splitlines()[1:] if line.startswith("\t")]


def stage(arch, scratch, library, notices):
    url, expected_digest = PACKAGES[arch]
    with urlopen(url, timeout=30) as response:
        package = response.read(MAX_PACKAGE_BYTES + 1)
    if len(package) > MAX_PACKAGE_BYTES or sha256(package).hexdigest() != expected_digest:
        raise RuntimeError(f"SVT-AV1 {VERSION} {arch} package checksum mismatch.")

    headers = scratch / "include/svt-av1"
    release_library = f"lib/libSvtAv1Enc.{VERSION}.dylib"
    stem = Path(url).stem
    with ZipFile(BytesIO(package)) as archive:
        for part in ("pkg", "info"):
            raw = decompress(archive.read(f"{part}-{stem}.tar.zst"))
            with tarfile.open(fileobj=BytesIO(raw), mode="r:") as entries:
                for entry in entries:
                    if not entry.isfile():
                        continue
                    path = Path(entry.name)
                    if entry.name == release_library:
                        copy_file(entries.extractfile(entry), library)
                    elif path.parent.as_posix() == "include/svt-av1" and path.suffix == ".h":
                        copy_file(entries.extractfile(entry), headers / path.name)
                    elif path.is_relative_to("info/licenses"):
                        notice = path.relative_to("info/licenses")
                        if ".." in notice.parts:
                            raise RuntimeError(f"Invalid SVT-AV1 notice path: {entry.name}")
                        copy_file(entries.extractfile(entry), notices / notice)
    if not all(path.is_file() for path in (library, headers / "EbSvtAv1Enc.h", notices / "LICENSE.md")):
        raise RuntimeError(f"Incomplete SVT-AV1 {VERSION} {arch} package.")

    (notices / "SOURCE.txt").write_text(f"SVT-AV1 {VERSION}\nPackage: {url}\nSHA-256: {expected_digest}\n",
                                        encoding="utf-8")
    subprocess.run(["xcrun", "lipo", library, "-verify_arch", arch], check=True)
    subprocess.run(["xcrun", "install_name_tool", "-id", INSTALL_NAME, library], check=True)
    commands = load_commands(library)
    if not commands or commands[0] != INSTALL_NAME or any(
        not name.startswith(("/usr/lib/", "/System/Library/Frameworks/")) for name in commands[1:]
    ):
        raise RuntimeError(f"Unexpected SVT-AV1 runtime dependencies: {commands}")
    return headers
