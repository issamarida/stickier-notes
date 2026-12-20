#!/bin/sh
# Measures Stickier Notes on this machine: time to the first frame, memory, CPU while idle and
# the program's size. Linux only (it reads /proc). Run it inside a desktop session:
#
#   scripts/benchmark.sh [program]     default: target/release/stickier-notes, else the installed one
#
# Every run uses a new, empty notes folder, so your own notes are never opened. A note window
# flashes open 10 times, then one stays open for about 15 seconds while CPU use is measured.
# To measure X11 on a Wayland desktop, run it as `env -u WAYLAND_DISPLAY scripts/benchmark.sh`.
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
trap '[ -n "$pid" ] && kill "$pid" 2>/dev/null; rm -rf "$tmp"' EXIT INT TERM
export STICKIER_NOTES_DATA_DIR="$tmp/notes"

# Rust prints durations like 850µs, 23.4ms or 1.2s; turn them into milliseconds.
to_ms() { awk '{ v = $1 + 0; if ($1 ~ /µs$/) v /= 1000; else if ($1 ~ /[0-9]s$/ && $1 !~ /ms$/) v *= 1000; printf "%.1f\n", v }'; }
median() { sort -n | awk '{ a[NR] = $1 } END { m = (NR % 2) ? a[(NR + 1) / 2] : (a[NR / 2] + a[NR / 2 + 1]) / 2; printf "%.1f (min %.1f, max %.1f)", m, a[1], a[NR] }'; }

if [ -n "${WAYLAND_DISPLAY:-}" ]; then shown_on=Wayland; else shown_on=X11; fi
echo "Program: $bin ($("$bin" --version 2>/dev/null || echo unknown version)), on $shown_on"
echo

: > "$tmp/frame"; : > "$tmp/rss"; : > "$tmp/wall"
i=0
while [ "$i" -lt "$runs" ]; do
    start=$(date +%s%N)
    out=$("$bin" --measure-startup 2>&1)
    end=$(date +%s%N)
    echo "$out" | sed -n 's/^first frame on screen: //p' | to_ms >> "$tmp/frame"
    echo "$out" | sed -n 's/^memory in use: \([0-9]*\) KB/\1/p' >> "$tmp/rss"
    echo $(((end - start) / 1000)) | awk '{ printf "%.1f\n", $1 / 1000 }' >> "$tmp/wall"
    i=$((i + 1))
done
[ -s "$tmp/frame" ] || { echo "the note never reached the screen:" >&2; echo "$out" >&2; exit 1; }

# Then one note left open, as in normal use: memory once the system fonts have loaded in the
# background, and the CPU time and wakeups of all its threads while nobody touches it.
"$bin" > "$tmp/log" 2>&1 &
pid=$!
sleep 4
kill -0 "$pid" 2>/dev/null || { echo "the app quit early (is another copy running? quit it first):" >&2; cat "$tmp/log" >&2; exit 1; }
# utime and stime, counted after the ")" that ends the thread's name (names may hold spaces).
ticks() { cat /proc/"$pid"/task/*/stat | sed 's/.*) //' | awk '{ s += $12 + $13 } END { print s }'; }
switches() { cat /proc/"$pid"/task/*/status | awk '/ctxt_switches/ { s += $2 } END { print s }'; }
rss_idle=$(awk '/^VmRSS:/ { print $2 }' /proc/"$pid"/status)
threads=$(ls /proc/"$pid"/task | wc -l)
t0=$(ticks); w0=$(switches)
sleep "$idle"
t1=$(ticks); w1=$(switches)
kill "$pid"; wait "$pid" 2>/dev/null || true; pid=
hz=$(getconf CLK_TCK)

size=$(wc -c < "$bin")
# Decimal megabytes (1 MB = 1,000,000 bytes) throughout; /proc counts memory in KiB.
kb_to_mb() { awk '{ printf "%.1f MB", $1 * 1024 / 1000000 }'; }
echo "| | |"
echo "|---|---|"
echo "| Note on screen after launch (median of $runs) | $(median < "$tmp/frame") ms |"
echo "| Whole run: launch, draw the note, quit | $(median < "$tmp/wall") ms |"
echo "| Memory with the note on screen | $(sort -n "$tmp/rss" | awk '{ a[NR] = $1 } END { print a[int((NR + 1) / 2)] }' | kb_to_mb) |"
echo "| Memory once system fonts have loaded | $(echo "$rss_idle" | kb_to_mb) |"
echo "| CPU time used in ${idle} s of idle ($threads threads) | $(((t1 - t0) * 1000 / hz)) ms |"
echo "| Thread wakeups in ${idle} s of idle | $((w1 - w0)) |"
echo "| Program size | $(echo "$size" | awk '{ printf "%.1f MB", $1 / 1000000 }') |"
