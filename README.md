# Stickier Notes

Fast, safe sticky notes for macOS, Windows and Linux, written in Rust. Your notes are plain
Markdown files, saved as you type and never overwritten by accident.

![Typing a shopping list into a note, making words bold, italic, highlighted, red and large, then turning the note pink](docs/demo.gif)

On a laptop with KDE Plasma on Wayland, the note's first frame is drawn about 20 ms after
launch, and the app uses about 12 MB of memory and no CPU at all while you aren't typing
([how this was measured](#speed), with a script you can run). Downloads are 1.7–3.5 MB.

[Install](#install) on Linux (with a KDE Plasma widget), Windows or macOS. Free and open source
(MIT).

Status: early. One note window for now. The plan is in the
[issues](https://github.com/issamarida/stickier-notes/issues).

## How it compares

| | Stickier Notes | Microsoft Sticky Notes | macOS Stickies | KDE Sticky Note widget | xpad |
|---|---|---|---|---|---|
| Runs on | Linux, Windows, macOS | Windows; the web and phones when signed in[^ms] | macOS | KDE Plasma | Linux |
| Account | None | None on one PC; a Microsoft account to sync[^ms] | None | None | None |
| Works offline | Yes | Yes; syncing needs the internet | Yes | Yes | Yes |
| Your notes are | Markdown files you can open in any editor | Kept by the app, and in Microsoft's cloud when you sign in | RTFD files in the app's private folder[^stickies] | Rich-text (HTML) files in `~/.local/share/plasma_notes` | Files in `~/.config/xpad` |
| Formatting | Bold, italic, 4 text sizes, 7 text colours, 5 highlights, 8 note colours | Bold, italic, underline, strikethrough, bullets, pictures, note colours; no font or size choice[^ms] | Fonts, sizes, colours | Bold, italic, underline, strikethrough; note and text colour, one text size per note | One font and colour per note |
| Wayland | Yes, and X11 | — | — | Yes | Partly: notes can't be resized or moved by their title bar[^xpad] |
| Window shown after launch, memory[^cmp] | 10–12 ms, 12 MB | Not measured (no Linux version) | Not measured (no Linux version) | Part of the Plasma desktop | 73–91 ms, 43 MB |
| Open source | Yes (MIT) | No | No | Yes (GPL) | Yes (GPL) |

[^ms]: Microsoft: [Create a sticky note](https://support.microsoft.com/windows/apps/stickynotes/create-a-sticky-note), [Get started with Sticky Notes](https://support.microsoft.com/windows/apps/stickynotes/get-started-with-sticky-notes) and [Where did my Sticky Notes go?](https://support.microsoft.com/windows/apps/stickynotes/where-did-my-sticky-notes-go)
[^stickies]: One RTFD package per note under `~/Library/Containers/com.apple.Stickies/` ([Apple Community](https://discussions.apple.com/thread/255445855)).
[^xpad]: [xpad bug 1932020](https://bugs.launchpad.net/xpad/+bug/1932020).
[^cmp]: Both measured the same way by `scripts/compare-xpad.sh`: in one Arch Linux container on a bare virtual X11 screen, the median of 10 launches from start until the window is shown, and memory 3 s later. xpad 6.0.0. On a real desktop both take longer.

## Install

Every [release](https://github.com/issamarida/stickier-notes/releases) has a download for each
system. Before a release goes out, CI installs each download on clean Debian, Ubuntu, Fedora,
Arch, Windows and macOS machines and checks that it opens a note.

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

To build the package yourself instead, run `makepkg -si` in `packaging/arch` of a clone.

**Any Linux**, without root: install into `~/.local` (menu entry and KDE widget included), or use
the AppImage. Both use the desktop's own X11 and Wayland libraries, which every desktop has.
Remove it again with `~/.local/lib/stickier-notes/uninstall.sh`.

```sh
sh -c 'd=$(mktemp -d) && curl -fL https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes-linux-x86_64.tar.gz | tar -xz -C "$d" && "$d"/stickier-notes-linux-x86_64/install.sh && rm -rf "$d"'
```

On 64-bit ARM, use `arm64` instead of `amd64` and `aarch64` instead of `x86_64` in the lines
above (no Arch package; build it with the PKGBUILD). Linux builds need glibc 2.35 or newer:
Ubuntu 22.04, Debian 12, Fedora 36 or later.

**Windows 10 and 11** (PowerShell)

```powershell
irm https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes-setup.exe -OutFile $env:TEMP\stickier-notes-setup.exe; & $env:TEMP\stickier-notes-setup.exe
```

It installs for your user, with no administrator prompt. A portable
`stickier-notes-windows-x64.zip` is on the release page too. The installer isn't code-signed, so
if you download it in a browser, SmartScreen says "Windows protected your PC": click **More
info**, then **Run anyway**. The line above doesn't trigger that.

**macOS**, Apple silicon and Intel; tested on macOS 15 (Terminal)

```sh
curl -fLo /tmp/stickier-notes.dmg https://github.com/issamarida/stickier-notes/releases/latest/download/stickier-notes-macos.dmg && hdiutil attach -nobrowse -quiet -mountpoint /tmp/stickier-notes-dmg /tmp/stickier-notes.dmg && rm -rf "/Applications/Stickier Notes.app" && cp -R "/tmp/stickier-notes-dmg/Stickier Notes.app" /Applications/ && hdiutil detach -quiet /tmp/stickier-notes-dmg
```

The app is signed ad hoc but not notarized by Apple. Installed with the line above it opens
normally. If you downloaded the `.dmg` in a browser, macOS blocks the first open: on macOS 15
or later, open **System Settings → Privacy & Security** and click **Open Anyway**; on older
versions, right-click the app and choose **Open**. Or run
`xattr -dr com.apple.quarantine "/Applications/Stickier Notes.app"`.

**Start at login:** `stickier-notes autostart on` (and `off`). On Windows the installer offers it;
on macOS run `"/Applications/Stickier Notes.app/Contents/MacOS/stickier-notes" autostart on`.

**Check a download:** each release has `SHA256SUMS`. Run `sha256sum -c SHA256SUMS --ignore-missing`
in the download folder (`shasum -a 256 -c` on macOS), or compare with `Get-FileHash <file>` in
PowerShell.

**Uninstall:** if you turned on start at login, run `stickier-notes autostart off` first, then
uninstall with your package manager (`sudo apt remove stickier-notes`,
`sudo dnf remove stickier-notes`, `sudo pacman -R stickier-notes`), **Settings → Apps** on
Windows, or by moving the app to the Trash on macOS. Your notes stay in the notes folder below.

## Speed

- **Native code.** No browser engine inside, unlike Electron or Tauri apps.
- **Opens with a bundled font.** Loading every system font can take half a second; that runs in
  the background after the note is already on screen.
- **Sleeps when idle.** Nothing runs until you type, click or a save is due: no timers, no
  polling.
- **Draws on the processor.** A note is small, so a full repaint after a key press takes well under
  a millisecond.

Measured with `scripts/benchmark.sh` on a laptop with an AMD Ryzen 9 7945HX, release build, in a
nested KDE Plasma 6.8 session set up like the laptop's own screen (2560×1600 at 125%, so the note
is 400×400 pixels). "XWayland" is the same app running as an X11 program on that Wayland desktop.

| | Wayland | XWayland |
|---|---|---|
| First frame drawn after launch (median of 10) | 19 ms | 8 ms |
| Launch, draw the note and quit again (median of 10) | 23 ms | 11 ms |
| Memory with the first frame drawn | 11.7 MB | 12.6 MB |
| Memory once the system fonts have loaded | 12.5 MB | 13.1 MB |
| CPU time used in 10 s of idle | 0 ms | 0 ms |
| Wakeups of its threads in 10 s of idle | 0 | 0 |
| Program size | 6.1 MB | 6.1 MB |

The clock starts when the program starts running and stops when the first frame is handed to the
compositor. An earlier run gave medians of 21 ms (Wayland) and 11 ms (XWayland). The very first
launch in a freshly started session took up to 250 ms.

While typing the text in the GIF above (92 key presses and clicks, on XWayland), each new frame
was drawn 0.27 ms after the input in the median case and within 0.8 ms for 95% of them; the
slowest took 7.9 ms. Run the app with `STICKIER_NOTES_TIMING=1` and it prints an
`input to screen:` line for each one.

Downloads are 1.7 MB (Windows zip) to 3.5 MB (AppImage).

Run the same measurements on your machine, from a clone (Linux; the comparison needs x86_64 and
Docker):

```sh
cargo build --release
scripts/benchmark.sh        # in your desktop session: flashes a note open 10 times,
                            # then leaves one open for about 15 s
scripts/compare-xpad.sh     # Stickier Notes and xpad side by side, in Docker
```

## Why it's safe

- Saves 0.3 s after you stop typing, on a background thread.
- Each save writes its own temporary file, flushes it to disk and then swaps it in, so a crash
  or power cut leaves the old note or the new one, never an empty or half-written file. Saves to
  the same folder take turns, so two at once can't mix.
- A save never replaces a note that was changed somewhere else since it was opened (another
  window, a sync tool, an editor). Your version goes to a new file next to it,
  `<name> (conflict <time>).md`, and the note says so.
- If a save fails, the note turns red and says why, then keeps retrying.

  ![A note showing a failed save](docs/save-failed.png)

- Closing the app saves first. If that save fails, the note stays open and says why; closing
  again quits without saving.
- Cut only removes text once it is on the clipboard.
- One copy runs at a time. Opening the app again (from the menu, or after it started at login)
  brings the open note forward instead of opening the same file twice. (On Wayland, where no
  program may take the focus, the desktop highlights it in the taskbar instead.)

## Formatting

The bar across the top of a note sets the text size, bold, italic, the text colour, a highlight
and the colour of the whole note. With text selected it changes that text; with nothing selected
it applies to what you type next. The note stays a readable Markdown file:

```markdown
---
color: "#ffd6e7"
---
Shopping list for **Saturday**
- eggs, *free range*
- ==milk== and <span style="color: #c62828">bread</span>
```

Bold is `**bold**`, italic `*italic*` and the yellow highlight `==highlight==`. Text colour, size
and the other highlights are written as `<span style="…">`, and the note's colour as a `color:`
line at the top. Markdown written by hand opens with the same formatting.

## Where notes are stored

| System | Folder |
|---|---|
| Linux | `~/.local/share/stickier-notes/notes/` |
| macOS | `~/Library/Application Support/stickier-notes/notes/` |
| Windows | `%APPDATA%\stickier-notes\notes\` |

The app used to be called sticky-note. On its first launch it moves the old `sticky-note`
folder to the new name and leaves a link behind (on Linux and macOS), so nothing is lost.

## KDE Plasma widget

On KDE Plasma the note also comes as a real desktop widget, like the built-in Sticky Note, for the desktop or a panel.

![The Stickier Notes widget and the app's own note window side by side](docs/plasma-desktop.png)

The widget (left) and the app (right) on the same KDE Plasma desktop.

The Linux packages and the `~/.local` tarball above include it. Right-click the desktop, choose
**Add Widgets** and search for "Stickier Notes".

From a clone, `./widget/install.sh` builds the program into `~/.local/bin/stickier-notes` and
installs the widget for your user, no sudo needed. Run it again after pulling to update. The
widget is also on each release page as `stickier-notes-plasma-widget.plasmoid`, for **Add Widgets →
Get New → Install Widget From Local File**; it needs the program from a Linux package or the
`~/.local` install above (it looks in `~/.local/bin`, not inside an AppImage).

The widget uses the program for every read and save, so it gets the same crash-safe saving as the app, 0.3 s after you stop typing. Each widget keeps its note in `notes/widgets/`. **Removing the widget doesn't delete its note**: the file stays there. If a save fails, a red bar says why and it retries every 2 s. Edits made to the file elsewhere show up when you click back into the widget, and a save never replaces them: if the file changed while you were typing, your text goes to a conflict copy and the widget says so. Opening a note never rewrites it; only your edits do.

macOS and Windows have no desktop widgets you can type into, so there the app's own window is the note.

## Keys

Ctrl (⌘ on macOS) plus: B bold, I italic, Z undo, Shift+Z or Y redo, A select all, C/X/V copy,
cut, paste, Q quit. Escape closes an open row of choices. Ctrl+Backspace/Delete (⌥ on macOS) deletes a word. Drag the top bar to move the note
and the bottom-right corner to resize it.

## Build

```sh
cargo build --release
./target/release/stickier-notes
```

`--measure-startup` opens the note, prints the time to the first frame (and memory on Linux),
then quits. `--self-test` checks the bundled font, saving and formatting without opening a
window; `--help` lists every option. The release downloads are built by
`.github/workflows/release.yml` from the scripts in `packaging/`. `STICKIER_NOTES_TIMING=1` also prints the time from each key press to the screen.
`STICKIER_NOTES_DATA_DIR` points the app at another notes folder.

## Licence

MIT. The bundled Inter font is under the SIL Open Font License
(`assets/fonts/Inter-LICENSE.txt`).
