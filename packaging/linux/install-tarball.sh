#!/bin/sh
# Installs sticky-note from this folder for the current user, no root needed:
#   ./install.sh                                   into ~/.local
#   ~/.local/lib/sticky-note/uninstall.sh          removes it again (your notes stay)
# PREFIX=/some/where ./install.sh installs somewhere else (and uninstalls with
# /some/where/lib/sticky-note/uninstall.sh). The menu entry and autostart point at the program
# by its full path, because ~/.local/bin is often not on the desktop's PATH.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
if [ "$(basename "$0")" = uninstall.sh ]; then
    # The uninstaller sits in <prefix>/lib/sticky-note, so it removes what it was installed
    # with, whatever PREFIX says now.
    prefix=$(cd "$here/../.." && pwd)
else
    prefix=${PREFIX:-$HOME/.local}
fi
id=io.github.issamarida.stickynote
lib=$prefix/lib/sticky-note
# Every installed file, relative to the prefix, so the uninstaller works without this folder.
manifest=$lib/files

uninstall() {
    [ -f "$manifest" ] || { echo "no sticky-note install found in $prefix" >&2; exit 1; }
    # Start at login, if it was turned on for this copy (the same file `autostart on` writes).
    autostart="${XDG_CONFIG_HOME:-$HOME/.config}/autostart/$id.desktop"
    if [ -f "$autostart" ] && grep -qF "$prefix/bin/sticky-note" "$autostart"; then
        rm -f "$autostart"
    fi
    if [ -f "$manifest" ]; then
        while IFS= read -r f; do rm -f "$prefix/$f"; done < "$manifest"
    fi
    rm -rf "$prefix/share/plasma/plasmoids/$id" "$prefix/share/doc/sticky-note" "$lib"
    command -v update-desktop-database >/dev/null && update-desktop-database -q "$prefix/share/applications" || true
    echo "sticky-note removed from $prefix. Your notes are still in their folder."
}

if [ "$(basename "$0")" = uninstall.sh ]; then
    uninstall
    exit 0
fi

new_manifest=$(cd "$here" && find bin share -type f | sort)
printf '%s\n' "$new_manifest" | while IFS= read -r f; do
    mkdir -p "$prefix/$(dirname "$f")"
    # A new file, then a rename, so a running copy keeps working until it exits.
    cp "$here/$f" "$prefix/$f.new"
    mv -f "$prefix/$f.new" "$prefix/$f"
done
# Files an older version installed that this one no longer has.
if [ -f "$manifest" ]; then
    while IFS= read -r f; do
        printf '%s\n' "$new_manifest" | grep -qxF "$f" || rm -f "$prefix/$f"
    done < "$manifest"
fi
mkdir -p "$lib"
printf '%s\n' "$new_manifest" > "$manifest"
cp "$here/install.sh" "$lib/uninstall.sh.new"
chmod 755 "$lib/uninstall.sh.new"
mv -f "$lib/uninstall.sh.new" "$lib/uninstall.sh"

# Point the menu entry at the program. Inside the quotes of an Exec line, \ " ` and $ take a
# backslash, which the file's own escaping doubles; % is written %%.
desktop="$prefix/share/applications/$id.desktop"
exec_path=$(printf '%s' "$prefix/bin/sticky-note" | sed 's/\\/\\\\\\\\/g; s/["`$]/\\\\&/g; s/%/%%/g')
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
echo "To remove it: $lib/uninstall.sh"
case ":$PATH:" in
*":$prefix/bin:"*) ;;
*) echo "To run it from a terminal, add $prefix/bin to your PATH." ;;
esac
