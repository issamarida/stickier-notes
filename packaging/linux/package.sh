#!/bin/sh
# Builds every Linux download from a release binary:
#   package.sh <version> <x86_64|aarch64> <stickier-notes binary> <output folder>
# Needs nfpm, and appimagetool in $APPIMAGETOOL. Output (x86_64 shown):
#   stickier-notes_amd64.deb  stickier-notes.x86_64.rpm  stickier-notes-x86_64.pkg.tar.zst
#   stickier-notes-x86_64.AppImage  stickier-notes-linux-x86_64.tar.gz
#   stickier-notes-plasma-widget.plasmoid (x86_64 run only; it's the same on every machine)
# File names carry no version, so .../releases/latest/download/<name> always works.
set -eu
version=$1
arch=$2
bin=$(realpath "$3")
out=$(realpath -m "$4")
here=$(cd "$(dirname "$0")" && pwd)
id=io.github.issamarida.stickiernotes
widget_id=io.github.issamarida.stickynote  # see stage.sh
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"

case $arch in
x86_64) deb_arch=amd64 ;;
aarch64) deb_arch=arm64 ;;
*) echo "unknown architecture $arch" >&2; exit 1 ;;
esac

# The newest glibc symbol version the program uses is the oldest glibc it runs on.
glibc=$(objdump -T "$bin" | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -V | tail -n1)
[ -n "$glibc" ] || { echo "couldn't read the glibc version the program needs" >&2; exit 1; }
echo "needs glibc $glibc or newer"

# Packages: files listed one by one, so the package owns only its own folders (Fedora's
# filesystem package owns /usr/bin with other permissions, and two owners must agree).
"$here/stage.sh" "$bin" "$work/root/usr"
{
    cat <<YAML
name: stickier-notes
arch: $deb_arch
platform: linux
version: $version
release: 1
section: utils
priority: optional
maintainer: issamarida <issamarida@users.noreply.github.com>
vendor: issamarida
homepage: https://github.com/issamarida/stickier-notes
license: MIT
description: |
  Sticky notes.
  A small native program: notes are plain Markdown files, saved as you type, replaced
  in one step so a crash never leaves a half-written note, and never overwritten when
  changed elsewhere. Includes the KDE Plasma widget.
overrides:
  deb:
    depends: ["libc6 (>= $glibc)", libgcc-s1, libxkbcommon0, libxkbcommon-x11-0, libx11-6, libx11-xcb1, libxcursor1, libxi6, libwayland-client0]
  rpm:
    depends: ["libc.so.6(GLIBC_$glibc)(64bit)", "libxkbcommon.so.0()(64bit)", "libxkbcommon-x11.so.0()(64bit)", "libX11.so.6()(64bit)", "libX11-xcb.so.1()(64bit)", "libXcursor.so.1()(64bit)", "libXi.so.6()(64bit)", "libwayland-client.so.0()(64bit)"]
  archlinux:
    depends: ["glibc>=$glibc", gcc-libs, libxkbcommon, libxkbcommon-x11, libx11, libxcursor, libxi, wayland]
rpm:
  group: Applications/Productivity
  summary: Sticky notes
archlinux:
  packager: issamarida <issamarida@users.noreply.github.com>
contents:
YAML
    for dir in share/plasma/plasmoids/$widget_id share/doc/stickier-notes share/licenses/stickier-notes; do
        find "$work/root/usr/$dir" -type d | sort | while read -r d; do
            printf '  - dst: %s\n    type: dir\n    file_info: {mode: 0755}\n' "${d#"$work/root"}"
        done
    done
    find "$work/root" -type f | sort | while read -r f; do
        mode=0644
        [ -x "$f" ] && mode=0755
        printf '  - src: %s\n    dst: %s\n    file_info: {mode: %s}\n' "$f" "${f#"$work/root"}" "$mode"
    done
} > "$work/nfpm.yaml"
nfpm package --config "$work/nfpm.yaml" --packager deb --target "$out/stickier-notes_$deb_arch.deb"
nfpm package --config "$work/nfpm.yaml" --packager rpm --target "$out/stickier-notes.$arch.rpm"
# Arch Linux itself is x86_64 only; Arch Linux ARM users can build with the PKGBUILD.
if [ "$arch" = x86_64 ]; then
    # nfpm drops "-rc.1" for Arch, which would make a pre-release look like the release.
    # pacman sorts 1.2.3rc1 before 1.2.3, so write that.
    case $version in
    *-*) arch_version="${version%%-*}$(printf '%s' "${version#*-}" | tr -d '.-')" ;;
    *) arch_version=$version ;;
    esac
    sed "s/^version: .*/version: $arch_version\nversion_schema: none/" "$work/nfpm.yaml" > "$work/nfpm-arch.yaml"
    nfpm package --config "$work/nfpm-arch.yaml" --packager archlinux --target "$out/stickier-notes-$arch.pkg.tar.zst"
fi

# Tarball: the ~/.local layout plus install.sh, which copies it there (or to another prefix)
# and points the menu entry at the program by its full path.
tardir=stickier-notes-linux-$arch
"$here/stage.sh" "$bin" "$work/$tardir"
rm -rf "$work/$tardir/share/licenses"
install -m755 "$here/install-tarball.sh" "$work/$tardir/install.sh"
# The files install.sh copies; it never goes by what it finds in its folder.
(cd "$work/$tardir" && find bin share -type f | LC_ALL=C sort) > "$work/$tardir/files"
tar -C "$work" --owner=0 --group=0 -czf "$out/stickier-notes-linux-$arch.tar.gz" "$tardir"

# AppImage: the program, its desktop entry and icons. The widget needs a real install.
appdir=$work/AppDir
"$here/stage.sh" "$bin" "$appdir/usr"
rm -rf "$appdir/usr/share/plasma" "$appdir/usr/share/licenses"
cp "$appdir/usr/share/applications/$id.desktop" "$appdir/"
cp "$appdir/usr/share/icons/hicolor/256x256/apps/$id.png" "$appdir/$id.png"
ln -s "$id.png" "$appdir/.DirIcon"
ln -s usr/bin/stickier-notes "$appdir/AppRun"
ARCH=$arch APPIMAGE_EXTRACT_AND_RUN=1 "${APPIMAGETOOL:?set APPIMAGETOOL}" --no-appstream \
    "$appdir" "$out/stickier-notes-$arch.AppImage"

if [ "$arch" = x86_64 ]; then
    (cd "$work/root/usr/share/plasma/plasmoids/$widget_id" && python3 -m zipfile -c "$out/stickier-notes-plasma-widget.plasmoid" metadata.json contents)
fi
ls -l "$out"
