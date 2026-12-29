//! The text of one note and every way it can be edited, with undo and redo.
//!
//! Formatting lives in the editor's own per-span attributes: each span's `metadata` is an index
//! into `styles`, and the font weight, slant, colour and size are worked out from that style.
//! The file is Markdown (see `format`), read once when the note opens and written on each save.
//!
//! This holds no window, so all of it is tested without a screen.

use crate::format::{self, Doc, Rgb, Style};
use cosmic_text::{
    Action, Attrs, AttrsList, Buffer, BufferLine, Change, Color, Cursor, Edit, Editor, Family,
    FontSystem, Metrics, Motion, Selection, Shaping, UnderlineStyle, Weight, Wrap,
};
use std::ops::Range;
use std::time::{Duration, Instant};

pub const FONT_FAMILY: &str = "Inter";
/// Typing within this long of the last keystroke is undone together.
const TYPING_GROUP: Duration = Duration::from_millis(1000);

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditKind {
    Typing,
    Other,
}

/// The styled parts of one line: byte ranges and indices into `Note::styles`, plain parts left
/// out.
type LineStyles = Vec<(Range<usize>, usize)>;
/// The formatting of the lines an edit touches, from line `first` on. Only those lines are
/// kept, so an undo step costs the same in a long note as in a short one.
struct Region {
    first: usize,
    lines: Vec<LineStyles>,
}

struct UndoEntry {
    change: Change,
    kind: EditKind,
    at: Instant,
    /// How the touched lines were formatted before this entry's first edit.
    before: Region,
    /// Where the cursor was right after its last edit. Typing anywhere else is another step.
    end: Cursor,
    /// How many lines the note had before it, to find the touched lines after it.
    lines_before: usize,
    place: Place,
}

struct RedoEntry {
    change: Change,
    before: Region,
    after: Region,
    lines_before: usize,
    place: Place,
}

/// Where a step's change is, for undo and redo to go to.
#[derive(Clone, Copy)]
enum Place {
    /// Typed or deleted text: the editor puts the cursor there.
    Text,
    /// Formatted text, from start to end, which is selected again.
    Formatted(Cursor, Cursor),
    /// The note's colour, with the other colour of the step. Nowhere in the text.
    Color(Option<Rgb>),
}

/// A toolbar or shortcut action on the selection, or on what is typed next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Bold,
    Italic,
    Underline,
    Strike,
    Size(Option<u8>),
    Color(Option<Rgb>),
    Highlight(Option<Rgb>),
}

impl Format {
    /// `on` says whether a toggle (bold, italic, underline, strike) turns on or off.
    fn apply(self, mut style: Style, on: bool) -> Style {
        match self {
            Format::Bold => style.bold = on,
            Format::Italic => style.italic = on,
            Format::Underline => style.underline = on,
            Format::Strike => style.strike = on,
            Format::Size(size) => style.size = size,
            Format::Color(color) => style.color = color,
            Format::Highlight(color) => style.highlight = color,
        }
        style.normalized()
    }
}

pub struct Note {
    editor: Editor<'static>,
    undo: Vec<UndoEntry>,
    redo: Vec<RedoEntry>,
    /// Goes up by one for every change to the text or its look, so saves know what they wrote.
    revision: u64,
    /// Every style in use; span metadata points in here. Index 0 is plain text.
    styles: Vec<Style>,
    /// Formatting chosen with nothing selected, for the next text typed here.
    typing: Option<Style>,
    color: Option<Rgb>,
    /// Device pixels per logical pixel, and line height per font size.
    unit: f32,
    line_factor: f32,
}

pub fn attrs() -> Attrs<'static> {
    Attrs::new().family(Family::Name(FONT_FAMILY))
}

fn intern(styles: &mut Vec<Style>, style: Style) -> usize {
    let style = style.normalized();
    match styles.iter().position(|s| *s == style) {
        Some(i) => i,
        None => {
            styles.push(style);
            styles.len() - 1
        }
    }
}

impl Note {
    /// Opens a note from the Markdown in its file, at its top.
    pub fn new(font_system: &mut FontSystem, metrics: Metrics, markdown: &str) -> Self {
        Self::show(font_system, metrics, &format::parse(markdown))
    }

    /// Opens a note, at its top.
    pub fn show(font_system: &mut FontSystem, metrics: Metrics, doc: &Doc) -> Self {
        let mut buffer = Buffer::new(font_system, metrics);
        buffer.set_wrap(Wrap::WordOrGlyph);
        let mut note = Self {
            editor: Editor::new(buffer),
            undo: Vec::new(),
            redo: Vec::new(),
            revision: 0,
            styles: vec![Style::PLAIN],
            typing: None,
            color: doc.color,
            unit: metrics.font_size / format::BASE_SIZE as f32,
            line_factor: metrics.line_height / metrics.font_size,
        };
        note.load(doc);
        note
    }

    /// The same note after its file was changed elsewhere: the cursor and the lines on screen
    /// stay where they were, as far as the new text goes.
    pub fn reopened(&self, font_system: &mut FontSystem, metrics: Metrics, markdown: &str) -> Self {
        let mut new = Self::new(font_system, metrics, markdown);
        let old = self.editor.cursor();
        let scroll = self.editor.with_buffer(|b| b.scroll());
        let cursor = new.editor.with_buffer_mut(|buffer| {
            let last = buffer.lines.len().saturating_sub(1);
            if scroll.line <= last {
                buffer.set_scroll(scroll);
            }
            let line = old.line.min(last);
            let text = buffer.lines.get(line).map_or("", |l| l.text());
            let mut index = old.index.min(text.len());
            while !text.is_char_boundary(index) {
                index -= 1;
            }
            Cursor::new(line, index)
        });
        new.editor.set_cursor(cursor);
        new
    }

    /// Replaces the text and formatting with `doc`'s.
    fn load(&mut self, doc: &Doc) {
        let base = self.attrs_for(0);
        self.editor.with_buffer_mut(|buffer| {
            buffer.set_text(&doc.text, &base, Shaping::Advanced, None);
        });
        if doc.runs.is_empty() {
            return;
        }
        // Lines in the buffer line up with the text's lines; give each its runs.
        let mut lines: Vec<Vec<(Range<usize>, Style)>> = Vec::new();
        let mut runs = doc.runs.iter().peekable();
        self.editor.with_buffer(|buffer| {
            let mut offset = 0;
            for line in &buffer.lines {
                let end = offset + line.text().len();
                let mut styles = Vec::new();
                while let Some(run) = runs.next_if(|r| r.start < end) {
                    styles.push((run.start - offset..run.end - offset, run.style));
                }
                lines.push(styles);
                offset = end + line.ending().as_str().len();
            }
        });
        let lists: Vec<Option<AttrsList>> = lines
            .into_iter()
            .map(|styles| {
                if styles.is_empty() {
                    return None;
                }
                let styles: LineStyles = styles
                    .into_iter()
                    .map(|(r, style)| (r, intern(&mut self.styles, style)))
                    .collect();
                Some(self.attrs_list(&styles))
            })
            .collect();
        self.editor.with_buffer_mut(|buffer| {
            for (line, list) in buffer.lines.iter_mut().zip(lists) {
                if let Some(list) = list {
                    line.set_attrs_list(list);
                }
            }
        });
    }

    /// Whether there is nothing to read in it.
    pub fn is_empty(&self) -> bool {
        self.editor
            .with_buffer(|b| b.lines.iter().all(|line| line.text().trim().is_empty()))
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn editor(&mut self) -> &mut Editor<'static> {
        &mut self.editor
    }

    /// The attributes that draw style number `index`.
    fn attrs_for(&self, index: usize) -> Attrs<'static> {
        let style = self.styles[index];
        let mut attrs = attrs().metadata(index);
        if style.bold {
            attrs = attrs.weight(Weight::BOLD);
        }
        if style.italic {
            attrs = attrs.style(cosmic_text::Style::Italic);
        }
        if style.underline {
            attrs = attrs.underline(UnderlineStyle::Single);
        }
        if style.strike {
            attrs = attrs.strikethrough();
        }
        if let Some(c) = style.color {
            attrs = attrs.color(Color::rgb((c >> 16) as u8, (c >> 8) as u8, c as u8));
        }
        if let Some(px) = style.size {
            let size = px as f32 * self.unit;
            attrs = attrs.metrics(Metrics::new(size, (size * self.line_factor).round()));
        }
        attrs
    }

    /// The highlight colour of a glyph, from its span's metadata.
    pub fn highlight(&self, metadata: usize) -> Option<Rgb> {
        self.styles.get(metadata).and_then(|s| s.highlight)
    }

    /// Calls `f` with each highlighted glyph's box (x, top, width, height) in text
    /// coordinates, after layout.
    pub fn highlights(&self, mut f: impl FnMut(f32, f32, f32, f32, Rgb)) {
        if self.styles.iter().all(|s| s.highlight.is_none()) {
            return;
        }
        self.editor.with_buffer(|buffer| {
            for run in buffer.layout_runs() {
                for glyph in run.glyphs {
                    if let Some(color) = self.highlight(glyph.metadata) {
                        f(glyph.x, run.line_top, glyph.w, run.line_height, color);
                    }
                }
            }
        });
    }

    pub fn color(&self) -> Option<Rgb> {
        self.color
    }

    pub fn set_color(&mut self, color: Option<Rgb>) {
        if self.color == color {
            return;
        }
        let place = Place::Color(std::mem::replace(&mut self.color, color));
        self.undo.push(UndoEntry {
            change: Change::default(),
            kind: EditKind::Other,
            at: Instant::now(),
            before: Region {
                first: 0,
                lines: Vec::new(),
            },
            end: self.editor.cursor(),
            lines_before: self.line_count(),
            place,
        });
        self.redo.clear();
        self.revision += 1;
    }

    /// The note as it looks now.
    pub fn doc(&self) -> Doc {
        let mut doc = Doc {
            color: self.color,
            ..Doc::default()
        };
        self.editor.with_buffer(|buffer| {
            for line in &buffer.lines {
                let text = line.text();
                let mut at = 0;
                for (range, index) in self.line_styles(line) {
                    doc.push(&text[at..range.start], Style::PLAIN);
                    doc.push(&text[range.clone()], self.styles[index]);
                    at = range.end;
                }
                doc.push(&text[at..], Style::PLAIN);
                doc.push(line.ending().as_str(), Style::PLAIN);
            }
        });
        doc
    }

    /// What the note's file should hold.
    pub fn markdown(&self) -> String {
        format::to_markdown(&self.doc())
    }

    /// The plain text, without formatting.
    #[cfg(test)]
    pub fn text(&self) -> String {
        self.doc().text
    }

    /// The styled parts of a line. A line's default attributes count too: a line started from
    /// bold text is bold until a span says otherwise.
    fn line_styles(&self, line: &BufferLine) -> LineStyles {
        let list = line.attrs_list();
        let default = list.defaults().metadata;
        let len = line.text().len();
        let mut out: LineStyles = Vec::new();
        let mut push = |range: Range<usize>, index: usize| {
            if range.is_empty() || index == 0 || index >= self.styles.len() {
                return;
            }
            match out.last_mut() {
                Some((last, i)) if last.end == range.start && *i == index => last.end = range.end,
                _ => out.push((range, index)),
            }
        };
        let mut at = 0;
        for (range, attrs) in list.spans_iter() {
            let (start, end) = (range.start.min(len), range.end.min(len));
            if start > at {
                push(at..start, default);
            }
            push(start..end, attrs.metadata);
            at = at.max(end);
        }
        push(at..len, default);
        out
    }

    fn attrs_list(&self, styles: &LineStyles) -> AttrsList {
        let mut list = AttrsList::new(&self.attrs_for(0));
        for (range, index) in styles {
            list.add_span(range.clone(), &self.attrs_for(*index));
        }
        list
    }

    fn line_count(&self) -> usize {
        self.editor.with_buffer(|b| b.lines.len())
    }

    /// The formatting of `count` lines from line `first` on.
    fn region(&self, first: usize, count: usize) -> Region {
        self.editor.with_buffer(|buffer| Region {
            first,
            lines: buffer
                .lines
                .iter()
                .skip(first)
                .take(count)
                .map(|line| self.line_styles(line))
                .collect(),
        })
    }

    /// The lines an edit at the cursor or selection can touch: those, and one line either
    /// side for a Backspace or Delete that joins two lines.
    fn edit_region(&self) -> Region {
        let cursor = self.editor.cursor();
        let (mut lo, mut hi) = (cursor.line, cursor.line);
        if let Some((a, b)) = self.editor.selection_bounds() {
            lo = lo.min(a.line);
            hi = hi.max(b.line);
        }
        let last = self.line_count().saturating_sub(1);
        let first = lo.saturating_sub(1);
        self.region(first, (hi + 1).min(last) + 1 - first)
    }

    fn restore(&mut self, region: &Region) {
        let lists: Vec<AttrsList> = region.lines.iter().map(|s| self.attrs_list(s)).collect();
        self.editor.with_buffer_mut(|buffer| {
            for (line, list) in buffer.lines.iter_mut().skip(region.first).zip(lists) {
                line.set_attrs_list(list);
            }
        });
    }

    /// Lays the text out again from scratch, keeping the cursor, the selection and the place on
    /// screen. Used when the fonts or the screen scale change.
    pub fn relayout(&mut self, font_system: &mut FontSystem, metrics: Metrics) {
        let doc = self.doc();
        let cursor = self.editor.cursor();
        let selection = self.editor.selection();
        // Setting the text scrolls to the top.
        let cursor_shown = self.editor.cursor_position().is_some();
        let (mut scroll, old) = self.editor.with_buffer(|b| (b.scroll(), b.metrics()));
        scroll.vertical *= metrics.line_height / old.line_height;
        self.unit = metrics.font_size / format::BASE_SIZE as f32;
        self.line_factor = metrics.line_height / metrics.font_size;
        self.editor.with_buffer_mut(|b| b.set_metrics(metrics));
        self.load(&doc);
        self.editor.with_buffer_mut(|b| b.set_scroll(scroll));
        self.editor.set_cursor(cursor);
        self.editor.set_selection(selection);
        if cursor_shown {
            // Other fonts can make the lines above it taller.
            self.go_to_change(&mut Place::Text, None);
        }
        self.editor.shape_as_needed(font_system, false);
    }

    fn record(&mut self, kind: EditKind, edit: impl FnOnce(&mut Editor<'static>)) {
        let now = Instant::now();
        let cursor = self.editor.cursor();
        // Typing joins the step before only where that step left off, and only on the lines it
        // saved, so undo and redo can put their formatting back.
        let joins = self.undo.last().is_some_and(|last| {
            kind == EditKind::Typing
                && last.kind == EditKind::Typing
                && now.duration_since(last.at) < TYPING_GROUP
                && (last.before.first..last.before.first + last.before.lines.len())
                    .contains(&cursor.line)
                && (last.end.line, last.end.index) == (cursor.line, cursor.index)
        });
        let lines_before = self.line_count();
        let before = if joins {
            Region {
                first: 0,
                lines: Vec::new(),
            }
        } else {
            self.edit_region()
        };
        self.editor.start_change();
        edit(&mut self.editor);
        let Some(change) = self.editor.finish_change() else {
            return;
        };
        if change.items.is_empty() {
            return;
        }
        self.revision += 1;
        self.redo.clear();
        if joins && let Some(last) = self.undo.last_mut() {
            last.change.items.extend(change.items);
            last.at = now;
            last.end = self.editor.cursor();
            return;
        }
        self.undo.push(UndoEntry {
            change,
            kind,
            at: now,
            before,
            end: self.editor.cursor(),
            lines_before,
            place: Place::Text,
        });
    }

    /// The attributes for text typed now: the chosen typing style, if any. At the start of a
    /// line, text takes the style of the text after it (the editor would give it the line's
    /// default), so it matches what the toolbar shows.
    fn typing_attrs(&mut self) -> Option<AttrsList> {
        let index = match self.typing.take() {
            Some(style) => intern(&mut self.styles, style),
            None => {
                let cursor = self.editor.cursor();
                if cursor.index != 0 || self.selected().is_some() {
                    return None;
                }
                self.editor.with_buffer(|b| {
                    let line = b.lines.get(cursor.line)?;
                    (!line.text().is_empty()).then(|| line.attrs_list().get_span(0).metadata)
                })?
            }
        };
        Some(AttrsList::new(
            &self.attrs_for(index.min(self.styles.len() - 1)),
        ))
    }

    /// Types text at the cursor, replacing any selection.
    pub fn type_text(&mut self, _font_system: &mut FontSystem, text: &str) {
        let text: String = text
            .chars()
            .filter(|&c| !c.is_control() || c == '\t' || c == '\n')
            .collect();
        if text.is_empty() {
            return;
        }
        // Typing over a selection deletes it, so it is a step of its own.
        let kind = if text.chars().count() == 1
            && !text.contains(char::is_whitespace)
            && self.selected().is_none()
        {
            EditKind::Typing
        } else {
            EditKind::Other
        };
        let attrs = self.typing_attrs();
        self.record(kind, |editor| {
            editor.insert_string(&text, attrs);
        });
    }

    /// Inserts pasted text in one step, replacing any selection.
    pub fn paste(&mut self, text: &str) {
        let text: String = text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .chars()
            .filter(|&c| !format::is_wire_char(c))
            .collect();
        let attrs = self.typing_attrs();
        self.record(EditKind::Other, |editor| {
            editor.insert_string(&text, attrs);
        });
    }

    /// Runs an editing action (Enter, Backspace, Delete, Tab).
    pub fn edit(&mut self, font_system: &mut FontSystem, action: Action) {
        // A style chosen for the next text survives a new line, like in a word processor.
        if action != Action::Enter {
            self.typing = None;
        }
        self.record(EditKind::Other, |editor| editor.action(font_system, action));
    }

    /// Deletes from the cursor to the next word boundary in the direction of `motion`.
    pub fn delete_word(&mut self, font_system: &mut FontSystem, motion: Motion) {
        self.typing = None;
        self.record(EditKind::Other, |editor| {
            if editor.selection() == Selection::None {
                editor.set_selection(Selection::Normal(editor.cursor()));
                editor.action(font_system, Action::Motion(motion));
            }
            editor.delete_selection();
        });
    }

    /// Moves the cursor. With `extend` the selection grows; without it any selection collapses.
    pub fn move_cursor(&mut self, font_system: &mut FontSystem, motion: Motion, extend: bool) {
        self.typing = None;
        let editor = &mut self.editor;
        if extend {
            if editor.selection() == Selection::None {
                editor.set_selection(Selection::Normal(editor.cursor()));
            }
            editor.action(font_system, Action::Motion(motion));
            return;
        }
        if let Some((start, end)) = editor.selection_bounds() {
            editor.set_selection(Selection::None);
            match motion {
                Motion::Left | Motion::Previous => {
                    editor.set_cursor(start);
                    return;
                }
                Motion::Right | Motion::Next => {
                    editor.set_cursor(end);
                    return;
                }
                _ => {}
            }
        }
        editor.set_selection(Selection::None);
        editor.action(font_system, Action::Motion(motion));
    }

    pub fn select_all(&mut self) {
        self.typing = None;
        let end = self.editor.with_buffer(|buffer| {
            let line = buffer.lines.len().saturating_sub(1);
            Cursor::new(line, buffer.lines.get(line).map_or(0, |l| l.text().len()))
        });
        self.editor
            .set_selection(Selection::Normal(Cursor::new(0, 0)));
        self.editor.set_cursor(end);
    }

    /// The selection, if it covers any text.
    fn selected(&self) -> Option<(Cursor, Cursor)> {
        self.editor.selection_bounds().filter(|(a, b)| a != b)
    }

    /// The style of each selected stretch of text, line breaks left out.
    fn selected_styles(&self, start: Cursor, end: Cursor) -> Vec<Style> {
        self.editor.with_buffer(|buffer| {
            let mut out = Vec::new();
            let lines = buffer.lines.iter().enumerate();
            for (i, line) in lines.take(end.line + 1).skip(start.line) {
                let from = if i == start.line { start.index } else { 0 };
                let to = if i == end.line {
                    end.index
                } else {
                    line.text().len()
                };
                if from >= to {
                    continue;
                }
                let mut at = from;
                for (range, index) in self.line_styles(line) {
                    let (a, b) = (range.start.max(from), range.end.min(to));
                    if a >= b {
                        continue;
                    }
                    if a > at {
                        out.push(Style::PLAIN);
                    }
                    out.push(self.styles[index]);
                    at = b;
                }
                if at < to {
                    out.push(Style::PLAIN);
                }
            }
            out
        })
    }

    /// The style at the cursor: what typing would give.
    fn cursor_style(&self) -> Style {
        if let Some(style) = self.typing {
            return style;
        }
        let cursor = self.editor.cursor();
        self.editor.with_buffer(|buffer| {
            let Some(line) = buffer.lines.get(cursor.line) else {
                return Style::PLAIN;
            };
            let index = line
                .attrs_list()
                .get_span(cursor.index.saturating_sub(1))
                .metadata;
            self.styles.get(index).copied().unwrap_or_default()
        })
    }

    /// What the toolbar shows: the toggles count as on only when they are for all of the selection,
    /// the rest comes from the start of the selection, or the cursor when nothing is selected.
    pub fn shown_style(&self) -> Style {
        let Some((start, end)) = self.selected() else {
            return self.cursor_style();
        };
        let styles = self.selected_styles(start, end);
        let mut style = styles.first().copied().unwrap_or_default();
        style.bold = !styles.is_empty() && styles.iter().all(|s| s.bold);
        style.italic = !styles.is_empty() && styles.iter().all(|s| s.italic);
        style.underline = !styles.is_empty() && styles.iter().all(|s| s.underline);
        style.strike = !styles.is_empty() && styles.iter().all(|s| s.strike);
        style
    }

    /// Formats the selection, or, with nothing selected, what is typed next. Returns whether
    /// the note changed.
    pub fn format(&mut self, format: Format) -> bool {
        let shown = self.shown_style();
        let on = match format {
            Format::Bold => !shown.bold,
            Format::Italic => !shown.italic,
            Format::Underline => !shown.underline,
            Format::Strike => !shown.strike,
            _ => true,
        };
        let Some((start, end)) = self.selected() else {
            self.typing = Some(format.apply(self.cursor_style(), on));
            return false;
        };
        let before = self.region(start.line, end.line + 1 - start.line);
        let lines_before = self.line_count();
        let lines: Vec<(usize, LineStyles)> = self.editor.with_buffer(|buffer| {
            (start.line..=end.line)
                .map(|i| (i, self.line_styles(&buffer.lines[i])))
                .collect()
        });
        let mut changed = Vec::new();
        for (i, styles) in lines {
            let len = self.editor.with_buffer(|b| b.lines[i].text().len());
            let from = if i == start.line { start.index } else { 0 };
            let to = if i == end.line { end.index } else { len };
            // Every boundary in the line, so each piece has one style before and after.
            let mut cuts = vec![0, from, to, len];
            for (r, _) in &styles {
                cuts.extend([r.start, r.end]);
            }
            cuts.sort_unstable();
            cuts.dedup();
            let mut new: LineStyles = Vec::new();
            for w in cuts.windows(2) {
                let (a, b) = (w[0], w[1]);
                let old = styles
                    .iter()
                    .find(|(r, _)| r.start <= a && b <= r.end)
                    .map_or(0, |(_, i)| *i);
                let index = if a >= from && b <= to {
                    let style = format.apply(self.styles[old], on);
                    intern(&mut self.styles, style)
                } else {
                    old
                };
                match new.last_mut() {
                    Some((r, last)) if *last == index && r.end == a => r.end = b,
                    _ if index == 0 => {}
                    _ => new.push((a..b, index)),
                }
            }
            if new != styles {
                changed.push((i, new));
            }
        }
        if changed.is_empty() {
            return false;
        }
        for (i, styles) in changed {
            let list = self.attrs_list(&styles);
            self.editor
                .with_buffer_mut(|b| b.lines[i].set_attrs_list(list));
        }
        self.undo.push(UndoEntry {
            change: Change::default(),
            kind: EditKind::Other,
            at: Instant::now(),
            before,
            end: self.editor.cursor(),
            lines_before,
            place: Place::Formatted(start, end),
        });
        self.redo.clear();
        self.revision += 1;
        true
    }

    /// The selected text; `None` when nothing is selected, so an empty selection never
    /// replaces what is on the clipboard.
    pub fn copy(&self) -> Option<String> {
        self.editor.copy_selection().filter(|t| !t.is_empty())
    }

    pub fn cut(&mut self) -> Option<String> {
        let text = self.copy()?;
        self.record(EditKind::Other, |editor| {
            editor.delete_selection();
        });
        Some(text)
    }

    /// The first and last line on screen, as last drawn.
    fn lines_shown(&self) -> Option<(usize, usize)> {
        self.editor.with_buffer(|b| {
            let mut runs = b.layout_runs().map(|run| run.line_i);
            let first = runs.next()?;
            Some((first, runs.last().unwrap_or(first)))
        })
    }

    /// After an undo or redo: puts the cursor at the change (or puts the note's other colour
    /// back) and makes the next redraw scroll to it if it is off screen. `shown` is what was on
    /// screen before it. The editor moves the cursor to a change it applies, but only scrolls
    /// after a move it was told about.
    fn go_to_change(&mut self, place: &mut Place, shown: Option<(usize, usize)>) {
        let cursor = match place {
            Place::Text => self.editor.cursor(),
            Place::Formatted(start, end) => {
                let (start, end) = (*start, *end);
                let on_screen = |line: usize| shown.is_some_and(|(a, b)| (a..=b).contains(&line));
                let around = shown.is_some_and(|(a, b)| start.line < a && end.line > b);
                let now = self.editor.cursor();
                // The cursor goes to the end that is on screen, if one is.
                let (anchor, cursor) =
                    if !on_screen(end.line) && (on_screen(start.line) || around && now == start) {
                        (end, start)
                    } else {
                        (start, end)
                    };
                if around && now != cursor {
                    // The change is all around what is on screen: stay there.
                    return;
                }
                self.editor.set_selection(Selection::Normal(anchor));
                if around {
                    return;
                }
                cursor
            }
            Place::Color(other) => {
                std::mem::swap(&mut self.color, other);
                return;
            }
        };
        self.editor
            .set_cursor(Cursor::new(cursor.line, cursor.index + 1));
        self.editor.set_cursor(cursor);
    }

    pub fn undo(&mut self) {
        let Some(mut entry) = self.undo.pop() else {
            return;
        };
        self.typing = None;
        // The touched lines as they are now, after the edit: as many as before it, plus the
        // lines it added (or minus those it joined).
        let count =
            (entry.before.lines.len() + self.line_count()).saturating_sub(entry.lines_before);
        let after = self.region(entry.before.first, count);
        let mut reverse = entry.change.clone();
        reverse.reverse();
        let shown = self.lines_shown();
        if !matches!(entry.place, Place::Color(_)) {
            self.editor.set_selection(Selection::None);
        }
        self.editor.apply_change(&reverse);
        self.restore(&entry.before);
        self.go_to_change(&mut entry.place, shown);
        self.redo.push(RedoEntry {
            change: entry.change,
            before: entry.before,
            after,
            lines_before: entry.lines_before,
            place: entry.place,
        });
        self.revision += 1;
    }

    pub fn redo(&mut self) {
        let Some(mut entry) = self.redo.pop() else {
            return;
        };
        self.typing = None;
        let shown = self.lines_shown();
        if !matches!(entry.place, Place::Color(_)) {
            self.editor.set_selection(Selection::None);
        }
        self.editor.apply_change(&entry.change);
        self.restore(&entry.after);
        self.go_to_change(&mut entry.place, shown);
        self.undo.push(UndoEntry {
            change: entry.change,
            kind: EditKind::Other,
            at: Instant::now(),
            before: entry.before,
            end: self.editor.cursor(),
            lines_before: entry.lines_before,
            place: entry.place,
        });
        self.revision += 1;
    }

    /// Mouse actions in text coordinates (click, double click, drag, scroll).
    pub fn pointer(&mut self, font_system: &mut FontSystem, action: Action) {
        if !matches!(action, Action::Scroll { .. }) {
            self.typing = None;
        }
        self.editor.action(font_system, action);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn font_system() -> FontSystem {
        crate::fonts::bundled()
    }

    /// An open note with the cursor at its end.
    fn note(fs: &mut FontSystem, text: &str) -> Note {
        let mut note = opened(fs, text);
        note.move_cursor(fs, Motion::BufferEnd, false);
        note
    }

    fn opened(fs: &mut FontSystem, text: &str) -> Note {
        let mut note = Note::new(fs, Metrics::new(16.0, 22.0), text);
        note.editor()
            .with_buffer_mut(|b| b.set_size(Some(300.0), Some(300.0)));
        note
    }

    #[test]
    fn a_long_note_opens_at_its_top() {
        let fs = &mut font_system();
        let text: Vec<String> = (0..80).map(|i| format!("line {i}")).collect();
        let mut n = opened(fs, &text.join("\n"));
        n.editor().shape_as_needed(fs, true);
        assert_eq!(n.lines_shown().map(|(first, _)| first), Some(0));
        let cursor = n.editor().cursor();
        assert_eq!((cursor.line, cursor.index), (0, 0));
    }

    #[test]
    fn a_note_changed_elsewhere_stays_where_it_was_read() {
        let fs = &mut font_system();
        let text: Vec<String> = (0..80).map(|i| format!("line {i}")).collect();
        let mut n = opened(fs, &text.join("\n"));
        n.editor().set_cursor(Cursor::new(40, 3));
        n.editor().shape_as_needed(fs, true);
        let shown = n.lines_shown();
        assert!(shown.is_some_and(|(first, _)| first > 20), "{shown:?}");
        let now = text.join("\n") + "\nand one more";
        let mut new = n.reopened(fs, Metrics::new(16.0, 22.0), &now);
        new.editor()
            .with_buffer_mut(|b| b.set_size(Some(300.0), Some(300.0)));
        new.editor().shape_as_needed(fs, false);
        assert_eq!(new.lines_shown(), shown);
        let cursor = new.editor().cursor();
        assert_eq!((cursor.line, cursor.index), (40, 3));
        // What is left may be shorter than where the cursor was, or cut a letter in two.
        for now in ["", "é", "ab\né"] {
            n.editor().set_cursor(Cursor::new(1, 1));
            let mut new = n.reopened(fs, Metrics::new(16.0, 22.0), now);
            new.type_text(fs, "x");
            assert_eq!(new.text().chars().count(), now.chars().count() + 1);
        }
    }

    fn type_str(note: &mut Note, fs: &mut FontSystem, s: &str) {
        for c in s.chars() {
            if c == '\n' {
                note.edit(fs, Action::Enter);
            } else {
                note.type_text(fs, &c.to_string());
            }
        }
    }

    #[test]
    fn typing_appends_at_the_end_of_an_opened_note() {
        let fs = &mut font_system();
        let mut n = note(fs, "hello");
        type_str(&mut n, fs, " world\nline two");
        assert_eq!(n.text(), "hello world\nline two");
        assert!(n.revision() > 0);
    }

    #[test]
    fn undo_takes_back_a_typed_word_at_once_and_redo_restores_it() {
        let fs = &mut font_system();
        let mut n = note(fs, "");
        type_str(&mut n, fs, "one two");
        n.undo();
        assert_eq!(n.text(), "one ");
        n.undo();
        assert_eq!(n.text(), "one");
        n.undo();
        assert_eq!(n.text(), "");
        n.redo();
        n.redo();
        assert_eq!(n.text(), "one ");
    }

    #[test]
    fn select_all_and_cut_empties_the_note_and_undo_brings_it_back() {
        let fs = &mut font_system();
        let mut n = note(fs, "a\nb\nc");
        n.select_all();
        assert_eq!(n.cut().as_deref(), Some("a\nb\nc"));
        assert_eq!(n.text(), "");
        n.undo();
        assert_eq!(n.text(), "a\nb\nc");
    }

    #[test]
    fn an_empty_selection_copies_and_cuts_nothing() {
        let fs = &mut font_system();
        let mut n = note(fs, "abc");
        n.move_cursor(fs, Motion::Left, true);
        n.move_cursor(fs, Motion::Right, true);
        let before = n.revision();
        assert_eq!(n.copy(), None);
        assert_eq!(n.cut(), None);
        assert_eq!(n.revision(), before);
        assert_eq!(n.text(), "abc");
    }

    #[test]
    fn paste_replaces_the_selection_and_normalises_line_endings() {
        let fs = &mut font_system();
        let mut n = note(fs, "old");
        n.select_all();
        n.paste("x\r\ny");
        assert_eq!(n.text(), "x\ny");
        n.undo();
        assert_eq!(n.text(), "old");
    }

    #[test]
    fn typing_over_a_selection_replaces_it() {
        let fs = &mut font_system();
        let mut n = note(fs, "replace me");
        n.select_all();
        n.type_text(fs, "k");
        assert_eq!(n.text(), "k");
    }

    #[test]
    fn backspace_and_word_delete() {
        let fs = &mut font_system();
        let mut n = note(fs, "keep these words");
        n.edit(fs, Action::Backspace);
        assert_eq!(n.text(), "keep these word");
        n.delete_word(fs, Motion::PreviousWord);
        assert_eq!(n.text(), "keep these ");
    }

    #[test]
    fn arrow_without_shift_collapses_a_selection_to_its_edge() {
        let fs = &mut font_system();
        let mut n = note(fs, "abc");
        n.select_all();
        n.move_cursor(fs, Motion::Left, false);
        n.type_text(fs, "X");
        assert_eq!(n.text(), "Xabc");
    }

    #[test]
    fn shift_arrows_select_text() {
        let fs = &mut font_system();
        let mut n = note(fs, "abc");
        n.move_cursor(fs, Motion::Left, true);
        n.move_cursor(fs, Motion::Left, true);
        assert_eq!(n.copy().as_deref(), Some("bc"));
    }

    #[test]
    fn crlf_files_keep_their_line_endings() {
        let fs = &mut font_system();
        let n = note(fs, "a\r\nb\r\n");
        assert_eq!(n.text(), "a\r\nb\r\n");
    }

    #[test]
    fn relayout_keeps_text_and_cursor() {
        let fs = &mut font_system();
        let mut n = note(fs, "abc");
        n.move_cursor(fs, Motion::Left, false);
        n.relayout(fs, Metrics::new(32.0, 44.0));
        n.type_text(fs, "X");
        assert_eq!(n.text(), "abXc");
    }

    fn select(n: &mut Note, fs: &mut FontSystem, from_end: usize, len: usize) {
        n.move_cursor(fs, Motion::BufferEnd, false);
        for _ in 0..from_end {
            n.move_cursor(fs, Motion::Left, false);
        }
        for _ in 0..len {
            n.move_cursor(fs, Motion::Left, true);
        }
    }

    #[test]
    fn bold_on_a_selection_is_saved_as_markdown() {
        let fs = &mut font_system();
        let mut n = note(fs, "make this bold");
        select(&mut n, fs, 0, 4);
        assert!(n.format(Format::Bold));
        assert_eq!(n.markdown(), "make this **bold**");
        assert!(n.shown_style().bold);
        // Again on the same selection turns it off.
        assert!(n.format(Format::Bold));
        assert_eq!(n.markdown(), "make this bold");
    }

    #[test]
    fn crossing_out_and_underlining_a_selection() {
        let fs = &mut font_system();
        let mut n = note(fs, "buy milk");
        select(&mut n, fs, 0, 4);
        assert!(n.format(Format::Strike));
        assert_eq!(n.markdown(), "buy ~~milk~~");
        assert!(n.shown_style().strike && !n.shown_style().underline);
        assert!(n.format(Format::Underline));
        assert_eq!(n.markdown(), "buy <u>~~milk~~</u>");
        assert!(n.format(Format::Strike));
        assert_eq!(n.markdown(), "buy <u>milk</u>");
        n.undo();
        assert_eq!(n.markdown(), "buy <u>~~milk~~</u>");
        n.undo();
        n.undo();
        assert_eq!(n.markdown(), "buy milk");
        assert_eq!(n.copy().as_deref(), Some("milk"));
        // With nothing selected it is for what is typed next, like bold.
        n.move_cursor(fs, Motion::BufferEnd, false);
        n.format(Format::Strike);
        type_str(&mut n, fs, "!");
        assert_eq!(n.markdown(), "buy milk~~!~~");
    }

    #[test]
    fn the_lines_are_drawn_through_and_under_the_text() {
        let fs = &mut font_system();
        let drawn = |fs: &mut FontSystem, text: &str| {
            let mut n = note(fs, text);
            n.editor().shape_as_needed(fs, true);
            // A line is the one thing drawn wide and flat.
            let mut lines = Vec::new();
            let c = Color::rgb(0, 0, 0);
            n.editor().draw(
                fs,
                &mut cosmic_text::SwashCache::new(),
                c,
                c,
                c,
                c,
                |_, y, w, h, _| {
                    if w > 10 && h <= 2 {
                        lines.push(y);
                    }
                },
            );
            lines
        };
        assert!(drawn(fs, "milk").is_empty());
        let (under, through) = (drawn(fs, "<u>milk</u>"), drawn(fs, "~~milk~~"));
        assert_eq!((under.len(), through.len()), (1, 1));
        assert!(through[0] < under[0]);
        assert_eq!(drawn(fs, "<u>~~milk~~</u>").len(), 2);
    }

    #[test]
    fn a_partly_bold_selection_becomes_all_bold() {
        let fs = &mut font_system();
        let mut n = note(fs, "ab **cd** ef");
        assert_eq!(n.text(), "ab cd ef");
        select(&mut n, fs, 0, 5);
        assert!(!n.shown_style().bold);
        n.format(Format::Bold);
        assert_eq!(n.markdown(), "ab **cd ef**");
    }

    #[test]
    fn with_nothing_selected_formatting_applies_to_what_is_typed_next() {
        let fs = &mut font_system();
        let mut n = note(fs, "word");
        assert!(!n.format(Format::Bold));
        // The word under the cursor is untouched, unlike KDE's widget.
        assert_eq!(n.markdown(), "word");
        assert!(n.shown_style().bold);
        type_str(&mut n, fs, " bold");
        n.format(Format::Bold);
        type_str(&mut n, fs, " plain");
        assert_eq!(n.markdown(), "word **bold** plain");
    }

    #[test]
    fn typed_text_continues_the_style_before_it() {
        let fs = &mut font_system();
        let mut n = note(fs, "*it*");
        type_str(&mut n, fs, "al\nnext");
        assert_eq!(n.markdown(), "*ital*\n*next*");
    }

    #[test]
    fn moving_the_cursor_drops_a_chosen_typing_style() {
        let fs = &mut font_system();
        let mut n = note(fs, "ab");
        n.format(Format::Italic);
        n.move_cursor(fs, Motion::Left, false);
        type_str(&mut n, fs, "x");
        assert_eq!(n.markdown(), "axb");
    }

    #[test]
    fn colour_size_and_highlight_round_trip_through_the_file() {
        let fs = &mut font_system();
        let mut n = note(fs, "red big marked");
        select(&mut n, fs, 11, 3);
        n.format(Format::Color(Some(0xc62828)));
        select(&mut n, fs, 7, 3);
        n.format(Format::Size(Some(26)));
        select(&mut n, fs, 0, 6);
        n.format(Format::Highlight(Some(format::DEFAULT_HIGHLIGHT)));
        n.set_color(Some(0xd3ecff));
        let md = n.markdown();
        assert_eq!(
            md,
            "---\ncolor: \"#d3ecff\"\n---\n<span style=\"color: #c62828\">red</span> \
             <span style=\"font-size: 26px\">big</span> ==marked=="
        );
        let reopened = note(fs, &md);
        assert_eq!(reopened.doc(), n.doc());
        assert_eq!(reopened.color(), Some(0xd3ecff));
    }

    #[test]
    fn undo_takes_back_formatting_and_redo_restores_it() {
        let fs = &mut font_system();
        let mut n = note(fs, "abc");
        select(&mut n, fs, 0, 2);
        n.format(Format::Bold);
        let bold = n.markdown();
        n.undo();
        assert_eq!(n.markdown(), "abc");
        n.redo();
        assert_eq!(n.markdown(), bold);
    }

    #[test]
    fn undoing_a_deletion_brings_back_its_formatting() {
        let fs = &mut font_system();
        let mut n = note(fs, "a **bold** word\n*two*");
        let md = n.markdown();
        n.select_all();
        n.cut();
        assert_eq!(n.markdown(), "");
        n.undo();
        assert_eq!(n.markdown(), md);
        n.redo();
        assert_eq!(n.markdown(), "");
    }

    #[test]
    fn formatting_counts_as_a_change_to_save() {
        let fs = &mut font_system();
        let mut n = note(fs, "abc");
        let before = n.revision();
        select(&mut n, fs, 0, 1);
        n.format(Format::Italic);
        assert!(n.revision() > before);
        let before = n.revision();
        n.set_color(Some(0xffd6e7));
        assert!(n.revision() > before);
    }

    #[test]
    fn relayout_keeps_formatting() {
        let fs = &mut font_system();
        let mut n = note(fs, "a **b** <span style=\"font-size: 20px\">c</span>");
        let md = n.markdown();
        n.relayout(fs, Metrics::new(32.0, 44.0));
        assert_eq!(n.markdown(), md);
    }

    #[test]
    fn undo_and_redo_of_line_joins_and_splits_keep_formatting() {
        let fs = &mut font_system();
        let start = "**one**\n*two* ==x==\nthree";
        let mut n = note(fs, start);
        // Join line 3 onto line 2 with Backspace, then line 2 onto line 1.
        n.editor().set_cursor(Cursor::new(2, 0));
        n.edit(fs, Action::Backspace);
        n.editor().set_cursor(Cursor::new(1, 0));
        n.edit(fs, Action::Backspace);
        let joined = n.markdown();
        assert_eq!(joined, "**one***two* ==x==three");
        // Split a formatted line with Enter in the middle of bold text.
        n.editor().set_cursor(Cursor::new(0, 2));
        n.edit(fs, Action::Enter);
        let split = n.markdown();
        assert_eq!(split, "**on**\n**e***two* ==x==three");
        n.undo();
        assert_eq!(n.markdown(), joined);
        n.undo();
        n.undo();
        assert_eq!(n.markdown(), start);
        n.redo();
        n.redo();
        assert_eq!(n.markdown(), joined);
        n.redo();
        assert_eq!(n.markdown(), split);
    }

    #[test]
    fn an_undo_step_keeps_only_the_lines_it_touched() {
        let fs = &mut font_system();
        let long: String = (0..2000).map(|i| format!("**line** {i}\n")).collect();
        let mut n = note(fs, &long);
        n.editor().set_cursor(Cursor::new(1000, 4));
        type_str(&mut n, fs, " a b");
        n.edit(fs, Action::Backspace);
        assert!(n.undo.iter().all(|e| e.before.lines.len() <= 3));
        let md = n.markdown();
        n.undo();
        n.redo();
        assert_eq!(n.markdown(), md);
        assert!(n.redo.is_empty());
        n.undo();
        assert!(n.redo.iter().all(|e| e.after.lines.len() <= 3));
    }

    #[test]
    fn typing_at_the_start_of_a_line_takes_the_style_after_it() {
        let fs = &mut font_system();
        let mut n = note(fs, "**bold** word");
        n.editor().set_cursor(Cursor::new(0, 0));
        assert!(n.shown_style().bold);
        type_str(&mut n, fs, "X");
        assert_eq!(n.markdown(), "**Xbold** word");
    }

    #[test]
    fn pasted_wire_characters_are_dropped() {
        let fs = &mut font_system();
        let mut n = note(fs, "");
        n.paste("a\u{1e}b\u{1f}c");
        assert_eq!(n.text(), "abc");
    }

    /// The first and last line on screen, after what a redraw does.
    fn shown_lines(n: &mut Note, fs: &mut FontSystem) -> (usize, usize) {
        n.editor().shape_as_needed(fs, true);
        n.editor().with_buffer(|b| {
            let lines: Vec<usize> = b.layout_runs().map(|r| r.line_i).collect();
            (lines[0], lines[lines.len() - 1])
        })
    }

    fn sixty_lines(fs: &mut FontSystem) -> Note {
        let lines: Vec<String> = (0..60).map(|i| format!("line {i}")).collect();
        note(fs, &lines.join("\n"))
    }

    #[test]
    fn undo_and_redo_scroll_to_the_change() {
        let fs = &mut font_system();
        let mut n = sixty_lines(fs);
        n.move_cursor(fs, Motion::BufferStart, false);
        type_str(&mut n, fs, "abc");
        n.move_cursor(fs, Motion::BufferEnd, false);
        assert_eq!(shown_lines(&mut n, fs).1, 59);
        n.undo();
        assert_eq!(shown_lines(&mut n, fs).0, 0);
        n.move_cursor(fs, Motion::BufferEnd, false);
        shown_lines(&mut n, fs);
        n.redo();
        assert_eq!(shown_lines(&mut n, fs).0, 0);
    }

    #[test]
    fn undo_and_redo_of_formatting_go_to_the_text_and_select_it() {
        let fs = &mut font_system();
        let mut n = sixty_lines(fs);
        n.editor().set_cursor(Cursor::new(30, 0));
        for _ in 0..4 {
            n.move_cursor(fs, Motion::Right, true);
        }
        n.format(Format::Bold);
        n.move_cursor(fs, Motion::BufferStart, false);
        assert_eq!(shown_lines(&mut n, fs).0, 0);
        n.undo();
        let (first, last) = shown_lines(&mut n, fs);
        assert!((first..=last).contains(&30), "shows {first} to {last}");
        assert_eq!(n.copy().as_deref(), Some("line"));
        assert!(!n.shown_style().bold);
        n.redo();
        assert_eq!(n.copy().as_deref(), Some("line"));
        assert!(n.shown_style().bold);
    }

    #[test]
    fn undo_does_not_scroll_when_the_change_is_on_screen() {
        let fs = &mut font_system();
        let mut n = sixty_lines(fs);
        n.editor().set_cursor(Cursor::new(30, 0));
        let before = shown_lines(&mut n, fs);
        n.editor().set_cursor(Cursor::new(25, 0));
        type_str(&mut n, fs, "abc");
        n.editor().set_cursor(Cursor::new(28, 0));
        assert_eq!(shown_lines(&mut n, fs), before);
        n.undo();
        assert_eq!(shown_lines(&mut n, fs), before);
    }

    // The system's fonts arrive just after the note opens, and are laid out with `relayout`.
    #[test]
    fn new_fonts_and_a_new_scale_keep_the_place_on_screen() {
        let fs = &mut font_system();
        let mut n = sixty_lines(fs);
        let opened = shown_lines(&mut n, fs);
        assert_eq!(opened.1, 59);
        n.relayout(fs, Metrics::new(16.0, 22.0));
        assert_eq!(shown_lines(&mut n, fs), opened);

        // Scrolled away from the cursor, the view stays too.
        n.editor().set_cursor(Cursor::new(0, 0));
        shown_lines(&mut n, fs);
        n.pointer(fs, Action::Scroll { pixels: 440.0 });
        let scrolled = shown_lines(&mut n, fs);
        assert_eq!(scrolled.0, 20);
        n.relayout(fs, Metrics::new(16.0, 22.0));
        assert_eq!(shown_lines(&mut n, fs), scrolled);
        n.relayout(fs, Metrics::new(32.0, 44.0));
        assert_eq!(shown_lines(&mut n, fs).0, 20);
    }

    #[test]
    fn undoing_formatting_taller_than_the_window_does_not_scroll() {
        for (from, to, down) in [(2, 55, 0.0), (0, 59, 0.0), (0, 59, 300.0), (2, 55, 5000.0)] {
            for backwards in [false, true] {
                let fs = &mut font_system();
                let mut n = sixty_lines(fs);
                let ends = [Cursor::new(from, 0), Cursor::new(to, 4)];
                n.editor()
                    .set_selection(Selection::Normal(ends[backwards as usize]));
                n.editor().set_cursor(ends[!backwards as usize]);
                shown_lines(&mut n, fs);
                n.pointer(fs, Action::Scroll { pixels: -5000.0 });
                n.pointer(fs, Action::Scroll { pixels: down });
                let top = shown_lines(&mut n, fs);
                n.format(Format::Bold);
                assert_eq!(shown_lines(&mut n, fs), top);
                n.undo();
                assert_eq!(shown_lines(&mut n, fs), top, "undo {from} {to} {down}");
                n.redo();
                assert_eq!(shown_lines(&mut n, fs), top, "redo {from} {to} {down}");
            }
        }
    }

    #[test]
    fn typing_in_two_places_is_two_steps() {
        let fs = &mut font_system();
        let mut n = sixty_lines(fs);
        n.editor().set_cursor(Cursor::new(5, 0));
        type_str(&mut n, fs, "abc");
        n.move_cursor(fs, Motion::Down, false);
        type_str(&mut n, fs, "def");
        n.undo();
        assert!(n.text().contains("abcline 5"));
        assert!(!n.text().contains("def"));
    }

    #[test]
    fn undoing_a_note_colour_keeps_the_selection() {
        let fs = &mut font_system();
        let mut n = note(fs, "hello world");
        select(&mut n, fs, 0, 4);
        let selected = n.copy();
        assert!(selected.is_some());
        n.set_color(Some(0xffd6e7));
        n.undo();
        assert_eq!(n.copy(), selected);
    }

    #[test]
    fn undo_takes_back_the_note_colour_and_not_the_text() {
        let fs = &mut font_system();
        let mut n = sixty_lines(fs);
        type_str(&mut n, fs, "abc");
        let md = n.markdown();
        n.move_cursor(fs, Motion::BufferStart, false);
        let place = shown_lines(&mut n, fs);
        n.set_color(Some(0xffd6e7));
        n.set_color(Some(0xffd6e7));
        let saved = n.revision();
        n.undo();
        assert_eq!((n.color(), n.markdown()), (None, md.clone()));
        assert!(n.revision() > saved, "the undo has to be saved too");
        assert_eq!(shown_lines(&mut n, fs), place);
        n.redo();
        assert_eq!(n.color(), Some(0xffd6e7));
        n.undo();
        n.undo();
        assert!(n.text().ends_with("line 59"));
    }
}
