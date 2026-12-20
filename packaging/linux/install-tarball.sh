#!/bin/sh
# Installs sticky-note from this folder for the current user, no root needed:
#   ./install.sh                                   into ~/.local
#   ~/.local/lib/sticky-note/uninstall.sh          removes it again (your notes stay)
# PREFIX=/some/where ./install.sh installs somewhere else (and uninstalls with
# /some/where/lib/sticky-note/uninstall.sh). The menu entry and autostart point at the program
# by its full path, because ~/.local/bin is often not on the desktop's PATH.
#
# Only the files named in this folder's `files` list are copied, and only files sticky-note
# ships are ever removed, whatever else sits in this folder or the prefix.
set -eu
# With CDPATH set, `cd` prints the folder it found, which would end up in the paths below.
unset CDPATH
here=$(cd "$(dirname "$0")" && pwd)
id=io.github.issamarida.stickynote
if [ "$(basename "$0")" = uninstall.sh ]; then
    # The uninstaller sits in <prefix>/lib/sticky-note, so it removes what it was installed
    # with, whatever PREFIX says now.
    prefix=$(cd "$here/../.." && pwd)
else
    if [ $# -gt 0 ]; then
        printf 'install.sh takes no arguments. To remove sticky-note, run\n  %s\n' \
            "${PREFIX:-$HOME/.local}/lib/sticky-note/uninstall.sh" >&2
        exit 2
    fi
    prefix=${PREFIX:-$HOME/.local}
    mkdir -p "$prefix"
    prefix=$(cd "$prefix" && pwd)
    if [ "$(cd -P "$here" && pwd)" = "$(cd -P "$prefix" && pwd)" ]; then
        printf 'Unpack the download somewhere else (it installs into %s).\n' "$prefix" >&2
        exit 1
    fi
fi
lib=$prefix/lib/sticky-note
# Every installed file, relative to the prefix, so the uninstaller works without this folder.
manifest=$lib/files

# Whether `f` (relative to the prefix) is a file sticky-note ships. Nothing else is removed.
ours() {
    case $1 in
    "" | /* | */ | *..*) return 1 ;;
    bin/sticky-note | "share/applications/$id.desktop" | "share/metainfo/$id.metainfo.xml") ;;
    "share/icons/hicolor/"*"/apps/$id."* | "share/plasma/plasmoids/$id/"* | share/doc/sticky-note/*) ;;
    *) return 1 ;;
    esac
}

# How a path appears inside the quotes of a desktop file's Exec line: \ " ` and $ take a
# backslash, which the file's own escaping doubles; % is written %%.
exec_escape() {
    printf '%s' "$1" | sed 's/\\/\\\\\\\\/g; s/["`$]/\\\\&/g; s/%/%%/g'
}

# The widget and docs folders may be links to a working copy (a common way to develop a Plasma
# widget). Remove such links, never what they point at, so no file is written or deleted there.
unlink_dirs() {
    for d in "$prefix/share/plasma/plasmoids/$id" "$prefix/share/doc/sticky-note"; do
        if [ -L "$d" ]; then
            printf 'replacing the link %s (its target is left alone)\n' "$d" >&2
            rm -f "$d"
        fi
    done
}

uninstall() {
    [ -f "$manifest" ] || { printf 'no sticky-note install found in %s\n' "$prefix" >&2; exit 1; }
    # Start at login, if it was turned on for this copy. `autostart on` writes the program's
    # resolved path, escaped as above, and either the prefix or its bin folder may be a link.
    autostart="${XDG_CONFIG_HOME:-$HOME/.config}/autostart/$id.desktop"
    if [ -f "$autostart" ]; then
        for p in "$prefix/bin" "$(cd -P "$prefix" && pwd)/bin" "$(cd -P "$prefix/bin" 2>/dev/null && pwd)"; do
            if grep -qxF "Exec=\"$(exec_escape "$p/sticky-note")\"" "$autostart"; then
                rm -f "$autostart"
                break
            fi
        done
    fi
    unlink_dirs
    while IFS= read -r f; do
        if ours "$f"; then rm -f "$prefix/$f"; fi
    done < "$manifest"
    rm -rf "$prefix/share/plasma/plasmoids/$id" "$prefix/share/doc/sticky-note" "$lib"
    command -v update-desktop-database >/dev/null && update-desktop-database -q "$prefix/share/applications" || true
    printf 'sticky-note removed from %s. Your notes are still in their folder.\n' "$prefix"
}

if [ "$(basename "$0")" = uninstall.sh ]; then
    uninstall
    exit 0
fi

[ -f "$here/files" ] || { printf '%s/files is missing: download the release again\n' "$here" >&2; exit 1; }
while IFS= read -r f; do
    ours "$f" || { printf 'unexpected file in the list: %s\n' "$f" >&2; exit 1; }
    [ -f "$here/$f" ] || { printf '%s is missing: download the release again\n' "$here/$f" >&2; exit 1; }
done < "$here/files"
unlink_dirs
while IFS= read -r f; do
    mkdir -p "$prefix/$(dirname "$f")"
    # A new file, then a rename, so a running copy keeps working until it exits.
    cp "$here/$f" "$prefix/$f.new"
    mv -f "$prefix/$f.new" "$prefix/$f"
done < "$here/files"
# Files an older version installed that this one no longer has.
if [ -f "$manifest" ]; then
    while IFS= read -r f; do
        if ours "$f" && ! grep -qxF "$f" "$here/files"; then rm -f "$prefix/$f"; fi
    done < "$manifest"
fi
mkdir -p "$lib"
cp "$here/files" "$manifest.new"
mv -f "$manifest.new" "$manifest"
cp "$here/install.sh" "$lib/uninstall.sh.new"
chmod 755 "$lib/uninstall.sh.new"
mv -f "$lib/uninstall.sh.new" "$lib/uninstall.sh"

# Point the menu entry at the program.
desktop="$prefix/share/applications/$id.desktop"
exec_path=$(exec_escape "$prefix/bin/sticky-note")
while IFS= read -r line; do
    case $line in
    Exec=*) printf 'Exec="%s"\n' "$exec_path" ;;
    *) printf '%s\n' "$line" ;;
    esac
done < "$desktop" > "$desktop.new"
mv -f "$desktop.new" "$desktop"
command -v update-desktop-database >/dev/null && update-desktop-database -q "$prefix/share/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$prefix/share/icons/hicolor" || true

printf 'sticky-note installed in %s: open Sticky Note from your app menu.\n' "$prefix"
printf 'To remove it: %s\n' "$lib/uninstall.sh"
case ":$PATH:" in
*":$prefix/bin:"*) ;;
*) printf 'To run it from a terminal, add %s to your PATH.\n' "$prefix/bin" ;;
esac
