#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
export GIO_USE_VFS=local
export GSETTINGS_BACKEND=memory
timeout 15s gjs -m tests/gnome/shake.js
timeout 15s gjs -m tests/gnome/policy.js
timeout 15s gjs -m tests/gnome/window-policy.js
timeout 15s dbus-run-session -- gjs -m tests/gnome/bridge.js
