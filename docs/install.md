# Installing Stickier Notes

The steps for each system are in the [README](../README.md#install). This page covers the rest.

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
protected your PC": click **More info**, then **Run anyway**. This line in PowerShell downloads and
opens the installer without that warning:

```powershell
irm https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes-setup.exe -OutFile $env:TEMP\stickier-notes-setup.exe; & $env:TEMP\stickier-notes-setup.exe
```

## macOS

Tested on macOS 15. The app is signed ad hoc but not notarized by Apple, so macOS blocks the first
open of a `.dmg` downloaded in a browser. The README shows how to allow it. This line in Terminal
installs the app, or updates it, without that step:

```sh
curl -fLo /tmp/stickier-notes.dmg https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes-macos.dmg && hdiutil attach -nobrowse -quiet -mountpoint /tmp/stickier-notes-dmg /tmp/stickier-notes.dmg && rm -rf "/Applications/Stickier Notes.app" && cp -R "/tmp/stickier-notes-dmg/Stickier Notes.app" /Applications/ && hdiutil detach -quiet /tmp/stickier-notes-dmg
```

If you already copied the app by hand, `xattr -dr com.apple.quarantine "/Applications/Stickier Notes.app"`
allows it too.

## KDE Plasma widget

The widget needs KDE Plasma 6. The Debian, Fedora and Arch packages and the `~/.local` install
include it. [Add it in three steps](../README.md#put-it-on-your-desktop-as-a-widget).

The widget is also on each release page as `stickier-notes-plasma-widget.plasmoid`: right-click
the desktop, then **Enter Edit Mode → Add or Manage Widgets… → Get New… → Install Widget From Local
File…**. It needs the program from a Linux package
or the `~/.local` install (it looks in `~/.local/bin`, not inside an AppImage).

From a clone, `./widget/install.sh` builds the program into `~/.local/bin/stickier-notes` and
installs the widget for your user, no sudo needed. Run it again after pulling to update.

## Update

Install the new version the same way you installed the first one. Your notes stay where they are.
A widget that is already on the desktop loads the new version once you log out and back in.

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
