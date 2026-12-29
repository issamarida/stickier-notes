//! The note that is written on right on the board: its text, the tools on its strip, and when
//! it is saved. The board (`board::writing`) says where it is and draws it.

use crate::board::{Mods, Press};
use crate::note::{Format, Note};
use crate::storage::{SaveResult, Saver};
use crate::toolbar::{Command, Hover, TOOLS, Tool, Toolbar};
use crate::{DOUBLE_CLICK, RETRY_DELAY, SAVE_DELAY};
use cosmic_text::{Action, Cursor, Edit, FontSystem, Motion, Scroll};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use winit::dpi::PhysicalPosition;

/// The tools are this much smaller than in a note's own window: they share the strip with the
/// board's buttons.
const TOOLS_SCALE: f32 = 0.8;
/// Someone who types without a pause is saved this often.
const LONGEST_WAIT: Duration = Duration::from_secs(2);

/// What a key asks for that the note can't do itself.
#[derive(Debug, PartialEq)]
pub enum Wish {
    /// The key did what it does, or nothing.
    None,
    Copy(String),
    Paste,
    /// Escape: done writing.
    Done,
    /// Not a key for writing.
    Pass,
}

pub struct Writer {
    /// How the board calls the note.
    pub name: String,
    /// Where it is saved, and where it was before that was changed elsewhere too.
    pub path: PathBuf,
    before: Vec<PathBuf>,
    pub note: Note,
    pub toolbar: Toolbar,
    /// The tool whose row of choices is open.
    pub popup: Option<Tool>,
    pub hover: Option<Hover>,
    /// It has to be drawn again.
    pub stale: bool,
    /// Laid out with the system's fonts.
    pub wide: bool,
    /// The pointer selects text.
    pub selecting: bool,
    /// The selected text goes once the clipboard has it.
    pub cutting: bool,
    clicked: Option<(Instant, (f32, f32), u8)>,
    /// The newest text that is in its file, and that was sent there.
    saved: u64,
    sent: u64,
    /// When it is saved, and since when it has waited.
    due: Option<Instant>,
    since: Option<Instant>,
    pub error: Option<String>,
}

impl Writer {
    pub fn new(
        name: String,
        path: PathBuf,
        note: Note,
        fonts: &mut FontSystem,
        scale: f32,
    ) -> Self {
        let revision = note.revision();
        Self {
            name,
            path,
            before: Vec::new(),
            note,
            toolbar: tools(fonts, scale),
            popup: None,
            hover: None,
            stale: true,
            wide: false,
            selecting: false,
            cutting: false,
            clicked: None,
            saved: revision,
            sent: revision,
            due: None,
            since: None,
            error: None,
        }
    }

    /// Lays the tools out for another scale or other fonts.
    pub fn rescale(&mut self, fonts: &mut FontSystem, scale: f32) {
        self.toolbar = tools(fonts, scale);
        self.stale = true;
    }

    /// How wide the tools are, from the paper's left edge.
    pub fn tools_width(&self) -> i32 {
        let last = self.toolbar.tool_rect(TOOLS.len() - 1);
        last.x + last.w
    }

    /// Something was done to the note, which was at `before`.
    fn done(&mut self, before: u64, now: Instant) {
        self.stale = true;
        if self.note.revision() != before {
            let since = *self.since.get_or_insert(now);
            self.due = Some((now + SAVE_DELAY).min(since + LONGEST_WAIT).max(now));
        }
    }

    /// Runs `change` on the note.
    pub fn change(&mut self, now: Instant, change: impl FnOnce(&mut Note)) {
        let before = self.note.revision();
        change(&mut self.note);
        self.done(before, now);
    }

    pub fn key(&mut self, fonts: &mut FontSystem, key: &Press, mods: Mods, now: Instant) -> Wish {
        // Any key closes an open row of choices; Escape does only that.
        if self.popup.take().is_some() {
            self.stale = true;
            if *key == Press::Escape {
                return Wish::None;
            }
        }
        let mac = cfg!(target_os = "macos");
        let ends = mods.command && !mac;
        let motion = match key {
            Press::Left if mac && mods.command => Motion::Home,
            Press::Right if mac && mods.command => Motion::End,
            Press::Up if mac && mods.command => Motion::BufferStart,
            Press::Down if mac && mods.command => Motion::BufferEnd,
            Press::Left if mods.word => Motion::PreviousWord,
            Press::Right if mods.word => Motion::NextWord,
            Press::Left => Motion::Left,
            Press::Right => Motion::Right,
            Press::Up => Motion::Up,
            Press::Down => Motion::Down,
            Press::Home if ends => Motion::BufferStart,
            Press::End if ends => Motion::BufferEnd,
            Press::Home => Motion::Home,
            Press::End => Motion::End,
            Press::PageUp => Motion::PageUp,
            Press::PageDown => Motion::PageDown,
            _ => return self.write(fonts, key, mods, now),
        };
        self.change(now, |note| note.move_cursor(fonts, motion, mods.shift));
        Wish::None
    }

    fn write(&mut self, fonts: &mut FontSystem, key: &Press, mods: Mods, now: Instant) -> Wish {
        let format = |format: Format| {
            move |note: &mut Note| {
                note.format(format);
            }
        };
        match key {
            Press::Text(text) => self.change(now, |note| note.type_text(fonts, text)),
            Press::Tab => self.change(now, |note| note.type_text(fonts, "\t")),
            Press::Enter if !mods.command => {
                self.change(now, |note| note.edit(fonts, Action::Enter));
            }
            Press::Backspace => self.change(now, |note| note.edit(fonts, Action::Backspace)),
            Press::BackWord => {
                self.change(now, |note| note.delete_word(fonts, Motion::PreviousWord));
            }
            Press::Delete if mods.word => {
                self.change(now, |note| note.delete_word(fonts, Motion::NextWord));
            }
            Press::Delete => self.change(now, |note| note.edit(fonts, Action::Delete)),
            Press::SelectAll => self.change(now, Note::select_all),
            Press::Bold => self.change(now, format(Format::Bold)),
            Press::Italic => self.change(now, format(Format::Italic)),
            Press::Underline => self.change(now, format(Format::Underline)),
            Press::Strike => self.change(now, format(Format::Strike)),
            Press::Undo => self.change(now, Note::undo),
            Press::Redo => self.change(now, Note::redo),
            Press::Copy | Press::Cut => {
                // With nothing selected, copying means the whole note, as anywhere on the board.
                self.cutting = *key == Press::Cut;
                return match self.note.copy() {
                    Some(text) => Wish::Copy(text),
                    None if self.cutting => Wish::None,
                    None => Wish::Pass,
                };
            }
            Press::Paste => return Wish::Paste,
            Press::Escape => return Wish::Done,
            _ => return Wish::Pass,
        }
        Wish::None
    }

    /// The clipboard has the text, or couldn't take it.
    pub fn copied(&mut self, worked: bool, now: Instant) {
        if std::mem::take(&mut self.cutting) && worked {
            self.change(now, |note| {
                note.cut();
            });
        }
    }

    /// Whether a paper this `width` has room for the tools and their rows of choices.
    pub fn has_tools(&self, width: i32) -> bool {
        let row = |tool: &Tool| self.toolbar.popup_rect(*tool, width).w;
        let row = TOOLS.iter().map(row).max().unwrap_or(0);
        self.tools_width().max(row) <= width
    }

    /// The tool or choice at `at`, from the corner of a paper `width` wide.
    fn tool_at(&self, at: (f32, f32), width: i32) -> Option<Hover> {
        let p = PhysicalPosition::new(at.0 as f64, at.1 as f64);
        if let Some(tool) = self.popup
            && let Some(choice) = self.toolbar.choice_at(tool, width, p)
        {
            return Some(Hover::Choice(choice));
        }
        let fits = self.has_tools(width);
        self.toolbar.tool_at(p).filter(|_| fits).map(Hover::Tool)
    }

    /// The pointer is at `at`, from the paper's corner, or elsewhere. Whether it is on a tool.
    pub fn point(&mut self, at: Option<(f32, f32)>, width: i32) -> bool {
        let hover = at.and_then(|at| self.tool_at(at, width));
        if hover != self.hover {
            self.hover = hover;
            self.stale = true;
        }
        hover.is_some()
    }

    /// The button went down at `at`, from the paper's corner. Whether the tools took that.
    pub fn press_tools(&mut self, at: (f32, f32), width: i32, now: Instant) -> bool {
        let open = self.popup.take();
        self.stale |= open.is_some();
        let hit = match open {
            Some(tool) => {
                let p = PhysicalPosition::new(at.0 as f64, at.1 as f64);
                let choice = self.toolbar.choice_at(tool, width, p);
                if let Some(choice) = choice {
                    self.command(tool.command(tool.choices()[choice]), now);
                    return true;
                }
                self.toolbar.popup_rect(tool, width).contains(p)
            }
            None => false,
        };
        match self.tool_at(at, width) {
            Some(Hover::Tool(tool)) if tool.choices().is_empty() => {
                self.command(tool.command(None), now);
            }
            // A click on the open one only closes it.
            Some(Hover::Tool(tool)) => {
                self.popup = (open != Some(tool)).then_some(tool);
                self.stale = true;
            }
            _ => return hit,
        }
        true
    }

    fn command(&mut self, command: Command, now: Instant) {
        self.change(now, |note| match command {
            Command::Format(format) => {
                note.format(format);
            }
            Command::NoteColor(color) => note.set_color(color),
        });
    }

    /// The button went down on the text at `at`, from where the text begins: puts the cursor
    /// there, or selects the word or the line.
    pub fn press_text(&mut self, fonts: &mut FontSystem, at: (f32, f32), now: Instant) {
        let near = |p: (f32, f32)| (p.0 - at.0).abs() < 4.0 && (p.1 - at.1).abs() < 4.0;
        let count = match self.clicked {
            Some((then, p, n)) if now - then < DOUBLE_CLICK && near(p) => n % 3 + 1,
            _ => 1,
        };
        self.clicked = Some((now, at, count));
        let (x, y) = (at.0 as i32, at.1 as i32);
        let action = match count {
            1 => Action::Click { x, y },
            2 => Action::DoubleClick { x, y },
            _ => Action::TripleClick { x, y },
        };
        self.change(now, |note| note.pointer(fonts, action));
        self.selecting = true;
    }

    /// The first click, at `at`, was on the text at `cursor`.
    pub fn begin_at(&mut self, cursor: Cursor, at: (f32, f32), now: Instant) {
        let cursor = self.note.editor().with_buffer(|b| {
            // The file may have changed since that was seen.
            let line = cursor.line.min(b.lines.len().saturating_sub(1));
            let text = b.lines.get(line).map_or("", |line| line.text());
            let mut index = cursor.index.min(text.len());
            while !text.is_char_boundary(index) {
                index -= 1;
            }
            Cursor::new_with_affinity(line, index, cursor.affinity)
        });
        self.note.editor().set_cursor(cursor);
        self.clicked = Some((now, at, 1));
        self.stale = true;
    }

    pub fn drag_text(&mut self, fonts: &mut FontSystem, at: (f32, f32), now: Instant) {
        let (x, y) = (at.0 as i32, at.1 as i32);
        self.change(now, |note| note.pointer(fonts, Action::Drag { x, y }));
    }

    /// Scrolls the text. Whether there was more of it that way.
    pub fn scroll(&mut self, fonts: &mut FontSystem, pixels: f32) -> bool {
        let place = |note: &mut Note| note.editor().with_buffer(|b| b.scroll());
        let before = place(&mut self.note);
        self.note.pointer(fonts, Action::Scroll { pixels });
        self.note.editor().shape_as_needed(fonts, false);
        let moved = place(&mut self.note) != before;
        self.stale |= moved;
        moved
    }

    /// Shows the text from line `line` on.
    pub fn show_from(&mut self, line: usize) {
        let scroll = Scroll::new(line, 0.0, 0.0);
        self.note.editor().with_buffer_mut(|b| b.set_scroll(scroll));
    }

    /// Puts the cursor where writing begins without a click: at the end if all of the note is
    /// seen, else at `first`, where what is seen begins.
    pub fn begin(&mut self, first: Cursor) {
        let end = self.note.editor().with_buffer(|b| {
            let last = b.lines.len().saturating_sub(1);
            let seen = b.layout_runs().last().is_some_and(|run| {
                let long = b.lines[last].text().len();
                let end = run.glyphs.iter().map(|g| g.end).max().unwrap_or(0);
                run.line_i == last && end == long
            });
            (seen && first == Cursor::new(0, 0))
                .then(|| Cursor::new(last, b.lines[last].text().len()))
        });
        self.note.editor().set_cursor(end.unwrap_or(first));
        self.stale = true;
    }

    /// Takes over a newer text from its file.
    pub fn replace(&mut self, note: Note) {
        self.note = note;
        (self.saved, self.sent) = (self.note.revision(), self.note.revision());
        (self.due, self.since, self.error) = (None, None, None);
        self.stale = true;
    }

    /// Whether a save of `path` was one of this note.
    pub fn saves_to(&self, path: &Path) -> bool {
        self.path == path || self.before.iter().any(|p| p == path)
    }

    /// From now on it is saved at `path` and called `name`. Returns the name before.
    pub fn follow(&mut self, path: PathBuf, name: String) -> String {
        let old = std::mem::replace(&mut self.path, path);
        self.before.push(old);
        std::mem::replace(&mut self.name, name)
    }

    /// When it has to be saved.
    pub fn due(&self) -> Option<Instant> {
        self.due
    }

    /// Whether everything written is in its file.
    pub fn is_saved(&self) -> bool {
        self.note.revision() == self.saved
    }

    /// Sends what is new to the save thread.
    pub fn save(&mut self, saver: &Saver) {
        (self.due, self.since) = (None, None);
        let revision = self.note.revision();
        if revision == self.saved || (revision == self.sent && self.error.is_none()) {
            return;
        }
        let text = self.note.markdown();
        // No file for a note that never had any text.
        if self.note.is_empty() && self.sent == 0 && !self.path.exists() {
            (self.saved, self.sent) = (revision, revision);
            return;
        }
        self.sent = revision;
        saver.save(self.path.clone(), text, revision);
    }

    /// Hears how a save went. A failed one is tried again.
    pub fn heard(&mut self, result: &SaveResult, now: Instant) {
        match &result.result {
            Ok(()) => {
                self.saved = self.saved.max(result.revision);
                self.error = None;
            }
            Err(err) => {
                self.error = Some(err.clone());
                self.due.get_or_insert(now + RETRY_DELAY);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.note.is_empty()
    }
}

fn tools(fonts: &mut FontSystem, scale: f32) -> Toolbar {
    Toolbar::new(fonts, (scale * TOOLS_SCALE) as f64)
}
