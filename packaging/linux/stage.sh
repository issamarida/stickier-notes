#!/bin/sh
# Lays out everything a Linux install needs under a prefix:
#   stage.sh <stickier-notes binary> <prefix>
# The packages use /usr as the prefix (through a staging folder); the tarball's layout fits
# ~/.local. The PKGBUILD runs this too, so every Linux build installs the same files.
set -eu
bin=$1
prefix=$2
repo=$(cd "$(dirname "$0")/../.." && pwd)
id=io.github.issamarida.stickiernotes
# The widget keeps the plugin id it was first published under, so a widget already on someone's
# desktop updates in place and keeps its note (Plasma shows the name, never the id).
widget_id=io.github.issamarida.stickynote

install -Dm755 "$bin" "$prefix/bin/stickier-notes"
install -Dm644 "$repo/packaging/linux/$id.desktop" "$prefix/share/applications/$id.desktop"
# The board has an entry of its own, to put on a panel or a key.
install -Dm644 "$repo/packaging/linux/$id.board.desktop" "$prefix/share/applications/$id.board.desktop"
install -Dm644 "$repo/packaging/linux/$id.metainfo.xml" "$prefix/share/metainfo/$id.metainfo.xml"
for size in 16 24 32 48 64 128 256 512; do
    install -Dm644 "$repo/packaging/icons/png/$size.png" \
        "$prefix/share/icons/hicolor/${size}x${size}/apps/$id.png"
done
install -Dm644 "$repo/packaging/icons/stickier-notes.svg" "$prefix/share/icons/hicolor/scalable/apps/$id.svg"
install -Dm644 "$repo/packaging/icons/stickier-notes-board.svg" \
    "$prefix/share/icons/hicolor/scalable/apps/$id.board.svg"

# The KDE Plasma widget, with the fonts it shows notes in (as widget/install.sh does).
widget="$prefix/share/plasma/plasmoids/$widget_id"
mkdir -p "$widget"
cp -R "$repo/widget/package/." "$widget/"
install -Dm644 -t "$widget/contents/fonts" \
    "$repo/assets/fonts/Inter-Regular.ttf" "$repo/assets/fonts/Inter-Bold.ttf" \
    "$repo/assets/fonts/Inter-LICENSE.txt"
find "$widget" -type d -exec chmod 755 {} +
find "$widget" -type f -exec chmod 644 {} +

install -Dm644 -t "$prefix/share/doc/stickier-notes" "$repo/README.md" "$repo/LICENSE" \
    "$repo/assets/fonts/Inter-LICENSE.txt" "$repo/assets/fonts/Kalam-LICENSE.txt"
# The pages the README's "docs/…" links point to (its images aren't shipped).
install -Dm644 -t "$prefix/share/doc/stickier-notes/docs" "$repo"/docs/*.md
install -Dm644 "$repo/LICENSE" "$prefix/share/licenses/stickier-notes/LICENSE"
