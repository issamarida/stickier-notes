# Stickier Notes

Fast, safe sticky notes for macOS, Windows and Linux, written in Rust. Your notes are plain
Markdown files, saved as you type and never overwritten by accident.

![A sticky note](docs/screenshot.png)

Status: early. The plan is in the
[issues](https://github.com/issamarida/stickier-notes/issues).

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

## Why it's fast

- **Native code.** No browser engine inside, unlike Electron or Tauri apps.
- **Opens with a bundled font.** Loading every system font can take half a second; that runs in
  the background after the note is already on screen.
- **Sleeps when idle.** Nothing runs until you type, click or a save is due, so it uses 0% CPU.
- **Draws on the processor.** A note is small, so a full repaint takes well under a millisecond.

Measured on a KDE Plasma (Wayland) laptop with a 2048×1280 screen:

| | |
|---|---|
| Note on screen after launch | 22–46 ms |
| Handling a key press and drawing the new frame | 0.07–0.43 ms |
| Memory | about 11 MB |
| CPU while idle | 0 |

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

- Closing a note saves it first and only hides it: its file stays. If that save fails, the note
  stays open and says why; closing again closes it without saving. Quitting (Ctrl+Q) saves every
  note first the same way: if a save fails, that note says why, and pressing Ctrl+Q again quits
  without saving.
- Cut only removes text once it is on the clipboard.
- One copy runs at a time. Opening the app again (from the menu, or after it started at login)
  brings the open notes forward instead of opening the same files twice. (On Wayland, where no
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

Where each note's window sits, its size and which notes are open are kept apart from the notes,
on this machine only, so moving a window never changes a synced note: in
`~/.local/state/stickier-notes/` on Linux, `~/Library/Application Support/stickier-notes/` on
macOS and `%LOCALAPPDATA%\stickier-notes\` on Windows. On Wayland only the size is kept, since
the desktop decides where windows go.

The app used to be called sticky-note. On its first launch it moves the old `sticky-note`
folder to the new name and leaves a link behind (on Linux and macOS), so nothing is lost.

## KDE Plasma widget

On KDE Plasma the note also comes as a real desktop widget, like the built-in Sticky Note, for the desktop or a panel.

![The Stickier Notes widget](docs/widget.png)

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

Ctrl (⌘ on macOS) plus: N new note, W close the note (it stays in the notes folder), B bold,
I italic, Z undo, Shift+Z or Y redo, A select all, C/X/V copy, cut, paste, Q quit. Notes open
when you quit reopen at the next launch. There is no way yet to reopen a closed note from the
app: it is still in the notes folder, and a list of every note is coming
([#7](https://github.com/issamarida/stickier-notes/issues/7)). On Linux, notes the desktop
closes one right after another (as Plasma does when you log out) reopen next time, so closing
your last notes quickly with Alt+F4 or "close all" keeps them open for next time too. Escape closes an open row of choices. Ctrl+Backspace/Delete (⌥ on macOS) deletes a word. Drag the top bar to move the note
and the bottom-right corner to resize it.

## Build

```sh
cargo build --release
./target/release/stickier-notes
```

`--measure-startup` opens the notes, prints the time to the first frame (and memory on Linux),
then quits. `--self-test` checks the bundled font, saving and formatting without opening a
window; `--help` lists every option. The release downloads are built by
`.github/workflows/release.yml` from the scripts in `packaging/`. `STICKIER_NOTES_TIMING=1` also prints the time from each key press to the screen.
`STICKIER_NOTES_DATA_DIR` points the app at another notes folder.

## Licence

MIT. The bundled Inter font is under the SIL Open Font License
(`assets/fonts/Inter-LICENSE.txt`).
