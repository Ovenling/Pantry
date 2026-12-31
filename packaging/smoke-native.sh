#!/usr/bin/env bash
# Exercise the installed package without opening a display or starting a service.
set -euo pipefail
version=${1:?missing release version}
app=ing.ovenl.pantry
[[ $(/usr/bin/pantry --version) == "pantry $version" ]]
/usr/bin/pantry --help >/dev/null
/usr/bin/pantry-browser-host --help >/dev/null
test -s "/usr/lib/systemd/user/$app.service"
link="/usr/lib/systemd/user/graphical-session.target.wants/$app.service"
test -L "$link"
test "$link" -ef "/usr/lib/systemd/user/$app.service"
grep -Fxq 'ConditionEnvironment=|WAYLAND_DISPLAY' "$link"
grep -Fxq 'ConditionEnvironment=|DISPLAY' "$link"
test -s "/usr/share/icons/hicolor/512x512/apps/$app.png"
test -s "/usr/share/gnome-shell/extensions/$app/extension.js"
test -s /usr/share/doc/pantry/copyright
for binary in /usr/bin/pantry /usr/bin/pantry-browser-host; do
    links=$(ldd "$binary")
    [[ $links != *'not found'* && $links != *'/nix/store/'* ]]
done
desktop-file-validate "/usr/share/applications/$app.settings.desktop"
/usr/bin/pantry list-themes | grep -F 'Darcula' >/dev/null
for completion in bash-completion/completions/pantry zsh/site-functions/_pantry fish/vendor_completions.d/pantry.fish; do
    grep -F 'COMPLETE=' "/usr/share/$completion" >/dev/null
    if grep -F 'target/release/' "/usr/share/$completion"; then exit 1; fi
done
python3 - "$app" <<'PY'
import gzip
import json
from pathlib import Path
import struct
import subprocess
import sys

# debhelper can compress documentation while RPM keeps the original files.
notices = Path("/usr/share/doc/pantry/THIRD-PARTY-NOTICES.txt")
text = notices.read_bytes() if notices.exists() else gzip.decompress(Path(f"{notices}.gz").read_bytes())
if text != Path("packaging/THIRD-PARTY-NOTICES.txt").read_bytes():
    raise SystemExit("Installed third-party notices differ from the release sources")

for name in ("NOTICE.txt", "LICENSE-GRAPHICS"):
    installed = Path("/usr/share/doc/pantry") / f"Twemoji-{name}"
    if installed.is_file():
        contents = installed.read_bytes()
    else:
        contents = gzip.decompress(Path(f"{installed}.gz").read_bytes())
    if contents != (Path("assets/twemoji") / name).read_bytes():
        raise SystemExit(f"Installed Twemoji {name} differs from the bundled file")

app = sys.argv[1]
path, = Path("/usr").glob(f"lib*/mozilla/native-messaging-hosts/{app}.json")
host = json.loads(path.read_text())
assert host["name"] == app and host["type"] == "stdio"
assert host["path"] == "/usr/bin/pantry-browser-host"
identity = json.loads(Path("packaging/browser/identity.json").read_text())
assert host["allowed_extensions"] == [identity["firefoxId"]]
# Invalid messages are answered locally, without a browser, compositor or network.
reply = subprocess.check_output([host["path"]], input=struct.pack("=I", 2) + b"{}", timeout=10)
assert struct.unpack("=I", reply[:4])[0] == len(reply) - 4
assert json.loads(reply[4:])["code"] == "invalid-request"
PY
