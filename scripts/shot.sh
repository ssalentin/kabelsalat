#!/usr/bin/env bash
# Screenshot of one kabelsalat window, never of the screen (AGENTS.md rule 108).
# `grim -T` copies the window's own buffer, so other windows, notifications and
# bars cannot end up in the image, even when they lie on top of it.
# Usage: scripts/shot.sh <out.png> [pid] [title]
#   pid: required when several run; title: a substring of a plugin editor
#   window's title (class kabelsalat-plugin) to capture that editor instead.
set -euo pipefail
OUT=${1:?usage: shot.sh <out.png> [pid]}
PID=${2:-}
TITLE=${3:-}
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
export WAYLAND_DISPLAY=${WAYLAND_DISPLAY:-wayland-1}
windows() {
  if [ -n "${NIRI_SOCKET:-}" ]; then
    # Niri's IPC id is its ext-foreign-toplevel-list identifier.
    niri msg -j windows
  elif [ -n "${SWAYSOCK:-}" ]; then
    swaymsg -t get_tree -r | python3 "$(dirname "$0")/sway-windows.py"
  else
    if [ -z "${HYPRLAND_INSTANCE_SIGNATURE:-}" ]; then
      HYPRLAND_INSTANCE_SIGNATURE=$(ls "$XDG_RUNTIME_DIR/hypr/" | head -1)
      export HYPRLAND_INSTANCE_SIGNATURE
    fi
    hyprctl clients -j
  fi
}

ID=$(windows | python3 -c '
import json, sys
pid, title = sys.argv[1:]
app = "kabelsalat-plugin" if title else "kabelsalat"
wins = [w for w in json.load(sys.stdin)
        if w.get("app_id", w.get("class")) == app and (not pid or str(w["pid"]) == pid)
        and title in (w["title"] or "")]
if len(wins) != 1:
    requested = pid or "any"
    sys.exit(f"shot.sh: need exactly one kabelsalat window (pid={requested}), found {len(wins)}")
w = wins[0]
print(w["id"] if "app_id" in w else w["stableId"])
' "$PID" "$TITLE")

grim -T "$ID" "$OUT"
echo "shot.sh: $OUT ($(magick identify -format '%wx%h' "$OUT" 2>/dev/null || echo '?'))"
