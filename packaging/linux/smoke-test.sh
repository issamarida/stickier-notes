#!/bin/sh
# Installs one Linux download on a clean system and checks that it works:
#   smoke-test.sh <deb|rpm|arch|tarball|appimage> <file> <expected version>
# Runs as root in a fresh distro container (deb/rpm/arch) or on the CI machine (tarball,
# appimage). Checks the version, the headless self-test, the desktop files, that a note
# window opens on X11 (Xvfb) and on Wayland (headless Weston) with only the declared
# dependencies, and that removing the package removes the program.
set -eu
kind=$1
file=$(realpath "$2")
version=$3
id=io.github.issamarida.stickiernotes
widget_id=io.github.issamarida.stickynote

say() { printf '\n== %s\n' "$*"; }
fail() { echo "FAIL: $*" >&2; exit 1; }

if [ "$(id -u)" = 0 ]; then sudo=; else sudo=sudo; fi
tools() { fail "no package manager for the test tools"; }
if command -v apt-get >/dev/null; then
    export DEBIAN_FRONTEND=noninteractive
    $sudo apt-get update -q >/dev/null
    tools() { $sudo apt-get install -yq --no-install-recommends "$@" >/dev/null; }
    test_tools="xvfb weston desktop-file-utils appstream"
    desktop_libs="libxkbcommon0 libxkbcommon-x11-0 libx11-6 libx11-xcb1 libxcursor1 libxi6 libwayland-client0"
elif command -v dnf >/dev/null; then
    tools() { $sudo dnf install -yq "$@" >/dev/null; }
    test_tools="xorg-x11-server-Xvfb weston desktop-file-utils appstream"
    desktop_libs="libxkbcommon libxkbcommon-x11 libX11 libX11-xcb libXcursor libXi libwayland-client"
elif command -v pacman >/dev/null; then
    $sudo pacman -Syu --noconfirm --needed >/dev/null
    tools() { $sudo pacman -S --noconfirm --needed "$@" >/dev/null; }
    test_tools="xorg-server-xvfb weston desktop-file-utils appstream"
    desktop_libs="libxkbcommon libxkbcommon-x11 libx11 libxcursor libxi wayland"
fi

say "install $kind"
case $kind in
deb) $sudo apt-get install -yq "$file" ;;
rpm) $sudo dnf install -yq "$file" ;;
arch) $sudo pacman -U --noconfirm "$file" ;;
tarball)
    # As the README's line does.
    unpacked=$(mktemp -d)
    tar -xzf "$file" -C "$unpacked"
    "$unpacked"/stickier-notes-linux-*/install.sh
    prefix=$HOME/.local
    export PATH="$prefix/bin:$PATH"
    ;;
appimage)
    mkdir -p "$HOME/bin"
    cp "$file" "$HOME/bin/stickier-notes"
    chmod +x "$HOME/bin/stickier-notes"
    # CI machines have no FUSE; the AppImage runs from a temporary copy instead.
    export APPIMAGE_EXTRACT_AND_RUN=1 PATH="$HOME/bin:$PATH"
    ;;
*) fail "unknown kind $kind" ;;
esac
say "version and self-test, before any test tools are installed"
out=$(stickier-notes --version)
echo "$out"
[ "$out" = "stickier-notes $version" ] || fail "expected stickier-notes $version"
stickier-notes --self-test

# The program loads these libraries when it opens a window. The package must have brought
# them, before Xvfb and Weston (installed next) bring their own.
case $kind in
deb | rpm | arch)
    say "libraries the window needs came with the package"
    for lib in libxkbcommon.so.0 libxkbcommon-x11.so.0 libX11.so.6 libX11-xcb.so.1 \
        libXcursor.so.1 libXi.so.6 libwayland-client.so.0; do
        ldconfig -p | grep -q "^[[:space:]]*$lib " || fail "$lib isn't installed"
        echo "ok  $lib"
    done
    ;;
esac

say "install test tools"
tools $test_tools
case $kind in
tarball | appimage)
    # These use the system's X11 and Wayland libraries, which every desktop has but a bare
    # CI machine may not.
    say "install the desktop libraries a portable download uses"
    tools $desktop_libs
    ;;
esac

case $kind in
deb | rpm | arch) share=/usr/share ;;
tarball) share=$prefix/share ;;
*) share= ;;
esac
if [ -n "$share" ]; then
    say "desktop integration in $share"
    for f in "applications/$id.desktop" "applications/$id.board.desktop" "metainfo/$id.metainfo.xml" \
        "icons/hicolor/256x256/apps/$id.png" "icons/hicolor/scalable/apps/$id.svg" \
        "icons/hicolor/scalable/apps/$id.board.svg" \
        "plasma/plasmoids/$widget_id/metadata.json" "plasma/plasmoids/$widget_id/contents/ui/main.qml" \
        "plasma/plasmoids/$widget_id/contents/fonts/Inter-Regular.ttf"; do
        [ -f "$share/$f" ] || fail "missing $share/$f"
    done
    desktop-file-validate "$share/applications/$id.desktop" "$share/applications/$id.board.desktop"
    if [ "$kind" = tarball ]; then
        # The menu entry must work without ~/.local/bin on the desktop's PATH.
        exec_path=$(sed -n 's/^Exec="\(.*\)"$/\1/p' "$share/applications/$id.desktop")
        [ "$exec_path" = "$prefix/bin/stickier-notes" ] || fail "menu entry runs '$exec_path'"
        PATH=/usr/bin:/bin "$exec_path" --version
        for action in board new; do
            grep -qxF "Exec=\"$prefix/bin/stickier-notes\" $action" "$share/applications/$id.desktop" ||
                fail "the menu's action '$action' doesn't run the program with '$action'"
        done
        grep -qxF "Exec=\"$prefix/bin/stickier-notes\" board" "$share/applications/$id.board.desktop" ||
            fail "the board's menu entry doesn't open the board"
    fi
    appstreamcli validate --no-net "$share/metainfo/$id.metainfo.xml"
fi

say "autostart"
export XDG_CONFIG_HOME="$HOME/smoke-config"
stickier-notes autostart on
desktop-file-validate "$XDG_CONFIG_HOME/autostart/$id.desktop"
[ "$(stickier-notes autostart status)" = on ] || fail "autostart status isn't on"
stickier-notes autostart off
[ "$(stickier-notes autostart status)" = off ] || fail "autostart status isn't off"

export STICKIER_NOTES_DATA_DIR="$HOME/smoke-notes"

say "opens a note window on X11 (Xvfb)"
Xvfb :99 -screen 0 1280x800x24 -nolisten tcp >/dev/null 2>&1 &
xvfb=$!
for _ in $(seq 50); do [ -e /tmp/.X11-unix/X99 ] && break; sleep 0.1; done
DISPLAY=:99 WAYLAND_DISPLAY= stickier-notes --measure-startup 2>&1 | tee "$HOME/x11.txt"
grep -q "first frame on screen" "$HOME/x11.txt" || fail "no window on X11"
DISPLAY=:99 WAYLAND_DISPLAY= stickier-notes board --measure-startup 2>&1 | tee "$HOME/x11.txt"
grep -q "first frame on screen" "$HOME/x11.txt" || fail "no board on X11"
kill "$xvfb"

say "opens a note window on Wayland (headless Weston)"
export XDG_RUNTIME_DIR="$HOME/smoke-runtime"
mkdir -p "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
# Older Weston names the backend by its file, newer by name.
for backend in headless headless-backend.so; do
    weston --backend=$backend --socket=smoke-wayland --idle-time=0 >"$HOME/weston.log" 2>&1 &
    weston=$!
    for _ in $(seq 50); do
        [ -e "$XDG_RUNTIME_DIR/smoke-wayland" ] && break
        kill -0 "$weston" 2>/dev/null || break
        sleep 0.1
    done
    [ -e "$XDG_RUNTIME_DIR/smoke-wayland" ] && break
done
[ -e "$XDG_RUNTIME_DIR/smoke-wayland" ] || { cat "$HOME/weston.log"; fail "weston didn't start"; }
DISPLAY= WAYLAND_DISPLAY=smoke-wayland stickier-notes --measure-startup 2>&1 | tee "$HOME/wayland.txt"
grep -q "first frame on screen" "$HOME/wayland.txt" || fail "no window on Wayland"
DISPLAY= WAYLAND_DISPLAY=smoke-wayland stickier-notes board --measure-startup 2>&1 | tee "$HOME/wayland.txt"
grep -q "first frame on screen" "$HOME/wayland.txt" || fail "no board on Wayland"
kill "$weston"

say "uninstall"
case $kind in
deb) $sudo apt-get remove -yq stickier-notes >/dev/null ;;
rpm) $sudo dnf remove -yq stickier-notes >/dev/null ;;
arch) $sudo pacman -R --noconfirm stickier-notes >/dev/null ;;
tarball)
    tardir=$(echo "$unpacked"/stickier-notes-linux-*)
    say "the installer refuses arguments and its own folder as the prefix"
    if "$tardir/install.sh" --uninstall 2>/dev/null; then fail "install.sh took an argument"; fi
    if PREFIX=$tardir "$tardir/install.sh" 2>/dev/null; then fail "installed onto itself"; fi

    say "an odd prefix, a file the next version drops, and files that aren't ours"
    odd="$HOME/odd \$x \"q\" 100% \\b"
    mkdir -p "$odd/share/stickier-notes/notes" "$odd/bin"
    echo keep > "$odd/share/stickier-notes/notes/a.md"
    echo keep > "$odd/bin/otherapp"
    # A widget folder linked to a developer's working copy: the link goes, the copy stays.
    mkdir -p "$HOME/widget-src" "$odd/share/plasma/plasmoids"
    echo mine > "$HOME/widget-src/metadata.json"
    ln -s "$HOME/widget-src" "$odd/share/plasma/plasmoids/$widget_id"
    PREFIX=$odd "$tardir/install.sh" >/dev/null
    [ "$(cat "$HOME/widget-src/metadata.json")" = mine ] || fail "the install wrote through a linked widget folder"
    [ ! -L "$odd/share/plasma/plasmoids/$widget_id" ] || fail "the widget folder is still a link"
    desktop-file-validate "$odd/share/applications/$id.desktop" "$odd/share/applications/$id.board.desktop"
    "$odd/bin/stickier-notes" autostart on
    # The next version stops shipping the 16 px icon.
    old16="share/icons/hicolor/16x16/apps/$id.png"
    grep -vxF "$old16" "$tardir/files" > "$tardir/files.new" && mv "$tardir/files.new" "$tardir/files"
    PREFIX=$odd "$tardir/install.sh" >/dev/null
    [ ! -e "$odd/$old16" ] || fail "the reinstall kept a file the new version dropped"
    "$odd/lib/stickier-notes/uninstall.sh"
    [ ! -e "$XDG_CONFIG_HOME/autostart/$id.desktop" ] || fail "the odd prefix's autostart entry is still there"
    [ ! -e "$odd/bin/stickier-notes" ] || fail "the odd prefix's program is still there"
    [ -f "$odd/share/stickier-notes/notes/a.md" ] && [ -f "$odd/bin/otherapp" ] ||
        fail "the uninstaller removed files that aren't from stickier-notes"

    say "the default install's uninstaller"
    # As after a reboot has emptied the unpacked folder, with a stray PREFIX it must ignore.
    rm -rf "$unpacked"
    stickier-notes autostart on
    PREFIX=/nonexistent "$prefix/lib/stickier-notes/uninstall.sh"
    [ ! -e "$XDG_CONFIG_HOME/autostart/$id.desktop" ] || fail "the autostart entry is still there"
    [ ! -e "$prefix/lib/stickier-notes" ] || fail "the uninstaller is still there"
    [ ! -e "$prefix/bin/stickier-notes" ] || fail "$prefix/bin/stickier-notes is still there"
    for f in "$id" "$id.board"; do
        [ ! -e "$share/applications/$f.desktop" ] || fail "the menu entry $f is still there"
    done
    echo "all checks passed"
    exit 0
    ;;
*) exit 0 ;;
esac
[ ! -e /usr/bin/stickier-notes ] || fail "/usr/bin/stickier-notes is still there"
[ ! -e "/usr/share/plasma/plasmoids/$widget_id" ] || fail "the widget is still there"
echo "all checks passed"
