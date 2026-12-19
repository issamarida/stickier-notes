#!/bin/sh
# Installs sticky-note from this folder for the current user, no root needed:
#   ./install.sh               into ~/.local
#   ./install.sh --uninstall   removes it again (your notes stay)
# PREFIX=/some/where ./install.sh installs somewhere else. The menu entry and autostart point
# at the program by its full path, because ~/.local/bin is often not on the desktop's PATH.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
prefix=${PREFIX:-$HOME/.local}
id=io.github.issamarida.stickynote

# Every file this installs, relative to the prefix.
files() {
    (cd "$here" && find bin share -type f | sort)
}

if [ "${1:-}" = --uninstall ]; then
    "$prefix/bin/sticky-note" autostart off 2>/dev/null || true
    files | while read -r f; do rm -f "$prefix/$f"; done
    rm -rf "$prefix/share/plasma/plasmoids/$id" "$prefix/share/doc/sticky-note"
    command -v update-desktop-database >/dev/null && update-desktop-database -q "$prefix/share/applications" || true
    echo "sticky-note removed from $prefix. Your notes are still in their folder."
    exit 0
fi

files | while read -r f; do
    mkdir -p "$prefix/$(dirname "$f")"
    # A new file, then a rename, so a running copy keeps working until it exits.
    cp "$here/$f" "$prefix/$f.new"
    mv -f "$prefix/$f.new" "$prefix/$f"
done
desktop="$prefix/share/applications/$id.desktop"
exec_path=$(printf '%s' "$prefix/bin/sticky-note" | sed 's/[\\"`$]/\\\\&/g; s/%/%%/g')
while IFS= read -r line; do
    case $line in
    Exec=*) printf 'Exec="%s"\n' "$exec_path" ;;
    *) printf '%s\n' "$line" ;;
    esac
done < "$desktop" > "$desktop.new"
mv -f "$desktop.new" "$desktop"
command -v update-desktop-database >/dev/null && update-desktop-database -q "$prefix/share/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$prefix/share/icons/hicolor" || true

echo "sticky-note installed in $prefix: open Sticky Note from your app menu."
case ":$PATH:" in
*":$prefix/bin:"*) ;;
*) echo "To run it from a terminal, add $prefix/bin to your PATH." ;;
esac
