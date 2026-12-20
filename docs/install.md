# Installing Stickier Notes

The one-line installs are in the [README](../README.md#install). This page covers the rest.

Every [release](https://github.com/issamarida/stickier-notes/releases) has a download for each
system. Before a release goes out, CI installs each download on clean Debian, Ubuntu, Fedora,
Arch, Windows and macOS machines and checks that it opens a note.

## Linux

**Any Linux, without root:** the `~/.local` install in the README includes the menu entry and the
KDE widget. Remove it again with `~/.local/lib/stickier-notes/uninstall.sh`. The AppImage on the
release page works too. Both use the desktop's own X11 and Wayland libraries, which every desktop
has.

**Arch Linux from source:** run `makepkg -si` in `packaging/arch` of a clone.

**64-bit ARM:** use `arm64` instead of `amd64` and `aarch64` instead of `x86_64` in the README's
lines (no Arch package; build it with the PKGBUILD).

Linux builds need glibc 2.35 or newer: Ubuntu 22.04, Debian 12, Fedora 36 or later.

## Windows

The installer installs for your user, with no administrator prompt. A portable
`stickier-notes-windows-x64.zip` is on the release page too.

The installer isn't code-signed, so if you download it in a browser, SmartScreen says "Windows
protected your PC": click **More info**, then **Run anyway**. The README's line doesn't trigger
that.

## macOS

Tested on macOS 15. The app is signed ad hoc but not notarized by Apple. Installed with the
README's line it opens normally. If you downloaded the `.dmg` in a browser, macOS blocks the first
open: on macOS 15 or later, open **System Settings → Privacy & Security** and click **Open
Anyway**; on older versions, right-click the app and choose **Open**. Or run
`xattr -dr com.apple.quarantine "/Applications/Stickier Notes.app"`.

## KDE Plasma widget

The widget needs KDE Plasma 6. The Debian, Fedora and Arch packages and the `~/.local` install
include it. Right-click the desktop, choose **Add Widgets** and search for "Stickier Notes".

The widget is also on each release page as `stickier-notes-plasma-widget.plasmoid`, for **Add
Widgets → Get New → Install Widget From Local File**. It needs the program from a Linux package
or the `~/.local` install (it looks in `~/.local/bin`, not inside an AppImage).

From a clone, `./widget/install.sh` builds the program into `~/.local/bin/stickier-notes` and
installs the widget for your user, no sudo needed. Run it again after pulling to update.

## Start at login

`stickier-notes autostart on` (and `off`). On Windows the installer offers it; on macOS run
`"/Applications/Stickier Notes.app/Contents/MacOS/stickier-notes" autostart on`.

## Check a download

Each release has `SHA256SUMS`. Run `sha256sum -c SHA256SUMS --ignore-missing` in the download
folder (`shasum -a 256 -c` on macOS), or compare with `Get-FileHash <file>` in PowerShell.

## Uninstall

If you turned on start at login, run `stickier-notes autostart off` first, then uninstall with
your package manager (`sudo apt remove stickier-notes`, `sudo dnf remove stickier-notes`,
`sudo pacman -R stickier-notes`), **Settings → Apps** on Windows, or by moving the app to the
Trash on macOS. Your notes stay in the [notes folder](guide.md#where-notes-are-kept).

## Build from source

```sh
cargo build --release
./target/release/stickier-notes
```

`--self-test` checks the bundled font, saving and formatting without opening a window; `--help`
lists every option. The release downloads are built by `.github/workflows/release.yml` from the
scripts in `packaging/`. `STICKIER_NOTES_DATA_DIR` points the app at another notes folder.
