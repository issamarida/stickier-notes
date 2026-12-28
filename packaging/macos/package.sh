#!/bin/sh
# Builds the macOS download from the two release binaries:
#   package.sh <version> <x86_64 binary> <arm64 binary> <output folder>
# Makes one universal program, wraps it in "Stickier Notes.app", signs it ad hoc (there is no
# paid Apple Developer account, so it isn't notarized) and puts it in stickier-notes-macos.dmg
# with a shortcut to Applications. macOS versions are numbers only, so 1.2.3-rc.1 shows as
# 1.2.3 in Finder (the program itself still says 1.2.3-rc.1).
set -eu
version=$1
x86=$2
arm=$3
out=$4
repo=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"

app="$work/dmg/Stickier Notes.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create -output "$app/Contents/MacOS/stickier-notes" "$x86" "$arm"
lipo "$app/Contents/MacOS/stickier-notes" -verify_arch x86_64 arm64
sed "s/@VERSION@/${version%%-*}/g" "$repo/packaging/macos/Info.plist" > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
printf 'APPL????' > "$app/Contents/PkgInfo"
cp "$repo/LICENSE" "$repo/assets/fonts/Inter-LICENSE.txt" "$repo/assets/fonts/Kalam-LICENSE.txt" "$app/Contents/Resources/"

iconset="$work/stickier-notes.iconset"
mkdir -p "$iconset"
for size in 16 32 128 256 512; do
    cp "$repo/packaging/icons/png/$size.png" "$iconset/icon_${size}x${size}.png"
    cp "$repo/packaging/icons/png/$((size * 2)).png" "$iconset/icon_${size}x${size}@2x.png"
done
iconutil -c icns -o "$app/Contents/Resources/stickier-notes.icns" "$iconset"

codesign --force --sign - --timestamp=none "$app"
codesign --verify --strict --verbose=2 "$app"

ln -s /Applications "$work/dmg/Applications"
# hdiutil sometimes fails with "Resource busy" on CI machines; try again.
for attempt in 1 2 3 4 5; do
    if hdiutil create -volname "Stickier Notes" -srcfolder "$work/dmg" -fs HFS+ \
        -format UDZO -imagekey zlib-level=9 -ov "$out/stickier-notes-macos.dmg"; then
        break
    fi
    [ "$attempt" = 5 ] && exit 1
    sleep $((attempt * 5))
done
ls -l "$out"
