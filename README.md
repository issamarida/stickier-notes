# Stickier Notes

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/stickier-still.webp">
  <img src="docs/stickier.webp" width="960" alt="A ten-second comic. The old sticky note, a villain with a top hat and a curly moustache, hangs on a classroom chalkboard and laughs: I'll lose all your notes! His glue starts to peel. Uh-oh. He falls, screaming, head first into the bin. Clang! A pink hero note splats onto the board in his place and stays there. A far too realistic close-up of his handsome, sticky face: he does not peel. BOOM! Sticky notes just got stickier!!">
</picture>

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/features-still.webp">
  <img src="docs/features.webp" width="960" alt="Real recordings of the app, with the hero cheering it on: crossing a line out, making text big, red and highlighted, undo going back to the change in place of the bottom of the note, and the widget on a desktop.">
</picture>

Fast, safe sticky notes for **Windows, macOS and Linux**. They save as you type, open in a blink,
and never fall off.

## Why Stickier Notes is better

- **Built not to lose your text.** There is no save button: every change is saved 0.3 seconds
  after you stop typing. If the power goes out in the middle of a save, you get the note from just
  before it, never half a note. If another program changed the same note, both versions are kept.
- **It opens before you notice.** About 20 ms on a KDE Plasma laptop, 12–13 MB of memory, and no
  CPU at all while you aren't typing ([measured](docs/speed.md#measurements)).
- **Undo stays put.** Ctrl+Z puts back what you changed without throwing you to the bottom of the
  note.
- **Make it yours.** Bold, italic, underline, ~~cross out~~, text sizes, text colours, highlights,
  and a colour for the whole note.
- **Your notes are yours.** Each one is a plain Markdown file that any editor can open, sync or
  back up. No account, no cloud, works offline.
- **The same app everywhere.** Windows, macOS and Linux, plus a real widget for the KDE Plasma
  desktop.
- **Free and open source.**

How it compares:

| | Stickier Notes | Microsoft Sticky Notes | macOS Stickies | KDE Sticky Note widget | xpad |
|---|---|---|---|---|---|
| Runs on Linux, Windows and macOS | ✅ | Windows; the web and phones with an account | macOS only | KDE only | Linux |
| Notes are files any app can open | ✅ Markdown | ❌ Kept inside the app | Partly: RTFD, in the app's private folder | ✅ HTML | ✅ Plain text |
| Several text sizes and colours in one note | ✅ | ❌ | ✅ | ❌ One text colour and size per note | ❌ One font and colour per note |
| Several notes at once | ✅ | ✅ | ✅ | ✅ | ✅ |
| Wayland | ✅ | — | — | ✅ | Partly |
| Opens in, memory, side by side | 10–12 ms, 12 MB | — | — | Part of the desktop | 73–91 ms, 43 MB |
| Open source | ✅ | ❌ | ❌ | ✅ | ✅ |

The timing row starts both apps in the same container on a bare X11 screen; on a real desktop
both take longer. Sources, and a script to measure it yourself: [docs/speed.md](docs/speed.md).

## Install

Paste the line for your system into a terminal. Every download is also on the
[releases page](https://github.com/issamarida/stickier-notes/releases).

**Debian, Ubuntu, Mint**

```sh
curl -fLO https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes_amd64.deb && sudo apt install ./stickier-notes_amd64.deb
```

**Fedora**

```sh
sudo dnf install https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes.x86_64.rpm
```

**Arch Linux**

```sh
curl -fLO https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes-x86_64.pkg.tar.zst && sudo pacman -U stickier-notes-x86_64.pkg.tar.zst
```

**Any other Linux** (no root needed, installs into `~/.local`)

```sh
sh -c 'd=$(mktemp -d) && curl -fL https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes-linux-x86_64.tar.gz | tar -xz -C "$d" && "$d"/stickier-notes-linux-x86_64/install.sh && rm -rf "$d"'
```

**Windows 10 and 11** (PowerShell)

```powershell
irm https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes-setup.exe -OutFile $env:TEMP\stickier-notes-setup.exe; & $env:TEMP\stickier-notes-setup.exe
```

**macOS**, Apple silicon and Intel (Terminal)

```sh
curl -fLo /tmp/stickier-notes.dmg https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes-macos.dmg && hdiutil attach -nobrowse -quiet -mountpoint /tmp/stickier-notes-dmg /tmp/stickier-notes.dmg && rm -rf "/Applications/Stickier Notes.app" && cp -R "/tmp/stickier-notes-dmg/Stickier Notes.app" /Applications/ && hdiutil detach -quiet /tmp/stickier-notes-dmg
```

Linux needs glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36 or later). ARM Linux, the
AppImage, start at login, uninstalling, and what to do when Windows or macOS warns about a
download from the browser: [docs/install.md](docs/install.md).

## Install as a KDE Plasma widget

Every Linux install above already includes the widget; it needs KDE Plasma 6. Right-click the
desktop, choose **Add Widgets**, search for "Stickier Notes" and drag it onto the desktop or a
panel.

The widget saves through the app, so it is just as safe, and its notes are Markdown files too.
Removing the widget doesn't delete its note. To install the widget on its own:
[docs/install.md](docs/install.md#kde-plasma-widget).

Windows and macOS have no desktop widgets you can type into, so there the app's own window is
the note.

## More

- [Many notes, how saving works, formatting, keys and where notes are kept](docs/guide.md)
- [Speed, and the full comparison with sources](docs/speed.md)
- Status: early. The plan is in the
  [issues](https://github.com/issamarida/stickier-notes/issues).

[MIT licence](LICENSE). The bundled Inter font is under the
[SIL Open Font License](assets/fonts/Inter-LICENSE.txt).
