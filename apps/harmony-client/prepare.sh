#!/usr/bin/env bash
set -euo pipefail
port=$(cd -- "$(dirname -- "$0")" && pwd)
git apply "$port/piulink.patch" "$port/update-ui.patch" "$port/audio-playout.patch"
git apply "$port/peer-confirmation.patch"
cp -- "$port/ReleaseUpdate.ets" entry/src/main/ets/service/
cp -- "$port/UpdatePage.ets" entry/src/main/ets/pages/

"${PYTHON:-python3}" "$port/../../packages/client-security/prepare.py" harmony "$PWD"
git apply "$port/device-access.patch"
git apply "$port/stream-options.patch"
git apply "$port/video-size.patch"
git apply "$port/custom-port-and-home.patch"
git apply "$port/auto-codec.patch"
git apply "$port/invite-ux.patch"
git apply "$port/direct-desktop-launcher.patch"
"${PYTHON:-python3}" "$port/prepare-key-mapping.py" "$PWD"
git apply "$port/host-devices.patch"
cp -- "$port/UsbCompanionMicrophone.ets" "$port/DeviceAccess.ets" entry/src/main/ets/service/
cp -- "$port/AccessPrompt.ets" entry/src/main/ets/components/
core="$port/../../engines/rust/integration"
native=nativelib/src/main/cpp
"${PYTHON:-python3}" "$core/portable/client.py" harmony "$native/moonlight-common-c/src"
mkdir -p "$native/rust/integration/portable" "$native/rust/integration/wire" "$native/rust/client-core" "$native/rust/client-engine" "$native/rust/tunnel"
cp "$core/portable/"{Cargo.toml,Cargo.lock,lib.rs} "$core/portable/"*.rs "$native/rust/integration/portable/"
cp "$core/wire/"{Cargo.toml,Cargo.lock} "$core/wire/"*.rs "$native/rust/integration/wire/"
cp -r "$port/../../engines/rust/client-core/"* "$native/rust/client-core/"
cp -r "$port/../../engines/rust/client-engine/"* "$native/rust/client-engine/"
cp -r "$port/../../engines/rust/tunnel/"* "$native/rust/tunnel/"
cp "$core/portable/piulink_audio_playout.h" "$native/"
cp "$port/rust-core.cmake" "$native/"
printf '\n' >> "$native/CMakeLists.txt"
echo 'include("${CMAKE_CURRENT_LIST_DIR}/rust-core.cmake")' >> "$native/CMakeLists.txt"
