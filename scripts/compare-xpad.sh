#!/bin/sh
# Measures Stickier Notes and xpad the same way, in a throwaway Arch Linux container with a
# virtual X11 screen (Xvfb): the time from launch until the note window is shown, and the
# memory each uses 3 seconds later. Median of 10 launches, after one launch that warms up.
# Needs Docker. Nothing touches your own desktop or notes.
#
#   scripts/compare-xpad.sh [program]     default: target/release/stickier-notes
set -eu
bin=$(realpath "${1:-target/release/stickier-notes}")
[ -x "$bin" ] || { echo "no program at $bin; run cargo build --release first" >&2; exit 1; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp "$bin" "$work/stickier-notes"

cat > "$work/measure.py" <<'EOF'
import os, statistics, subprocess, sys, tempfile, time
from Xlib import X, display

name, label, cmd = sys.argv[1], sys.argv[2], sys.argv[3:]
root = display.Display().screen().root

def shown():
    windows = [root]
    while windows:
        w = windows.pop()
        try:
            children = w.query_tree().children
        except Exception:
            continue
        for c in children:
            try:
                cls = c.get_wm_class()
                if cls and name in cls[1].lower() and c.get_attributes().map_state == X.IsViewable:
                    return True
            except Exception:
                pass
            windows.append(c)
    return False

times, memory = [], []
for run in range(11):
    home = tempfile.mkdtemp()
    env = dict(os.environ, HOME=home, XDG_CONFIG_HOME=home + "/.config",
               XDG_DATA_HOME=home + "/.local/share", XDG_CACHE_HOME=home + "/.cache",
               STICKIER_NOTES_DATA_DIR=home + "/notes")
    start = time.perf_counter()
    p = subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    while not shown():
        if time.perf_counter() - start > 10:
            sys.exit(name + ": no window after 10 s")
    ms = (time.perf_counter() - start) * 1000
    time.sleep(3)
    with open(f"/proc/{p.pid}/status") as f:
        kb = next(int(l.split()[1]) for l in f if l.startswith("VmRSS:"))
    p.kill()
    p.wait()
    time.sleep(0.3)
    if run > 0:
        times.append(ms)
        memory.append(kb * 1024 / 1e6)
print(f"| {label} | {statistics.median(times):.0f} ms (min {min(times):.0f}, max {max(times):.0f}) "
      f"| {statistics.median(memory):.1f} MB |")
EOF

cat > "$work/run.sh" <<'EOF'
set -e
pacman -Syu --noconfirm --needed xpad xorg-server-xvfb python-xlib ttf-dejavu \
    libxkbcommon-x11 libxcursor libxi >/dev/null 2>&1
echo "Arch Linux container, Xvfb; xpad $(pacman -Q xpad | cut -d' ' -f2)"
echo
Xvfb :9 -screen 0 1280x800x24 >/dev/null 2>&1 &
sleep 1
export DISPLAY=:9
echo "| | Window shown after launch | Memory after 3 s |"
echo "|---|---|---|"
python /w/measure.py stickier 'Stickier Notes' /w/stickier-notes
python /w/measure.py xpad xpad xpad
EOF

docker run --rm --network=host -v "$work:/w" archlinux:latest sh /w/run.sh
