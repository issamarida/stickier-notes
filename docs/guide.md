# Using Stickier Notes

## Many notes

Ctrl+N (⌘N on macOS) makes a new note. Ctrl+W (⌘W) or the × closes a note: it is saved and
hidden, and its file stays in the notes folder. Closing the last note quits. Ctrl+Q (⌘Q) quits
and keeps every open note open, so they all come back at the next launch, each where it was and
with its size and colour.

Notes that arrive from sync or another program stay hidden too, until you open them from the
board. If no note would open at launch, the newest one opens.

On Linux, notes the desktop closes one right after another (as Plasma does when you log out)
reopen next time, so closing your last notes quickly with Alt+F4 or "close all" keeps them open
for next time too.

## The board

Every note on one blackboard, the app's and the KDE widget's, pinned ones first and then the
newest. Three ways to open it, and each one also closes it:

- **Ctrl+O** (⌘O) in a note.
- **Meta+N** on KDE Plasma, from anywhere. (Meta is the Windows key.) To change it, search for
  "Stickier Notes Board" in System Settings, Shortcuts.
- **A button in the panel**: find "Stickier Notes Board" in the application menu, right-click it
  and choose "Add to Panel".

On other desktops, put the command `stickier-notes board` on a keyboard shortcut.

![The board, slid down under the panel](board.png)

On KDE Plasma, and on other Wayland desktops that let programs do it (Hyprland, Sway, COSMIC), the
board slides down from the top of the screen, and a click outside it, or going to another window,
closes it too. GNOME and X11 don't, so there it opens as a normal window, as it does on Windows
and macOS.

- **Type to search.** Every word has to be in the note, in any order; capitals and accents don't
  matter. The notes found stay lit, with the words ringed in chalk, even far down in a long note.
- **Click a note and write**, right there on the board; Enter does the same for the note with the
  chalk box. The strip shows the formatting tools, and the keys are those of a note's own window.
  It saves by itself, as below. Escape, or a click elsewhere, ends writing.
- **A new note** is one step away: the plus at the top right, Ctrl+N, or a double click on the bare
  board, which puts it there. When a search finds nothing, Enter makes a note of what you typed.
  On an empty board just type. A note you leave empty isn't kept.
- **Open in its own window, pin, copy** with the buttons that show on a note, or Ctrl+Enter, Ctrl+P
  and Ctrl+C. A copied note says so. Pins are kept on this computer only, so they never change a
  synced note.
- **Ctrl+V** sticks up what you copied as a new note.
- **Delete** (⌘⌫) or the × on a note takes it down: it falls into the chalk tray. "Stick it back"
  or Ctrl+Z puts it back up. A deleted note is kept for 30 days in the folder `deleted` in the
  notes folder. Click the fallen notes on the tray to see them all and how long each is kept, and
  click one to stick it back. It never replaces another note.

  ![A deleted note falling into the tray](board-delete.png)

- **Pull any edge or corner of the frame** to make the board as wide and as high as you like. It
  opens that way the next time. A double click on the frame gives it its own size back, and Escape
  while you pull undoes the pull. The size is kept on this computer only.
- **Pull a note by its curled corner**, or by any edge, to make it as large or as small as you
  like. Drag a note by its paper to put it somewhere else. It stays where you leave it, and the
  others make room. Two clicks on an edge put it back in line, and Escape while you pull undoes
  the pull. Sizes and places are kept on this computer only, not in the notes' files.
- The arrow keys go from note to note. Escape ends writing, clears the search, then closes the
  board. If what you wrote can't be saved, the board stays open and says why.

The board only runs while it is open. It leaves out all movement if your system is set to show
less of it.

## How saving works

- Saves 0.3 s after you stop typing, on a background thread.
- Each save writes its own temporary file, flushes it to disk and then swaps it in, so a crash
  or power cut leaves the old note or the new one, never an empty or half-written file. Saves to
  the same folder take turns, so two at once can't mix.
- A save never replaces a note that was changed somewhere else since it was opened (another
  window, a sync tool, an editor). Your version goes to a new file next to it,
  `<name> (conflict <time>).md`, and the note says so.
- If a save fails, the note turns red and says why, then keeps retrying.

  ![A note showing a failed save](save-failed.png)

- Closing a note saves it first and only hides it: its file stays. If that save fails, the note
  stays open and says why; closing again closes it without saving.
- Quitting (Ctrl+Q) saves every note first. If a note can't be saved, it comes forward (even
  from behind another note or minimized; on Wayland the desktop highlights it in the taskbar
  instead) and says why, the note you pressed Ctrl+Q in says another note isn't saved, and
  pressing Ctrl+Q again quits without saving.
- Cut only removes text once it is on the clipboard.
- One copy runs at a time. Opening the app again (from the menu, or after it started at login)
  brings the open notes forward instead of opening the same files twice. (On Wayland a program
  may only take the focus when the desktop passes on your click. If it doesn't, the note you used
  last is highlighted in the taskbar instead.)

## Formatting

The bar across the top of a note sets bold, italic, lines (underline and cross out), the text
size, the text colour, a highlight and the colour of the whole note. With text selected it changes
that text; with nothing selected it applies to what you type next. The note stays a readable
Markdown file:

```markdown
---
color: "#ffd6e7"
---
Shopping list for **Saturday**
- ~~eggs~~, *free range*
- ==milk== and <span style="color: #c62828">bread</span>
- <u>before noon</u>
```

Bold is `**bold**`, italic `*italic*`, crossed out `~~crossed out~~` and the yellow highlight
`==highlight==`. Underlined text is `<u>underlined</u>`; text colour, size and the other highlights
are written as `<span style="…">`, and the note's colour as a `color:` line at the top. Markdown
written by hand opens with the same formatting.

## Undo

Ctrl+Z takes back typing word by word, and formatting, pastes and the note's colour one at a time.
The note only scrolls if the change is off screen.

## Keys

Ctrl (⌘ on macOS) plus: N new note, W close the note, B bold, I italic, U underline, Shift+X cross
out, Z undo, Shift+Z or Y redo, A select all, C/X/V copy, cut, paste, O the board, Q quit. Escape closes an open
row of choices. Ctrl+Backspace/Delete (⌥ on macOS) deletes a word. Drag the top bar to move the
note and the bottom-right corner to resize it.

## Where notes are kept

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

## The KDE Plasma widget

The widget uses the program for every read and save, so it gets the same crash-safe saving as
the app, 0.3 s after you stop typing. Each widget keeps its note in `notes/widgets/`.
**Removing the widget doesn't delete its note**: the file stays there. If you delete the note
on the board, its widget says so and offers to put it back. If a save fails, a red bar says why
and it retries every 2 s. Edits made to the note elsewhere (in the app, on the board, by a sync
tool) show up at once, and a save never replaces them: if the file changed while you were
typing, your text goes to a conflict copy and the widget says so. Opening a note never rewrites
it; only your edits do.

macOS and Windows have no desktop widgets you can type into, so there the app's own window is the
note. How to install the widget: [install.md](install.md#kde-plasma-widget).
