#!/bin/sh
# Measures Stickier Notes and xpad the same way, in a throwaway Arch Linux container with a
# virtual X11 screen (Xvfb): the time from launch until the note window is shown, and the
# memory each uses 3 seconds later. Median of 10 launches, after one launch that warms up.
# Needs Docker on x86_64 Linux. Nothing touches your own desktop or notes. These numbers come
# from a bare X server with no desktop around it; on a real desktop both apps take longer.
#
#   scripts/compare-xpad.sh [program]     default: target/release/stickier-notes
set -eu
[ "$(uname -s) $(uname -m)" = "Linux x86_64" ] || { echo "this script needs x86_64 Linux" >&2; exit 1; }
bin=$(realpath "${1:-target/release/stickier-notes}")
[ -x "$bin" ] || { echo "no program at $bin; run cargo build --release first" >&2; exit 1; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT TERM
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
trap 'exit 130' INT TERM
pacman -Syu --noconfirm --needed xpad xorg-server-xvfb python-xlib ttf-dejavu \
    libxkbcommon-x11 libxcursor libxi > /tmp/pacman.log 2>&1 || { cat /tmp/pacman.log; exit 1; }
echo "Arch Linux container, Xvfb; xpad $(pacman -Q xpad | cut -d' ' -f2)"
echo
# Host networking (below) shares the host's abstract X sockets, so pick a free display number.
display=73
while [ -e /tmp/.X11-unix/X$display ] || grep -q "@/tmp/.X11-unix/X$display\$" /proc/net/unix; do
    display=$((display + 1))
done
Xvfb :$display -screen 0 1280x800x24 >/dev/null 2>&1 &
sleep 1
export DISPLAY=:$display
echo "| | Window shown after launch | Memory after 3 s |"
echo "|---|---|---|"
python /w/measure.py stickier 'Stickier Notes' /w/stickier-notes
python /w/measure.py xpad xpad xpad
EOF

# Host networking: Docker's bridge networking doesn't work on every machine, and pacman needs
# the network. --init with TINI_KILL_PROCESS_GROUP passes Ctrl-C to every process in the
# container, so it stops at once instead of finishing the run.
docker run --rm --init -e TINI_KILL_PROCESS_GROUP=1 --network=host -v "$work:/w" archlinux:latest sh /w/run.sh
