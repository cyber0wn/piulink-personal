"""Build the suite's Linux sender from its recursive Sunshine checkout."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("build", type=Path)
    parser.add_argument("payload", type=Path)
    parser.add_argument("cmake_options", nargs="*")
    args = parser.parse_args()
    source, build, payload = (p.resolve() for p in (args.source, args.build, args.payload))
    revision = subprocess.check_output(["git", "-C", source, "rev-parse", "HEAD"], text=True).strip()
    if revision != "14ffa6fdaa53f7b51512be2b3d24f3939695403c":
        parser.error("Expected the Sunshine v2026.516.143833 checkout")
    include = Path(__file__).resolve().with_name("rust-sender.cmake")
    assets = Path("usr/share/piulink-host/sunshine")
    subprocess.run(["cmake", "-G", "Ninja", "-S", source, "-B", build, *args.cmake_options,
                    "-DCMAKE_BUILD_TYPE=Release", "-DBUILD_TESTS=OFF", "-DBUILD_DOCS=OFF",
                    "-DCMAKE_INSTALL_PREFIX=/usr", "-DSUNSHINE_ASSETS_DIR=share/piulink-host/sunshine",
                    "-DCMAKE_PROJECT_INCLUDE=" + str(include)], check=True)
    subprocess.run(["cmake", "--build", build, "--target", "sunshine", "web-ui", "--parallel",
                    str(min(os.cpu_count() or 1, 6))], check=True)
    payload.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as stage:
        subprocess.run(["cmake", "--install", build], env=dict(os.environ, DESTDIR=stage), check=True)
        src = Path(stage) / assets
        if not (src / "web/index.html").is_file():
            raise RuntimeError("Sunshine web assets are missing from the install tree")
        with tarfile.open(payload / "sunshine-assets.tar", "w", dereference=True) as archive:
            for path in sorted(src.rglob("*")):
                if path.is_file():
                    archive.add(path, arcname=Path("sunshine") / path.relative_to(src))
    shutil.copy2(build / "sunshine", payload / "sunshine")
    shutil.copyfile(source / "LICENSE", payload / "sunshine-LICENSE")


if __name__ == "__main__":
    main()
