#!/bin/sh
# Measures Stickier Notes on this machine: time to the first frame, memory, CPU while idle and
# the program's size. Linux only (it reads /proc). Run it inside a desktop session:
#
#   scripts/benchmark.sh [program]     default: target/release/stickier-notes, else the installed one
#
# Every run uses a new, empty notes folder, so your own notes are never opened. A note window
# flashes open 10 times, then one stays open for about 15 seconds while CPU use is measured.
# On a Wayland desktop, `env -u WAYLAND_DISPLAY scripts/benchmark.sh` measures the app running
# through XWayland instead.
set -eu

bin=${1:-}
if [ -z "$bin" ]; then
    if [ -x target/release/stickier-notes ]; then bin=target/release/stickier-notes
    else bin=$(command -v stickier-notes) || { echo "no stickier-notes found; build it or pass its path" >&2; exit 1; }
    fi
fi
[ -r /proc/self/stat ] || { echo "this script needs Linux (/proc)" >&2; exit 1; }
[ -n "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ] || { echo "run it inside a desktop session" >&2; exit 1; }

runs=10
idle=10
tmp=$(mktemp -d)
pid=
cleanup() { [ -n "$pid" ] && kill "$pid" 2>/dev/null; rm -rf "$tmp"; }
trap cleanup EXIT
trap 'exit 130' INT TERM
# The second name is the one used before the rename, for an older program passed by hand.
export STICKIER_NOTES_DATA_DIR="$tmp/notes" STICKY_NOTE_DATA_DIR="$tmp/notes"

# Rust prints durations like 950ns, 850µs, 23.4ms or 1.2s; turn them into milliseconds.
to_ms() {
    awk '{ v = $1 + 0
           if ($1 ~ /ns$/) v /= 1000000; else if ($1 ~ /µs$/) v /= 1000
           else if ($1 !~ /ms$/ && $1 ~ /[0-9]s$/) v *= 1000
           printf "%.1f\n", v }'
}
# Median of a column of numbers, then the lowest and highest: "16.0 ms (14.2–18.3)".
median() {
    sort -n | awk -v unit="$1" '{ a[NR] = $1 } END {
        m = (NR % 2) ? a[(NR + 1) / 2] : (a[NR / 2] + a[NR / 2 + 1]) / 2
        printf "%.1f%s (%.1f–%.1f)", m, unit, a[1], a[NR] }'
}
# Decimal megabytes (1 MB = 1,000,000 bytes) throughout; /proc counts memory in KiB.
kb_to_mb() { awk '{ printf "%.1f", $1 * 1024 / 1000000 }'; }

if [ -n "${WAYLAND_DISPLAY:-}" ]; then shown_on=Wayland
elif [ "${XDG_SESSION_TYPE:-}" = wayland ]; then shown_on=XWayland
else shown_on=X11
fi
echo "Program: $bin ($("$bin" --version 2>/dev/null || echo unknown version)), on $shown_on"
echo

: > "$tmp/frame"; : > "$tmp/rss"; : > "$tmp/wall"
i=0
while [ "$i" -lt "$runs" ]; do
    start=$(date +%s%N)
    out=$("$bin" --measure-startup 2>&1) || { echo "the note didn't open:" >&2; echo "$out" >&2; exit 1; }
    end=$(date +%s%N)
    frame=$(echo "$out" | sed -n 's/^first frame on screen: //p')
    [ -n "$frame" ] || { echo "the note never reached the screen:" >&2; echo "$out" >&2; exit 1; }
    echo "$frame" | to_ms >> "$tmp/frame"
    echo "$out" | sed -n 's/^memory in use: \([0-9]*\) KB/\1/p' | kb_to_mb >> "$tmp/rss"
    echo $(((end - start) / 1000)) | awk '{ printf "%.1f\n", $1 / 1000 }' >> "$tmp/wall"
    i=$((i + 1))
done

# Then one note left open, as in normal use: memory once the system fonts have loaded in the
# background, and the CPU time and wakeups of the whole program while nobody touches it.
STICKIER_NOTES_TIMING=1 STICKY_NOTE_TIMING=1 "$bin" > "$tmp/log" 2>&1 &
pid=$!
waited=0
until grep -q "^system fonts ready" "$tmp/log"; do
    kill -0 "$pid" 2>/dev/null || { echo "the app quit early:" >&2; cat "$tmp/log" >&2; exit 1; }
    [ "$waited" -lt 300 ] || { echo "the system fonts didn't load within 30 s" >&2; exit 1; }
    sleep 0.1
    waited=$((waited + 1))
done
sleep 1
# utime + stime of the whole program, threads that have finished included. Counted after the
# ")" that ends the program's name, which may hold spaces.
ticks() { sed 's/.*) //' /proc/"$pid"/stat | awk '{ print $12 + $13 }'; }
# Wakeups: times a thread went to sleep and was woken again (voluntary context switches).
switches() { cat /proc/"$pid"/task/*/status | awk '/^voluntary_ctxt_switches/ { s += $2 } END { print s }'; }
threads() { ls /proc/"$pid"/task | wc -l; }
rss_idle=$(awk '/^VmRSS:/ { print $2 }' /proc/"$pid"/status | kb_to_mb)
n0=$(threads); t0=$(ticks); w0=$(switches)
sleep "$idle"
kill -0 "$pid" 2>/dev/null || { echo "the app quit while idle:" >&2; cat "$tmp/log" >&2; exit 1; }
n1=$(threads); t1=$(ticks); w1=$(switches)
kill "$pid"; wait "$pid" 2>/dev/null || true; pid=
[ "$n0" = "$n1" ] || { echo "a thread started or ended while idle ($n0 → $n1); run it again" >&2; exit 1; }
hz=$(getconf CLK_TCK)

echo "| On $shown_on | Median (lowest–highest) of $runs |"
echo "|---|---|"
echo "| First frame drawn after launch | $(median ' ms' < "$tmp/frame") |"
echo "| Launch, draw the note and quit again | $(median ' ms' < "$tmp/wall") |"
echo "| Memory with the first frame drawn | $(median ' MB' < "$tmp/rss") |"
echo "| Memory once system fonts have loaded | $rss_idle MB |"
echo "| CPU time used in ${idle} s of idle | $(((t1 - t0) * 1000 / hz)) ms |"
echo "| Wakeups of its $n1 threads in ${idle} s of idle | $((w1 - w0)) |"
echo "| Program size | $(wc -c < "$bin" | awk '{ printf "%.1f MB", $1 / 1000000 }') |"
