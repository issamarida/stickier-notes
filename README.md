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

Pick your computer: **[Windows](#windows)** · **[macOS](#macos)** · **[Linux](#linux)** ·
**[KDE Plasma widget](#put-it-on-your-desktop-as-a-widget)**

### Windows

For Windows 10 and 11.

1. **[Download stickier-notes-setup.exe](https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes-setup.exe)**
   (if the browser warns about the file, choose **Keep**).
2. Open the file you downloaded.
3. If a blue box says **Windows protected your PC**, click **More info**, then **Run anyway**.
   It appears because the installer isn't signed with a paid certificate.
4. Click **Next** until you see **Install**, click it, then **Finish**. Your first note opens.

Next time, open **Stickier Notes** from the Start menu.

### macOS

For Macs with Apple silicon or Intel.

1. **[Download stickier-notes-macos.dmg](https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes-macos.dmg)**
2. Open the file you downloaded, then drag **Stickier Notes** onto the **Applications** folder.
3. Open **Stickier Notes** from Applications. The first time, macOS blocks it, because the app
   isn't registered with Apple: click **Done**.
4. Open **System Settings → Privacy & Security**, scroll down and click **Open Anyway**. Your
   first note opens, and macOS won't ask again.

On macOS 14 or older, do this in place of steps 3 and 4: right-click the app, choose **Open**, then
**Open** again.

### Linux

Open a terminal, paste the line for your system and press Enter. If it asks for a password, type
your own: nothing shows while you type.

**Ubuntu, Debian, Linux Mint, Pop!_OS**

```sh
curl -fLO https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes_amd64.deb && sudo apt install ./stickier-notes_amd64.deb
```

**Fedora**

```sh
sudo dnf install https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes.x86_64.rpm
```

**Arch, CachyOS, Manjaro, EndeavourOS**

```sh
curl -fLO https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes-x86_64.pkg.tar.zst && sudo pacman -U stickier-notes-x86_64.pkg.tar.zst
```

**Anything else**, or if you don't have the administrator password

```sh
sh -c 'd=$(mktemp -d) && curl -fL https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes-linux-x86_64.tar.gz | tar -xz -C "$d" && "$d"/stickier-notes-linux-x86_64/install.sh && rm -rf "$d"'
```

Then open **Stickier Notes** from your applications menu.

These lines are for Intel and AMD computers. For ARM computers, the AppImage, starting at login,
updating and uninstalling: [more ways to install](docs/install.md).

## Put it on your desktop as a widget

For Linux with KDE Plasma 6. The Linux install above already includes the widget.

| 1 | 2 | 3 |
|---|---|---|
| ![The desktop's right-click menu with Enter Edit Mode marked](docs/widget/step-1.png) | ![Add or Manage Widgets marked at the top left of the screen](docs/widget/step-2.png) | ![The widget list with stickier typed in the search box, and an arrow from Stickier Notes to the desktop](docs/widget/step-3.png) |
| Right-click an empty spot on the desktop and choose **Enter Edit Mode**. | Click **Add or Manage Widgets…** at the top left. | Type **stickier**, then drag **Stickier Notes** onto the desktop. |

Click **Exit Edit Mode** at the top right and start typing. If your right-click menu already has
**Add or Manage Widgets…**, choose it and go straight to step 3. If the widget isn't in the list,
log out and back in once.

![The Stickier Notes widget on the left and the app's own window on the right, on a KDE Plasma desktop](docs/plasma-desktop.png)

The widget (left) and the app (right) save the same careful way, as Markdown files. Removing the
widget from the desktop keeps its note.

Windows and macOS have no desktop widgets you can type into, so there the app's own window is the
note.

## More

- [Many notes, how saving works, formatting, keys and where notes are kept](docs/guide.md)
- [Speed, and the full comparison with sources](docs/speed.md)
- Status: early. The plan is in the
  [issues](https://github.com/issamarida/stickier-notes/issues).

[MIT licence](LICENSE). The bundled Inter font is under the
[SIL Open Font License](assets/fonts/Inter-LICENSE.txt).
