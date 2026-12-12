#!/bin/bash
set -euo pipefail

test_dir="$(cd "$(dirname "$0")" && pwd)"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
sdk="$(xcrun --sdk macosx --show-sdk-path)"
xcrun --sdk macosx clang -fobjc-arc -framework Foundation -Wl,-dead_strip \
    -I "$test_dir/.." -isystem "$sdk/usr/include/libxml2" -lxml2 \
    "$test_dir/CompanionEnrollmentRoute.m" -o "$scratch/check-companion-enrollment-route"
"$scratch/check-companion-enrollment-route"
