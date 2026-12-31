#!/usr/bin/env bash
# Stage the distro-owned files. Never touch user profiles or activate services.
set -euo pipefail
root=${1:?missing staging root}
libdir=${2:?missing Mozilla library directory}
app=ing.ovenl.pantry
for binary in pantry pantry-browser-host; do
    install -Dm755 "target/release/$binary" "$root/usr/bin/$binary"
done
install -Dm644 LICENSE "$root/usr/share/doc/pantry/copyright"
install -Dm644 packaging/THIRD-PARTY-NOTICES.txt "$root/usr/share/doc/pantry/THIRD-PARTY-NOTICES.txt"
install -Dm644 cargo-sources/ovenling-hotkeys-*/LICENSE "$root/usr/share/doc/pantry/ovenling-hotkeys-LICENSE"
install -Dm644 cargo-sources/ovenling-hotkeys-*/protocols/xx-hotkey-v1.xml "$root/usr/share/doc/pantry/xx-hotkey-v1.xml"
install -Dm644 assets/material-icons/LICENSE "$root/usr/share/doc/pantry/Material-Icons.txt"
install -Dm644 assets/lucide/LICENSE "$root/usr/share/doc/pantry/Lucide.txt"
install -Dm644 assets/twemoji/NOTICE.txt "$root/usr/share/doc/pantry/Twemoji-NOTICE.txt"
install -Dm644 assets/twemoji/LICENSE-GRAPHICS "$root/usr/share/doc/pantry/Twemoji-LICENSE-GRAPHICS"
units=$root/usr/lib/systemd/user
install -Dm644 "packaging/systemd/$app.service" "$units/$app.service"
install -d "$units/graphical-session.target.wants"
ln -sfn "../$app.service" "$units/graphical-session.target.wants/$app.service"
install -Dm644 "packaging/desktop/$app.settings.desktop" "$root/usr/share/applications/$app.settings.desktop"
for icon in assets/icons/*x*/"$app.png"; do
    size=$(basename "$(dirname "$icon")")
    install -Dm644 "$icon" "$root/usr/share/icons/hicolor/$size/apps/$app.png"
done
install -Dm644 -t "$root/usr/share/gnome-shell/extensions/$app" gnome/extension/{metadata.json,*.js}

python3 - "$root" "$libdir" <<'PY'
import json
import os
from pathlib import Path
import subprocess
import sys

root = Path(sys.argv[1])
identity = json.loads(Path("packaging/browser/identity.json").read_text())
manifest = root / sys.argv[2].lstrip("/") / "mozilla/native-messaging-hosts" / (identity["host"] + ".json")
manifest.parent.mkdir(parents=True, exist_ok=True)
manifest.write_text(json.dumps({
    "name": identity["host"],
    "description": "Send to Pantry",
    "path": "/usr/bin/pantry-browser-host",
    "type": "stdio",
    "allowed_extensions": [identity["firefoxId"]],
}, indent=2) + "\n")

binary = Path("target/release/pantry").resolve()
for shell, relative in {
    "bash": "bash-completion/completions/pantry",
    "zsh": "zsh/site-functions/_pantry",
    "fish": "fish/vendor_completions.d/pantry.fish",
}.items():
    completed = subprocess.check_output([binary], env={**os.environ, "COMPLETE": shell}, text=True)
    output = root / "usr/share" / relative
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(completed.replace(str(binary), "pantry"))
PY
