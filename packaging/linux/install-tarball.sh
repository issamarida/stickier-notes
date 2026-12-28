#!/bin/sh
# Installs stickier-notes from this folder for the current user, no root needed:
#   ./install.sh                                      into ~/.local
#   ~/.local/lib/stickier-notes/uninstall.sh          removes it again (your notes stay)
# PREFIX=/some/where ./install.sh installs somewhere else (and uninstalls with
# /some/where/lib/stickier-notes/uninstall.sh). The menu entry and autostart point at the program
# by its full path, because ~/.local/bin is often not on the desktop's PATH.
#
# Only the files named in this folder's `files` list are copied, and only files stickier-notes
# ships (and its own widget and docs folders, once empty) are ever removed, whatever else sits
# in this folder or the prefix. Shared folders such as share/icons stay, as with a package.
set -eu
# With CDPATH set, `cd` prints the folder it found, which would end up in the paths below.
unset CDPATH
here=$(cd "$(dirname "$0")" && pwd)
id=io.github.issamarida.stickiernotes
widget_id=io.github.issamarida.stickynote  # the widget keeps its first plugin id
if [ "$(basename "$0")" = uninstall.sh ]; then
    # The uninstaller sits in <prefix>/lib/stickier-notes, so it removes what it was installed
    # with, whatever PREFIX says now.
    prefix=$(cd "$here/../.." && pwd)
else
    if [ $# -gt 0 ]; then
        printf 'install.sh takes no arguments. To remove stickier-notes, run\n  %s\n' \
            "${PREFIX:-$HOME/.local}/lib/stickier-notes/uninstall.sh" >&2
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
lib=$prefix/lib/stickier-notes
# Every installed file, relative to the prefix, so the uninstaller works without this folder.
manifest=$lib/files

# Whether `f` (relative to the prefix) is a file stickier-notes ships. Nothing else is removed.
ours() {
    case $1 in
    "" | /* | */ | *..* | . | ./* | */. | */./*) return 1 ;;
    bin/stickier-notes | "share/metainfo/$id.metainfo.xml") ;;
    "share/applications/$id.desktop" | "share/applications/$id.board.desktop") ;;
    "share/icons/hicolor/"*"/apps/$id."* | "share/plasma/plasmoids/$widget_id/"* | share/doc/stickier-notes/*) ;;
    *) return 1 ;;
    esac
}

# Removes the listed file `f` if it is ours. A folder of the user's in its place stays.
remove() {
    if ours "$1" && { [ -L "$prefix/$1" ] || [ ! -d "$prefix/$1" ]; }; then
        rm -f "$prefix/$1"
    fi
}

# How a path appears inside the quotes of a desktop file's Exec line: \ " ` and $ take a
# backslash, which the file's own escaping doubles; % is written %%.
exec_escape() {
    printf '%s' "$1" | sed 's/\\/\\\\\\\\/g; s/["`$]/\\\\&/g; s/%/%%/g'
}

# The widget and docs folders may be links to a working copy (a common way to develop a Plasma
# widget). Remove such links, never what they point at, so no file is written or deleted there.
unlink_dirs() {
    for d in "$prefix/share/plasma/plasmoids/$widget_id" "$prefix/share/doc/stickier-notes"; do
        if [ -L "$d" ]; then
            printf 'replacing the link %s (its target is left alone)\n' "$d" >&2
            rm -f "$d"
        fi
    done
}

uninstall() {
    [ -f "$manifest" ] || { printf 'no stickier-notes install found in %s\n' "$prefix" >&2; exit 1; }
    # Start at login, if it was turned on for this copy. `autostart on` writes the program's
    # resolved path, escaped as above, and either the prefix or its bin folder may be a link.
    # The program ignores a relative XDG_CONFIG_HOME, so this does too.
    case ${XDG_CONFIG_HOME:-} in
    /*) autostart=$XDG_CONFIG_HOME ;;
    *) autostart=$HOME/.config ;;
    esac
    autostart=$autostart/autostart/$id.desktop
    if [ -f "$autostart" ]; then
        for p in "$prefix/bin" "$(cd -P "$prefix" && pwd)/bin" "$(cd -P "$prefix/bin" 2>/dev/null && pwd)"; do
            if grep -qxF "Exec=\"$(exec_escape "$p/stickier-notes")\"" "$autostart"; then
                rm -f "$autostart"
                break
            fi
        done
    fi
    unlink_dirs
    while IFS= read -r f; do
        remove "$f"
    done < "$manifest"
    # Folders only once empty: a widget folder may also hold someone's own files (a clone).
    find "$prefix/share/plasma/plasmoids/$widget_id" "$prefix/share/doc/stickier-notes" -depth -type d \
        -empty -exec rmdir {} \; 2>/dev/null || true
    rm -f "$manifest" "$lib/uninstall.sh"
    rmdir "$lib" 2>/dev/null || true
    command -v update-desktop-database >/dev/null && update-desktop-database -q "$prefix/share/applications" || true
    printf 'stickier-notes removed from %s. Your notes are still in their folder.\n' "$prefix"
}

if [ "$(basename "$0")" = uninstall.sh ]; then
    uninstall
    exit 0
fi

[ -f "$here/files" ] || { printf '%s/files is missing: download the release again\n' "$here" >&2; exit 1; }
while IFS= read -r f; do
    ours "$f" || { printf 'unexpected file in the list: %s\n' "$f" >&2; exit 1; }
    [ -f "$here/$f" ] || { printf '%s is missing: download the release again\n' "$here/$f" >&2; exit 1; }
    if [ -d "$prefix/$f" ] && [ ! -L "$prefix/$f" ]; then
        printf '%s is a folder; move it away and run this again\n' "$prefix/$f" >&2
        exit 1
    fi
done < "$here/files"
unlink_dirs
# The uninstaller and a list of everything this and an earlier version installed come first, so
# an install that stops partway can still be removed.
mkdir -p "$lib"
{ if [ -f "$manifest" ]; then cat "$manifest"; fi; cat "$here/files"; } | LC_ALL=C sort -u > "$manifest.new"
mv -f "$manifest.new" "$manifest"
rm -f "$lib/uninstall.sh.new"
cp "$here/install.sh" "$lib/uninstall.sh.new"
chmod 755 "$lib/uninstall.sh.new"
mv -f "$lib/uninstall.sh.new" "$lib/uninstall.sh"
while IFS= read -r f; do
    mkdir -p "$prefix/$(dirname "$f")"
    # A new file, then a rename, so a running copy keeps working until it exits.
    rm -f "$prefix/$f.new"
    cp "$here/$f" "$prefix/$f.new"
    mv -f "$prefix/$f.new" "$prefix/$f"
done < "$here/files"
# Files an older version installed that this one no longer has.
if [ -f "$manifest" ]; then
    while IFS= read -r f; do
        if ! grep -qxF "$f" "$here/files"; then remove "$f"; fi
    done < "$manifest"
fi
cp "$here/files" "$manifest.new"
mv -f "$manifest.new" "$manifest"

# Point the menu entries at the program.
exec_path=$(exec_escape "$prefix/bin/stickier-notes")
for desktop in "$prefix/share/applications/$id.desktop" "$prefix/share/applications/$id.board.desktop"; do
    while IFS= read -r line; do
        case $line in
        # With what follows the program's name: the board and the menu's actions have arguments.
        Exec=stickier-notes*) printf 'Exec="%s"%s\n' "$exec_path" "${line#Exec=stickier-notes}" ;;
        *) printf '%s\n' "$line" ;;
        esac
    done < "$desktop" > "$desktop.new"
    mv -f "$desktop.new" "$desktop"
done
command -v update-desktop-database >/dev/null && update-desktop-database -q "$prefix/share/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$prefix/share/icons/hicolor" || true

printf 'stickier-notes installed in %s: open Stickier Notes from your app menu.\n' "$prefix"
printf 'To remove it: %s\n' "$lib/uninstall.sh"
case ":$PATH:" in
*":$prefix/bin:"*) ;;
*) printf 'To run it from a terminal, add %s to your PATH.\n' "$prefix/bin" ;;
esac
