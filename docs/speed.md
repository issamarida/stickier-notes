# Speed, and how Stickier Notes compares

## How it compares

| | Stickier Notes | Microsoft Sticky Notes | macOS Stickies | KDE Sticky Note widget | xpad |
|---|---|---|---|---|---|
| Runs on | Linux, Windows, macOS | Windows; the web and phones when signed in[^ms] | macOS | KDE Plasma | Linux |
| Account | None | None on one PC; a Microsoft account to sync[^ms] | None | None | None |
| Works offline | Yes | Yes; syncing needs the internet | Yes | Yes | Yes |
| Your notes are | Markdown files you can open in any editor | Kept by the app, and in Microsoft's cloud when you sign in | RTFD files in the app's private folder[^stickies] | HTML saved as `.txt` files in `~/.local/share/plasma_notes`[^kde] | Plain-text files in `~/.config/xpad`[^xpadfaq] |
| Formatting | Bold, italic, 4 text sizes, 7 text colours, 5 highlights, 8 note colours | Bold, italic, underline, strikethrough, bullets, pictures, note colours; no font or size choice[^ms] | Fonts, sizes, colours | Bold, italic, underline, strikethrough; note colour; one text colour and one text size per note[^kde] | One font and colour per note |
| Several notes at once | One window for now | Yes | Yes | Yes (one per widget) | Yes |
| Wayland | Yes, and X11 | — | — | Yes | Partly: notes can't be resized or moved by their title bar[^xpad] |
| Window shown after launch, memory[^cmp] | 10–12 ms, 12 MB | Not measured (no Linux version) | Not measured (no Linux version) | Part of the Plasma desktop | 73–91 ms, 43 MB |
| Open source | Yes (MIT) | No | No | Yes (GPL) | Yes (GPL) |

[^ms]: Microsoft: [Create a sticky note](https://support.microsoft.com/windows/apps/stickynotes/create-a-sticky-note), [Get started with Sticky Notes](https://support.microsoft.com/windows/apps/stickynotes/get-started-with-sticky-notes) and [Where did my Sticky Notes go?](https://support.microsoft.com/windows/apps/stickynotes/where-did-my-sticky-notes-go)
[^stickies]: One RTFD package per note under `~/Library/Containers/com.apple.Stickies/` ([Apple Community](https://discussions.apple.com/thread/255445855)).
[^xpad]: [xpad bug 1932020](https://bugs.launchpad.net/xpad/+bug/1932020).
[^xpadfaq]: [xpad FAQ](https://wiki.gnome.org/Apps/Xpad/FAQ) on the GNOME wiki.
[^kde]: The widget's source in KDE's `kdeplasma-addons`: [filesystemnoteloader.cpp](https://invent.kde.org/plasma/kdeplasma-addons/-/blob/v6.8.4/applets/notes/filesystemnoteloader.cpp) and [main.qml](https://invent.kde.org/plasma/kdeplasma-addons/-/blob/v6.8.4/applets/notes/qml/main.qml) (Plasma 6.8.4).
[^cmp]: Both measured the same way by `scripts/compare-xpad.sh`: in one Arch Linux container on a bare virtual X11 screen, the median of 10 launches from start until the window is shown, and memory 3 s later. xpad 6.0.0. On a real desktop both take longer.

## Why it's fast

- **Native code.** No browser engine inside, unlike Electron or Tauri apps.
- **Opens with a bundled font.** Loading every system font can take half a second; that runs in
  the background after the note is already on screen.
- **Sleeps when idle.** Nothing runs until you type, click or a save is due: no timers, no
  polling.
- **Draws on the processor.** A note is small, so a full repaint after a key press takes well under
  a millisecond.

## Measurements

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

While typing the text in [the README's GIF](../README.md) (92 key presses and clicks, on XWayland),
each new frame was drawn 0.27 ms after the input in the median case and within 0.8 ms for 95% of
them; the slowest took 7.9 ms. Run the app with `STICKIER_NOTES_TIMING=1` and it prints an
`input to screen:` line for each one. `--measure-startup` opens the note, prints the time to the
first frame (and memory on Linux), then quits.

Downloads are 1.7 MB (Windows zip) to 3.5 MB (AppImage).

## Run it yourself

From a clone (Linux; the comparison needs x86_64 and Docker):

```sh
cargo build --release
scripts/benchmark.sh        # in your desktop session: flashes a note open 10 times,
                            # then leaves one open for about 15 s
scripts/compare-xpad.sh     # Stickier Notes and xpad side by side, in Docker
```
