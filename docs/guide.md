# Using Stickier Notes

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

## Keys

Ctrl (⌘ on macOS) plus: B bold, I italic, Z undo, Shift+Z or Y redo, A select all, C/X/V copy,
cut, paste, Q quit. Escape closes an open row of choices. Ctrl+Backspace/Delete (⌥ on macOS)
deletes a word. Drag the top bar to move the note and the bottom-right corner to resize it.

## Where notes are kept

| System | Folder |
|---|---|
| Linux | `~/.local/share/stickier-notes/notes/` |
| macOS | `~/Library/Application Support/stickier-notes/notes/` |
| Windows | `%APPDATA%\stickier-notes\notes\` |

The app used to be called sticky-note. On its first launch it moves the old `sticky-note`
folder to the new name and leaves a link behind (on Linux and macOS), so nothing is lost.

## The KDE Plasma widget

The widget uses the program for every read and save, so it gets the same crash-safe saving as the
app, 0.3 s after you stop typing. Each widget keeps its note in `notes/widgets/`. **Removing the
widget doesn't delete its note**: the file stays there. If a save fails, a red bar says why and it
retries every 2 s. Edits made to the file elsewhere show up when you click back into the widget,
and a save never replaces them: if the file changed while you were typing, your text goes to a
conflict copy and the widget says so. Opening a note never rewrites it; only your edits do.

macOS and Windows have no desktop widgets you can type into, so there the app's own window is the
note. How to install the widget: [install.md](install.md#kde-plasma-widget).
