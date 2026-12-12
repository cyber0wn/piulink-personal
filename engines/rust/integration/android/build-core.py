"""Compile the pure-Rust Android streaming & tunnel core (libmoonlight-core.so) for Android ABIs."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys

TARGETS = {
    "arm64-v8a": ("aarch64-linux-android", "aarch64-linux-android21-clang"),
    "armeabi-v7a": ("armv7-linux-androideabi", "armv7a-linux-androideabi21-clang"),
    "x86": ("i686-linux-android", "i686-linux-android21-clang"),
    "x86_64": ("x86_64-linux-android", "x86_64-linux-android21-clang"),
}

NDK_VERSION = "27.0.12077973"


def read_sdk_dir(android_project: Path) -> Path | None:
    local_props = android_project / "local.properties"
    if local_props.is_file():
        for line in local_props.read_text(encoding="utf-8", errors="ignore").splitlines():
            if line.strip().startswith("sdk.dir="):
                raw = line.split("=", 1)[1].strip()
                raw = raw.replace("\\:", ":").replace("\\\\", "\\")
                p = Path(raw)
                if p.is_dir():
                    return p
    for var in ("ANDROID_HOME", "ANDROID_SDK_ROOT"):
        val = os.environ.get(var)
        if val and Path(val).is_dir():
            return Path(val)
    return None


def find_ndk_llvm_bin(android_project: Path) -> Path:
    ndk_root = None
    for var in ("ANDROID_NDK_HOME", "ANDROID_NDK_ROOT", "NDK_HOME"):
        val = os.environ.get(var)
        if val and Path(val).is_dir():
            ndk_root = Path(val)
            break
    if ndk_root is None:
        sdk = read_sdk_dir(android_project)
        if sdk is not None:
            pinned = sdk / "ndk" / NDK_VERSION
            if pinned.is_dir():
                ndk_root = pinned
            elif (sdk / "ndk").is_dir():
                candidates = sorted([d for d in (sdk / "ndk").iterdir() if d.is_dir()])
                if candidates:
                    ndk_root = candidates[-1]
    if ndk_root is None:
        raise RuntimeError(
            "Android NDK not found. Configure sdk.dir in local.properties or set ANDROID_NDK_HOME."
        )
    prebuilt = ndk_root / "toolchains" / "llvm" / "prebuilt"
    hosts = [d for d in prebuilt.iterdir() if d.is_dir()]
    if not hosts:
        raise RuntimeError(f"No LLVM prebuilt host toolchain under {prebuilt}")
    return hosts[0] / "bin"


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("android_project", type=Path)
    parser.add_argument("--output-dir", type=Path, required=True)
    parser.add_argument("--root-output-dir", type=Path, default=None)
    parser.add_argument("--abi", type=str, default="")
    args = parser.parse_args()

    project = args.android_project.resolve()
    out_root = args.output_dir.resolve()
    crate_manifest = Path(__file__).resolve().parents[1] / "android-core" / "Cargo.toml"
    llvm_bin = find_ndk_llvm_bin(project)

    is_win = os.name == "nt"
    clang_ext = ".cmd" if is_win else ""
    exe_ext = ".exe" if is_win else ""
    cargo = shutil.which("cargo") or str(Path.home() / ".cargo" / "bin" / f"cargo{exe_ext}")
    ar_bin = str(llvm_bin / f"llvm-ar{exe_ext}")

    requested = [a.strip() for a in args.abi.split(",") if a.strip()]
    abis = requested if requested else list(TARGETS.keys())

    cache_root = os.environ.get("PIULINK_RUST_CACHE_ROOT", "").strip()
    cargo_target = os.environ.get("CARGO_TARGET_DIR", "").strip()
    if cache_root:
        target_dir = Path(cache_root) / "android-core"
    elif cargo_target:
        target_dir = Path(cargo_target)
    else:
        target_dir = project / ".rust-core-build"
    for abi in abis:
        if abi not in TARGETS:
            raise RuntimeError(f"Unsupported Android ABI: {abi}")
        triple, clang_stem = TARGETS[abi]
        clang_bin = str(llvm_bin / f"{clang_stem}{clang_ext}")
        env = os.environ.copy()
        triple_under = triple.replace("-", "_")
        triple_upper = triple_under.upper()
        env[f"CC_{triple_under}"] = clang_bin
        env[f"AR_{triple_under}"] = ar_bin
        env[f"CARGO_TARGET_{triple_upper}_LINKER"] = clang_bin

        cmd = [
            str(cargo),
            "build",
            "--locked",
            "--release",
            "--target",
            triple,
            "--manifest-path",
            str(crate_manifest),
            "--target-dir",
            str(target_dir),
        ]
        try:
            subprocess.run(cmd, env=env, check=True)
        except subprocess.CalledProcessError:
            if not is_win:
                raise
            subprocess.run(cmd + ["-j", "8"], env=env, check=True)
        built_so = target_dir / triple / "release" / "libmoonlight_core.so"
        dest_dir = out_root / abi
        dest_dir.mkdir(parents=True, exist_ok=True)
        shutil.copy2(built_so, dest_dir / "libmoonlight-core.so")
        if args.root_output_dir is not None:
            evdev_bin = target_dir / triple / "release" / "evdev_reader"
            root_dest = args.root_output_dir.resolve() / abi
            root_dest.mkdir(parents=True, exist_ok=True)
            shutil.copy2(evdev_bin, root_dest / "libevdev_reader.so")


if __name__ == "__main__":
    main()
