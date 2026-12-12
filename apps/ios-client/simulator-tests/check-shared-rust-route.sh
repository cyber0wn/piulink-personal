#!/bin/bash
set -euo pipefail

test_dir="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$test_dir/../../.." && pwd)"
project=${1:?Usage: check-shared-rust-route.sh PREPARED_IOS_PROJECT [NATIVE_RUST_ARCHIVE]}
portable="$root/engines/rust/integration/portable"
limelight="$project/moonlight-common/moonlight-common-c/src"
target_dir="${CARGO_TARGET_DIR:-$root/work/ios-policy-native}"
archive=${2:-"$target_dir/release/libpiulink_stream_core.a"}
if [[ $# -lt 2 ]]; then
    cargo build --locked --release --manifest-path "$portable/Cargo.toml" --target-dir "$target_dir"
fi

scratch="$(mktemp -d)"
trap 'rm -f "$scratch/check-shared-rust-route"; rmdir "$scratch"' EXIT
xcrun --sdk macosx clang -fobjc-arc -Wall -Werror -framework Foundation -framework Security     -I "$test_dir/.." -I "$portable" -I "$limelight" "$test_dir/SharedRustRoute.m" "$archive"     -o "$scratch/check-shared-rust-route"
"$scratch/check-shared-rust-route"
