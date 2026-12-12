#!/usr/bin/env bash
set -euo pipefail

host_app=${1:?Pass the path to PiuLink.Host.Linux or its Release DLL}
profile=$(mktemp -d)
trap 'rm -rf -- "$profile"' EXIT
export PIULINK_DATA="$profile"

host() {
    if [[ "$host_app" == *.dll ]]; then dotnet "$host_app" "$@"; else "$host_app" "$@"; fi
}
check_status() {
    local status=0
    host doctor > "$profile/doctor.json" || status=$?
    [[ $status -eq 0 || $status -eq 1 ]]
    python3 - "$profile/doctor.json" "$1" "$2" <<'PY'
import json, sys
from pathlib import Path
text = Path(sys.argv[1]).read_text()
data = json.loads(text)
assert data["inviteEnabled"] is (sys.argv[2] == "on")
assert data["allowPublicDirect"] is (sys.argv[3] == "on")
assert "0" * 64 not in text
PY
}
check_status off on
# A login shell can export DISPLAY while xrandr is unavailable. Keep the
# invitation and network diagnosis readable even when the display is unknown.
if [[ "$host_app" != *.dll ]]; then
    mkdir "$profile/no-tools"
    status=0
    PATH="$profile/no-tools" DISPLAY=:99 PIULINK_CAPTURE_BACKEND=x11 "$host_app" doctor > "$profile/no-xrandr.json" || status=$?
    [[ $status -eq 0 || $status -eq 1 ]]
    python3 - "$profile/no-xrandr.json" <<'PY'
import json, sys
from pathlib import Path
data = json.loads(Path(sys.argv[1]).read_text())
assert data["display"] is None and data["inviteEnabled"] is False and data["allowPublicDirect"] is True
PY
fi
[[ ! -e "$profile/invite.key" && ! -e "$profile/invite.lock" ]]
official=$(host invite-service)
[[ "$official" == 'https://atipiu.org:8443/piulink/' ]]
[[ ! -e "$profile/invite-service" ]]
[[ $(host invite-service 'https://example.test:8443') == 'https://example.test:8443/piulink/' ]]
[[ $(host invite-service) == 'https://example.test:8443/piulink/' ]]
[[ $(stat -c '%a' "$profile/invite-service") == 600 ]]

if host invite-service 'http://example.test' >/dev/null 2>&1; then
    echo 'Insecure provider accepted.' >&2
    exit 1
fi
printf '%064d' 0 > "$profile/invite.key"
check_status on on
if host invite-service official >/dev/null 2>&1; then
    echo 'Provider changed while an invitation was active.' >&2
    exit 1
fi
[[ $(host invite-service) == 'https://example.test:8443/piulink/' ]]
host public-direct off >/dev/null
check_status off off
[[ ! -e "$profile/invite.key" ]]
if host invite </dev/null >"$profile/link" 2>"$profile/rejected"; then
    echo 'Disabled public direct policy allowed an invitation.' >&2
    exit 1
fi
grep -q 'Public direct connections are disabled' "$profile/rejected"
[[ ! -s "$profile/link" && ! -e "$profile/invite.key" ]]
host public-direct on >/dev/null
check_status off on
printf '%064d' 0 > "$profile/invite.key"
host invite-off >/dev/null
check_status off on
[[ $(host invite-service official) == "$official" ]]
[[ $(host invite-service) == "$official" ]]
printf '%s\n' 'PASS Linux Host invitation provider settings'
