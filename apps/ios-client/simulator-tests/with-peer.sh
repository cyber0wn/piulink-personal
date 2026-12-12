#!/bin/bash
# Run a disposable GameStream peer on the same macOS runner as the iPhone.
set -euo pipefail
test_dir="$PWD"
scratch="$RUNNER_TEMP/sunshine-test"
mkdir -p "$scratch/volume" "$scratch/state"
cd "$scratch"
cp "$HOME/piulink-qa-peer.dmg" sunshine.dmg
hdiutil attach -nobrowse -readonly -mountpoint "$scratch/volume" sunshine.dmg <<< Y
binary=$(find "$scratch/volume" -path '*/Contents/MacOS/*' -type f -iname sunshine | head -1)
test -x "$binary"
export PIULINK_TEST_PASSWORD=$(openssl rand -hex 20)
cat > "$scratch/state/sunshine.conf" <<EOF
min_log_level = 1
sunshine_name = PiuLink Simulator Host
origin_web_ui_allowed = pc
upnp = disabled
encoder = software
audio_sink = BlackHole 16ch
file_state = $scratch/state/sunshine_state.json
credentials_file = $scratch/state/sunshine_state.json
EOF
"$binary" "$scratch/state/sunshine.conf" --creds simtest "$PIULINK_TEST_PASSWORD"
"$binary" "$scratch/state/sunshine.conf" > "$scratch/host.log" 2>&1 &
host_pid=$!
# Keep the source device clock active across AVFoundation capture startup.
sox --buffer 65536 -q -t coreaudio 'BlackHole 16ch' -n >"$scratch/source-clock.log" 2>&1 &
source_clock=$!
trap 'kill "$source_clock" "$host_pid" 2>/dev/null || true' EXIT
for i in {1..60}; do
  if curl --noproxy '*' -fsS http://127.0.0.1:47989/serverinfo | grep -q 'PiuLink Simulator Host'; then break; fi
  if ! kill -0 "$host_pid" 2>/dev/null; then tail -30 "$scratch/host.log"; exit 1; fi
  sleep 1
done
curl --noproxy '*' -fsS http://127.0.0.1:47989/serverinfo | grep -q 'PiuLink Simulator Host'
cd "$test_dir"
set +e
"$@"
test_rc=$?
set -e
grep -Ei 'display|screen recording|capture|encoder|permission|microphone|audio sample|audio device|audio sink|client connected|streaming session' "$scratch/host.log" | tail -80 || true
exit "$test_rc"
