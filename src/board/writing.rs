//! Writing on a note right on the board: how it begins and ends, new notes, what the pointer
//! does in the text, and that nothing written is ever lost. The text itself is in `writer`.

use super::*;
use crate::closing::CONFIRM_DELAY;
use crate::writer::{Wish, Writer};
use cosmic_text::Cursor as Place;

const SELECTED: Color = Color::rgba(0x3d, 0x7e, 0xe0, 0x55);

/// The fonts a note is laid out with: the system's once it needs them.
fn fonts<'a>(
    wide: &'a mut Option<Artist>,
    artists: &'a mut [Artist],
    writer: &Writer,
) -> &'a mut FontSystem {
    match wide {
        Some(wide) if writer.wide => &mut wide.fonts,
        _ => &mut artists[0].fonts,
    }
}

fn metrics(scale: f32) -> Metrics {
    let size = TEXT_SIZE * scale;
    Metrics::new(size, (size * LINE_HEIGHT).round())
}

/// Gives `note` the width and height it is seen with, and lays out what is in view.
fn lay(note: &mut Note, fonts: &mut FontSystem, cut: Cut) {
    let (width, height) = cut.text_room();
    note.editor().with_buffer_mut(|b| {
        b.set_size(Some(width), Some(height));
        b.shape_until_scroll(fonts, false);
    });
}

impl Artist {
    /// Draws the note that is written on, with its cursor, selection and tools. Also returns
    /// where the cursor is, from the picture's corner.
    fn draw_written(
        &mut self,
        card: &Card,
        writer: &mut Writer,
        cut: Cut,
        mut pixels: Vec<u32>,
    ) -> (Sheet, Option<Clip4>) {
        let color = writer.note.color().unwrap_or(toolbar::DEFAULT_NOTE);
        let paper = self.lay_paper(card, color, cut, &mut pixels);
        let mut canvas = Canvas::new(&mut pixels, cut.size.0 as u32, cut.size.1 as u32);
        let s = cut.scale;
        let fs = &mut self.fonts;
        let note = &mut writer.note;
        let (width, height) = cut.text_room();
        note.editor()
            .with_buffer_mut(|b| b.set_size(Some(width), Some(height)));
        note.editor().shape_as_needed(fs, true);

        let (left, top) = cut.text_at();
        let (left, top) = (left as i32, top as i32);
        let clip = Clip {
            x0: cut.margin,
            y0: cut.margin + (ink::STRIP * s) as i32,
            x1: cut.margin + cut.paper.0 - (4.0 * s) as i32,
            y1: cut.margin + cut.paper.1 - (5.0 * s) as i32,
        };
        let mut fill = |x: f32, y: f32, w: f32, h: f32, color: Color| {
            let (x0, x1) = (x.floor() as i32, (x + w).ceil() as i32);
            let wide = (x1 - x0).max(0) as u32;
            canvas.blend_rect(
                left + x0,
                top + y as i32,
                wide,
                h.ceil() as u32,
                color,
                clip,
            );
        };
        note.highlights(|x, y, w, h, color| fill(x, y, w, h, toolbar::rgb_color(color)));
        let selected = note.editor().selection_bounds();
        let place = note.editor().cursor_position();
        let mut missing = false;
        let mut caret = None;
        note.editor().with_buffer(|b| {
            for run in b.layout_runs() {
                if let Some((from, to)) = selected
                    && (from.line..=to.line).contains(&run.line_i)
                {
                    for (x, w) in run.highlight(from, to) {
                        fill(x, run.line_top, w, run.line_height, SELECTED);
                    }
                    if run.glyphs.is_empty() && run.line_i < to.line {
                        // An empty line that is selected shows that too.
                        fill(0.0, run.line_top, 5.0 * s, run.line_height, SELECTED);
                    }
                }
                if let Some((x, y)) = place
                    && y == run.line_top as i32
                {
                    caret = Some((x, y, run.line_height.ceil() as i32));
                }
                missing |= run
                    .glyphs
                    .iter()
                    .any(|g| g.glyph_id == 0 && !run.text[g.start..g.end].is_ascii());
            }
        });
        let ink = toolbar::rgb_color(toolbar::DEFAULT_TEXT);
        let swash = &mut self.swash;
        note.editor()
            .with_buffer(|b| canvas.print(b, fs, swash, ink, (left, top), clip));
        let caret = caret.map(|(x, y, high)| {
            let wide = (1.7 * s).round().max(1.0) as i32;
            let (x, y) = (left + x - wide / 2, top + y);
            // What is selected shows where writing goes on.
            if selected.is_none_or(|(from, to)| from == to) {
                canvas.blend_rect(x, y, wide as u32, high as u32, ink, clip);
            }
            (x, y, x + wide, y + high)
        });

        let tools = writer.has_tools(cut.paper.0);
        self.finish_paper(card, cut, &paper, &mut canvas, !tools);
        if tools {
            let (fs, swash) = (&mut self.fonts, &mut self.swash);
            let corner = (cut.margin * cut.size.0 + cut.margin) as usize;
            let mut canvas = Canvas {
                pixels: &mut pixels[corner..],
                width: cut.paper.0 as u32,
                height: cut.paper.1 as u32,
                stride: cut.size.0 as u32,
            };
            let (style, color) = (writer.note.shown_style(), writer.note.color());
            let (hover, popup) = (writer.hover, writer.popup);
            let toolbar = &mut writer.toolbar;
            let ink = toolbar::rgb_color(INK);
            toolbar.draw(&mut canvas, fs, swash, style, color, hover, popup, ink);
            if let Some(tool) = popup {
                toolbar.draw_popup(&mut canvas, fs, swash, tool, style, color, hover);
            }
        }
        let sheet = Sheet {
            pixels,
            cut,
            // All of the text is laid out as needed.
            excerpt: usize::MAX,
            short: false,
            serial: 0,
            missing_glyphs: missing,
            wide: writer.wide,
            note: None,
            from: 0,
            marked: String::new(),
            rings: Vec::new(),
        };
        (sheet, caret)
    }
}

impl Board {
    /// Has `wake` called when the save thread has news, for `tend` to hear.
    pub fn wake_with(&self, wake: impl Fn() + Send + 'static) {
        *locked(&self.wake) = Some(Box::new(wake));
    }

    /// Whether someone is writing on a note.
    pub fn writes(&self) -> bool {
        self.writer.is_some()
    }

    pub(super) fn is_written(&self, name: &str) -> bool {
        self.unsaved().any(|w| w.name == name)
    }

    /// The note that is written on, and those that wait to be saved.
    fn unsaved(&self) -> impl Iterator<Item = &Writer> {
        self.writer.iter().chain(&self.waiting)
    }

    /// The text of `card` as it is now.
    pub(super) fn text_of(&self, card: &Card) -> String {
        match self.unsaved().find(|w| w.name == card.name) {
            Some(writer) => writer.note.doc().text,
            None => card.doc.text.clone(),
        }
    }

    /// The place of the note that is written on.
    pub(super) fn written(&self) -> Option<usize> {
        self.place_of(&self.writer.as_ref()?.name)
    }

    /// The chalk box stays around the note that is written on.
    pub(super) fn stay_current(&mut self) {
        if self.writer.is_some() {
            self.current = self.written();
        }
    }

    /// Begins to write on the note in `slot`, with the cursor where it was clicked.
    pub(super) fn write_on(&mut self, slot: usize, at: Option<(f32, f32)>, now: Instant) {
        let name = self.card(slot).name.clone();
        if self.writer.as_ref().is_some_and(|w| w.name == name) {
            return;
        }
        self.stop_writing(now);
        let Some(slot) = self.place_of(&name) else {
            return;
        };
        let i = self.order[slot];
        let (cut, corner) = (self.cut(slot), self.corner(slot));
        let at = at.map(|at| {
            let (left, top) = cut.text_at();
            (at.0 - corner.0 as f32 - left, at.1 - corner.1 as f32 - top)
        });
        // The first line that is seen: with a search it may be far down.
        let sheet = self.views[i].sheet.as_mut();
        let from = sheet.as_ref().map_or(0, |sheet| sheet.from);
        let text = &self.shelf.cards[i].doc.text;
        let seen = text.get(..from).unwrap_or_default();
        let line = seen.matches('\n').count();
        let before = seen.len() - seen.rfind('\n').map_or(0, |n| n + 1);
        // What was clicked is found in the text as it was seen.
        let note = sheet.and_then(|sheet| sheet.note.as_mut());
        let clicked = at.zip(note).and_then(|((x, y), note)| {
            let mut cursor = note.editor().with_buffer(|b| b.hit(x, y))?;
            if cursor.line == 0 {
                cursor.index += before;
            }
            cursor.line += line;
            Some(cursor)
        });

        let writer = match self.waiting.iter().position(|w| w.name == name) {
            Some(n) => Ok(self.waiting.remove(n)),
            None => {
                let path = self.shelf.cards[i].path.clone();
                storage::load(&path).map(|(text, expect)| {
                    self.saver.track(path.clone(), expect);
                    let fonts = &mut self.artists[0].fonts;
                    let note = Note::new(fonts, metrics(self.scale), &text);
                    Writer::new(name, path, note, fonts, self.scale)
                })
            }
        };
        let mut writer = match writer {
            Ok(writer) => writer,
            Err(err) => {
                eprintln!("could not open a note: {err}");
                return self.say("Couldn't open the note", now);
            }
        };
        writer.stale = true;
        let fonts = fonts(&mut self.wide, &mut self.artists, &writer);
        if line > 0 {
            writer.show_from(line);
        }
        lay(&mut writer.note, fonts, cut);
        match (at, clicked) {
            (Some(at), Some(cursor)) => writer.begin_at(cursor, at, now),
            _ => writer.begin(Place::new(line, before)),
        }
        self.writer = Some(writer);
        self.message = None;
        self.current = Some(slot);
        self.to_caret = true;
        if at.is_none() {
            self.show(slot);
        }
    }

    /// Ends writing. The text is saved; a note without any is not kept.
    pub(super) fn stop_writing(&mut self, now: Instant) {
        self.hear_saves(now);
        let Some(mut writer) = self.writer.take() else {
            return;
        };
        (self.notice, self.caret, self.to_caret) = (None, None, false);
        (writer.popup, writer.hover) = (None, None);
        (writer.selecting, writer.cutting) = (false, false);
        writer.save(&self.saver);
        let empty = writer.is_empty();
        if let Some(slot) = self.place_of(&writer.name) {
            let i = self.order[slot];
            self.views[i].sheet = None;
            if empty {
                let before = self.spread(now);
                self.shelf.cards.remove(i);
                self.views.remove(i);
                self.current = None;
                if !writer.path.exists() && self.puts.remove(&writer.name).is_some() {
                    self.keep_puts();
                }
                self.arrange();
                self.scroll_by(0.0, true);
                self.slide_from(&before, now);
            } else {
                self.shelf.cards[i].rewrite(writer.note.doc());
            }
        }
        if !writer.is_saved() {
            self.waiting.push(writer);
        }
        if self.searching() {
            let current = self.current_name();
            self.find(now);
            self.current = current.and_then(|name| self.place_of(&name));
        }
    }

    /// Puts up a new note with `text` and writes on it: at `at` on the wall, or in front.
    pub(super) fn new_note(&mut self, text: &str, at: Option<(f32, f32)>, now: Instant) {
        self.stop_writing(now);
        if self.fallen_view {
            self.show_fallen(false, now);
        }
        let before = self.spread(now);
        self.query.clear();
        self.message = None;
        let taken = |path: &Path| self.shelf.cards.iter().any(|c| c.path == path);
        let path = storage::unused_note_path(&self.dir, taken);
        let card = Card::new(&self.dir, path.clone(), SystemTime::now(), "");
        let name = card.name.clone();
        if let Some(at) = at {
            let place = self.place_for_new(at);
            self.puts.insert(name.clone(), place);
            self.keep_puts();
        }
        let first = self.shelf.cards.iter().position(|other| {
            // In front of the notes, behind the pinned ones.
            shelf::by_place(&card, other).is_lt()
        });
        let first = first.unwrap_or(self.shelf.cards.len());
        self.shelf.cards.insert(first, card);
        let view = View {
            lit: true,
            from: LIT,
            stuck: (!self.calm).then_some(now),
            ..View::default()
        };
        self.views.insert(first, view);
        self.current = None;
        self.order.clear();
        self.find(now);
        self.scroll_by(0.0, true);
        self.slide_from(&before, now);
        self.hover = None;

        self.saver.track(path.clone(), Expect::Missing);
        let fonts = &mut self.artists[0].fonts;
        let note = Note::new(fonts, metrics(self.scale), "");
        let mut writer = Writer::new(name.clone(), path, note, fonts, self.scale);
        if !text.is_empty() {
            writer.change(now, |note| note.type_text(fonts, text));
        }
        self.writer = Some(writer);
        self.stay_current();
        self.to_caret = true;
        if let Some(slot) = self.current {
            self.show(slot);
        }
    }

    /// Where a new note goes that was asked for at `at`: its upper part under the pointer.
    fn place_for_new(&self, at: (f32, f32)) -> Put {
        let p = &self.places;
        let around = p.pitch - p.card;
        let (w, h) = (p.card + around, p.card + around);
        let x = at.0 as i32 - p.left - w / 2;
        let y = at.1 as i32 - p.wall.1 + self.scroll.round() as i32 - h / 4;
        self.put_of(Rect {
            x: x.clamp(0, (self.room(p.w) - w).max(0)),
            y: y.max(0),
            w,
            h,
        })
    }

    /// A click on the bare board ends writing; two put up a new note there.
    pub(super) fn click_wall(&mut self, at: (f32, f32), now: Instant) {
        let last = self.wall_click.replace((now, at));
        let twice = last.is_some_and(|(then, p)| {
            let far = (p.0 - at.0).abs().max((p.1 - at.1).abs());
            now.saturating_duration_since(then) < DOUBLE.0 && far < DOUBLE.1 * self.scale
        });
        if twice && !self.fallen_view {
            self.wall_click = None;
            self.new_note("", Some(at), now);
        } else {
            self.stop_writing(now);
        }
    }

    /// Gives `key` to the note that is written on. `None` if it isn't for that.
    pub(super) fn write_key(
        &mut self,
        key: &Press,
        mods: Mods,
        now: Instant,
    ) -> Option<Option<Ask>> {
        let writer = self.writer.as_mut()?;
        let fonts = fonts(&mut self.wide, &mut self.artists, writer);
        let wish = writer.key(fonts, key, mods, now);
        self.to_caret = true;
        Some(match wish {
            Wish::None => None,
            Wish::Copy(text) => {
                // Only for whole notes the note itself says so.
                self.copied = None;
                Some(Ask::Copy(text))
            }
            Wish::Paste => Some(Ask::Paste),
            Wish::Done => {
                self.stop_writing(now);
                None
            }
            Wish::Pass => {
                self.stay_current();
                return None;
            }
        })
    }

    /// Whether holding the key down does it again and again: typing and moving do. The others
    /// would act on one note after another.
    pub fn repeats(&self, press: &Press) -> bool {
        match press {
            Press::Escape | Press::Copy | Press::Cut | Press::Pin | Press::New | Press::Close => {
                false
            }
            Press::Bold | Press::Italic | Press::Underline | Press::Strike => false,
            Press::Enter | Press::Delete | Press::Paste | Press::Undo => self.writes(),
            _ => true,
        }
    }

    /// `at` from the corner of the paper that is written on, and how wide that is.
    fn on_written(&self, at: (f32, f32)) -> Option<(usize, (f32, f32), Cut)> {
        let slot = self.written()?;
        let (cut, corner) = (self.cut(slot), self.corner(slot));
        let from = |v: f32, corner: i32| v - (corner + cut.margin) as f32;
        Some((slot, (from(at.0, corner.0), from(at.1, corner.1)), cut))
    }

    /// Whether `at` is on the text that is written on: not on its strip, buttons or edges.
    fn on_text(&self, at: (f32, f32)) -> bool {
        let Some((slot, (_, y), _)) = self.on_written(at) else {
            return false;
        };
        let whole = |grip: Option<(usize, Grip)>| {
            grip.is_none_or(|(s, grip)| s == slot && grip == Grip::WHOLE)
        };
        y >= ink::STRIP * self.scale && self.spot(at) == Spot::Note(slot) && whole(self.grip(at))
    }

    /// The button went down at `at`. Whether the note that is written on took that.
    pub(super) fn press_written(&mut self, at: (f32, f32), now: Instant) -> bool {
        let Some((_, on_paper, cut)) = self.on_written(at) else {
            return false;
        };
        let seen = self.places.wall.1 as f32 <= at.1 && at.1 < self.places.wall.3 as f32;
        let on_text = self.on_text(at);
        let Some(writer) = self.writer.as_mut().filter(|_| seen) else {
            return false;
        };
        if writer.press_tools(on_paper, cut.paper.0, now) {
            return true;
        }
        if !on_text {
            return false;
        }
        let fonts = fonts(&mut self.wide, &mut self.artists, writer);
        writer.press_text(fonts, in_text(on_paper, cut), now);
        true
    }

    /// The pointer moved to `at`. Whether that was for the note that is written on alone.
    pub(super) fn point_written(&mut self, at: Option<(f32, f32)>, now: Instant) -> bool {
        let place = at.and_then(|at| self.on_written(at));
        let Some(writer) = &mut self.writer else {
            return false;
        };
        let Some((slot, on_paper, cut)) = place else {
            writer.point(None, 0);
            return false;
        };
        if self.taken {
            if writer.selecting {
                let fonts = fonts(&mut self.wide, &mut self.artists, writer);
                let to = in_text(on_paper, cut);
                // Past the end of what is seen there may be more.
                let past = to.1.min(0.0) + (to.1 - cut.text_room().1).max(0.0);
                if past != 0.0 {
                    let line = TEXT_SIZE * LINE_HEIGHT * cut.scale;
                    writer.scroll(fonts, past.clamp(-line, line));
                }
                writer.drag_text(fonts, to, now);
            }
            return true;
        }
        let on_tool = writer.point(Some(on_paper), cut.paper.0);
        if on_tool {
            self.hover = Some(Spot::Note(slot));
        }
        on_tool
    }

    /// What the pointer looks like over the note that is written on.
    pub(super) fn text_cursor(&self, at: (f32, f32)) -> Option<Cursor> {
        let writer = self.writer.as_ref()?;
        if writer.selecting {
            return Some(Cursor::Text);
        }
        if writer.hover.is_some() {
            return Some(Cursor::Hand);
        }
        self.on_text(at).then_some(Cursor::Text)
    }

    /// Where the tools on the strip of the note in `slot` end, from the paper's left edge.
    pub(super) fn tools_end(&self, slot: usize) -> i32 {
        let writer = self.writer.as_ref();
        let writer = writer.filter(|w| w.name == self.card(slot).name);
        writer
            .filter(|w| w.has_tools(self.cut(slot).paper.0))
            .map_or(0, Writer::tools_width)
    }

    /// Turns the wheel by `pixels`: over the note that is written on its text scrolls, as long
    /// as there is more of it.
    pub fn wheel(&mut self, pixels: f32, glide: bool) {
        if self.pointer.is_some_and(|at| self.on_text(at))
            && let Some(writer) = &mut self.writer
            && writer.scroll(fonts(&mut self.wide, &mut self.artists, writer), pixels)
        {
            return;
        }
        self.scroll_by(pixels, glide);
    }

    /// Draws the note that is written on, if it looks different now.
    pub(super) fn draw_writer(&mut self) {
        let Some(slot) = self.written() else { return };
        let Some(mut writer) = self.writer.take() else {
            return;
        };
        let (i, cut) = (self.order[slot], self.cut(slot));
        let (y, wall) = (self.corner(slot).1, self.places.wall);
        let view = &mut self.views[i];
        let good = |s: &Sheet| s.cut == cut && s.note.is_none();
        let seen = y + cut.size.1 > wall.1 && y < wall.3;
        if (seen || self.to_caret) && (writer.stale || !view.sheet.as_ref().is_some_and(good)) {
            let card = &self.shelf.cards[i];
            let mut pixels = view.sheet.take().map(|s| s.pixels).unwrap_or_default();
            let (mut sheet, caret) = loop {
                let artist = match &mut self.wide {
                    Some(wide) if writer.wide => wide,
                    _ => &mut self.artists[0],
                };
                let (sheet, caret) = artist.draw_written(card, &mut writer, cut, pixels);
                let Some(wide) = self.wide.as_mut().filter(|_| sheet.missing_glyphs) else {
                    break (sheet, caret);
                };
                if writer.wide {
                    break (sheet, caret);
                }
                // A character only the system's fonts have.
                writer.wide = true;
                writer.rescale(&mut wide.fonts, self.scale);
                let metrics = metrics(self.scale);
                writer.note.relayout(&mut wide.fonts, metrics);
                pixels = sheet.pixels;
            };
            self.missing_glyphs |= std::mem::take(&mut sheet.missing_glyphs);
            self.serial += 1;
            sheet.serial = self.serial;
            view.sheet = Some(sheet);
            writer.stale = false;
            self.caret = caret;
        }
        self.writer = Some(writer);
        if std::mem::take(&mut self.to_caret)
            && let Some((_, top, _, bottom)) = self.caret
        {
            // A note can be higher than the board.
            let y = self.corner(slot).1 + (self.scroll - self.scroll_to).round() as i32;
            let near = self.px(12.0);
            let (above, below) = (wall.1 + near - y - top, y + bottom + near - wall.3);
            if above > 0 {
                self.scroll_by(-above as f32, true);
            } else if below > 0 {
                self.scroll_by(below as f32, true);
            }
        }
    }

    /// Where on the board someone writes, in pixels.
    pub fn writing_at(&self) -> Option<(i32, i32)> {
        let (corner, caret) = (self.corner(self.written()?), self.caret?);
        Some((corner.0 + caret.0, corner.1 + caret.1))
    }

    /// Lays the text out for another scale.
    pub(super) fn rescale_writers(&mut self) {
        let metrics = metrics(self.scale);
        for writer in self.writer.iter_mut().chain(&mut self.waiting) {
            let fonts = fonts(&mut self.wide, &mut self.artists, writer);
            writer.rescale(fonts, self.scale);
            writer.note.relayout(fonts, metrics);
        }
    }

    /// Puts what is written into a shelf that was read from the files again.
    pub(super) fn keep_written(&mut self, shelf: &mut Shelf) {
        self.reread_writer();
        if self.fallen_view {
            return;
        }
        for writer in self.unsaved() {
            let old = self.shelf.cards.iter().find(|c| c.name == writer.name);
            let there = shelf.cards.iter_mut().find(|c| c.name == writer.name);
            match (there, old) {
                (Some(card), old) => {
                    // It stays where it is while someone writes on it.
                    card.modified = old.map_or(card.modified, |old| old.modified);
                    card.rewrite(writer.note.doc());
                }
                (None, Some(old)) => {
                    let mut card = old.clone();
                    card.rewrite(writer.note.doc());
                    shelf.cards.push(card);
                }
                (None, None) => {
                    let now = SystemTime::now();
                    let mut card = Card::new(&self.dir, writer.path.clone(), now, "");
                    card.rewrite(writer.note.doc());
                    shelf.cards.push(card);
                }
            }
        }
        shelf.sort();
    }

    /// Takes over what was changed in the file of the note that is written on, if nothing was
    /// written here since. Otherwise saving keeps both.
    fn reread_writer(&mut self) {
        let Some(writer) = self.writer.as_mut().filter(|w| w.is_saved()) else {
            return;
        };
        if !writer.path.exists() {
            return;
        }
        let Ok((text, expect)) = storage::load(&writer.path) else {
            return;
        };
        if text == writer.note.markdown() {
            return;
        }
        let fonts = fonts(&mut self.wide, &mut self.artists, writer);
        let note = writer.note.reopened(fonts, metrics(self.scale), &text);
        self.saver.track(writer.path.clone(), expect);
        writer.replace(note);
    }

    /// Hears what the save thread did, and saves what is due. Not part of drawing: a screen that
    /// is locked gets no frames.
    pub fn tend(&mut self, now: Instant) {
        self.hear_saves(now);
        for writer in self.writer.iter_mut().chain(&mut self.waiting) {
            if writer.due().is_some_and(|at| at <= now) {
                writer.save(&self.saver);
            }
        }
    }

    /// When `tend` has something to save.
    pub fn next_save(&self) -> Option<Instant> {
        self.unsaved().filter_map(Writer::due).min()
    }

    /// Whether a note went to another file, because its own was changed elsewhere too.
    fn hear_saves(&mut self, now: Instant) -> bool {
        let mut moved = false;
        let results = std::mem::take(&mut *locked(&self.saves));
        for result in results {
            let mut writers = self.writer.iter_mut().chain(&mut self.waiting);
            let Some(writer) = writers.find(|w| w.saves_to(&result.path)) else {
                continue;
            };
            writer.heard(&result, now);
            let Some(copy) = result.conflict_copy else {
                continue;
            };
            moved = true;
            let card = Card::new(&self.dir, copy.clone(), SystemTime::now(), "");
            let old = writer.follow(copy.clone(), card.name.clone());
            // The note that is seen is the copy from now on. The other one is found again below.
            if let Some(put) = self.puts.remove(&old) {
                self.puts.insert(card.name.clone(), put);
                self.keep_puts();
            }
            if let Some(there) = self.shelf.cards.iter_mut().find(|c| c.name == old) {
                (there.name, there.path) = (card.name, copy);
            }
        }
        if moved {
            let before = self.spread(now);
            self.reload(now);
            self.slide_from(&before, now);
            self.notice = Some("Changed elsewhere too: both are kept".to_string());
        }
        self.waiting.retain(|w| !w.is_saved());
        if self.unsaved().all(|w| w.error.is_none()) {
            self.refused = None;
        }
        moved
    }

    /// What has to be known about saving, for as long as it is so.
    pub(super) fn trouble(&self) -> Option<String> {
        let Some(err) = self.unsaved().find_map(|w| w.error.as_deref()) else {
            return self.notice.clone();
        };
        // Without the number the system adds.
        let err = err.split(" (os error").next().unwrap_or(err);
        Some(if self.refused.is_some() {
            format!("Not saved: {err}. Close again to drop it")
        } else {
            format!("Not saved: {err}")
        })
    }

    /// Waits until everything written is saved, or was tried. Whether a note went elsewhere.
    fn save_all(&mut self, now: Instant) -> bool {
        for writer in self.writer.iter_mut().chain(&mut self.waiting) {
            writer.save(&self.saver);
        }
        let flushed = self.saver.flush_all();
        if let Some((_, err)) = flushed
            .failures
            .iter()
            .find(|(p, _)| p.as_os_str().is_empty())
        {
            // The save thread is gone.
            for writer in self.waiting.iter_mut() {
                writer.error = Some(err.clone());
            }
        }
        self.hear_saves(now)
    }

    /// Ends writing in the note in `slot` and waits until it is saved, before something else is
    /// done with its file. Its place after that; `None` if it can't be done.
    pub(super) fn settled(&mut self, slot: usize, now: Instant) -> Option<usize> {
        let name = self.card(slot).name.clone();
        if !self.is_written(&name) {
            return Some(slot);
        }
        if self.writer.as_ref().is_some_and(|w| w.name == name) {
            self.stop_writing(now);
        }
        let moved = !self.waiting.is_empty() && self.save_all(now);
        if self.waiting.iter().any(|w| w.name == name) || moved {
            return None;
        }
        self.place_of(&name)
    }

    /// Opens the note in `slot` in a window of its own.
    pub(super) fn pop_out(&mut self, slot: usize, now: Instant) -> Option<Ask> {
        if self.fallen_view {
            return self.open(slot, None, now);
        }
        if self.writer.as_ref().is_some_and(|w| w.is_empty()) && self.written() == Some(slot) {
            self.say("Write something first", now);
            return None;
        }
        let slot = self.settled(slot, now)?;
        let path = self.card(slot).path.clone();
        if path.is_file() {
            return Some(Ask::Open(path));
        }
        self.reload(now);
        self.say("That note is gone", now);
        None
    }

    /// Saves everything before the board goes. If something can't be saved the board has to
    /// stay, and shows that note and why; only closing it again after that drops the text.
    pub fn finish(&mut self, now: Instant) -> bool {
        self.stop_writing(now);
        if self.waiting.is_empty() {
            return true;
        }
        self.save_all(now);
        let Some(name) = self.waiting.last().map(|w| w.name.clone()) else {
            return true;
        };
        let warned = |at: Instant| now.saturating_duration_since(at) >= CONFIRM_DELAY;
        if self.refused.is_some_and(warned) {
            for writer in self.waiting.drain(..) {
                self.saver.forget(writer.path);
            }
            return true;
        }
        self.refused.get_or_insert(now);
        if self.fallen_view {
            self.show_fallen(false, now);
        }
        if let Some(slot) = self.place_of(&name) {
            self.write_on(slot, None, now);
        }
        false
    }
}

/// A place on the paper from where its text begins.
fn in_text(on_paper: (f32, f32), cut: Cut) -> (f32, f32) {
    let ((left, top), margin) = (cut.text_at(), cut.margin as f32);
    (on_paper.0 + margin - left, on_paper.1 + margin - top)
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;
    use std::fs;

    fn middle(c: Clip4) -> (f32, f32) {
        ((c.0 + c.2) as f32 / 2.0, (c.1 + c.3) as f32 / 2.0)
    }

    impl Desk {
        fn read(&self, name: &str) -> String {
            fs::read_to_string(self.dir.join(name)).unwrap_or_default()
        }

        /// The place of the text `line` lines down in the note `name`, `x` pixels in.
        fn line(&mut self, name: &str, line: i32, x: i32) -> (f32, f32) {
            let slot = self.board.place_of(name).unwrap();
            self.board.show(slot);
            self.board.scroll = self.board.scroll_to;
            let (corner, cut) = (self.board.corner(slot), self.board.cut(slot));
            let (left, top) = cut.text_at();
            let y = top + (line as f32 + 0.5) * TEXT_SIZE * LINE_HEIGHT * cut.scale;
            (corner.0 as f32 + left + x as f32, corner.1 as f32 + y)
        }

        fn write(&mut self, t: &str) {
            self.board.stroke(text(t), Mods::default(), self.now);
        }

        fn press_with(&mut self, key: Press, mods: Mods) -> Option<Ask> {
            self.board.stroke(key, mods, self.now)
        }

        /// The files of the notes there are.
        fn files(&self) -> usize {
            storage::list_notes(&self.dir).len()
        }

        fn written(&self) -> String {
            self.board.writer.as_ref().unwrap().note.text()
        }
    }

    const SHIFT: Mods = Mods {
        shift: true,
        command: false,
        word: false,
    };

    #[test]
    fn a_click_writes_right_there_and_keeps_the_formatting() {
        let mut desk = desk("write-click");
        // After "- eggs" in the groceries.
        let at = desk.line("c.md", 1, 200);
        assert_eq!(desk.click(at), None);
        desk.draw(1);
        desk.write(" x6");
        desk.press(Press::Enter);
        desk.write("- milk");
        desk.draw(1);
        assert_eq!(
            desk.written(),
            "Groceries\n- eggs x6\n- milk\n- lemons\n- good bread\n"
        );
        assert_eq!(desk.press(Press::Escape), None, "stays open");
        assert!(!desk.board.writes());
        assert!(desk.board.finish(desk.now));
        let file = desk.read("c.md");
        assert!(
            file.starts_with("---\ncolor: \"#ffd6e7\"\n---\n<span"),
            "{file}"
        );
        assert!(file.contains("**Groceries**"), "{file}");
        assert!(file.contains("- eggs x6\n- milk\n"), "{file}");
        // It is found by its new words at once, and is still where it was.
        for c in ["m", "i", "l", "k"] {
            desk.press(text(c));
        }
        assert_eq!(desk.board.found(), 1);
        assert_eq!(desk.board.current_name().as_deref(), Some("c.md"));
    }

    #[test]
    fn every_way_to_a_new_note_ends_in_one_that_is_written_on() {
        let mut desk = desk("write-new");
        let plus = middle(desk.board.plus_place());
        assert_eq!(desk.board.spot(plus), Spot::New);
        desk.click(plus);
        assert!(desk.board.writes());
        assert_eq!(desk.board.shelf.cards.len(), 13);
        assert_eq!(desk.files(), 11, "no file before there is text");
        desk.draw(1);
        // Nothing written: nothing left.
        desk.press(Press::Escape);
        assert_eq!(desk.board.shelf.cards.len(), 12);
        assert_eq!(desk.files(), 11);

        desk.press(Press::New);
        desk.write("from the keyboard");
        // Another one right away.
        desk.press(Press::New);
        desk.write("and one more");
        assert!(desk.board.finish(desk.now));
        assert_eq!(desk.files(), 13);
        assert_eq!(desk.board.shelf.cards.len(), 14);

        // What isn't found becomes a note.
        desk.press(text("buy a tent"));
        desk.press(Press::Enter);
        assert_eq!(desk.board.query, "");
        desk.write("!");
        assert_eq!(desk.written(), "buy a tent!");
        assert!(desk.board.finish(desk.now));
        assert_eq!(desk.files(), 14);
        desk.board.reload(desk.now);
        assert_eq!(desk.board.shelf.cards.len(), 15);
    }

    #[test]
    fn two_clicks_on_the_wall_put_a_note_there() {
        let mut desk = Desk::new("write-wall", &NOTES[..2], SIZE, 1.0);
        desk.draw(0);
        let at = (800.0, 200.0);
        assert_eq!(desk.board.spot(at), Spot::Wall);
        desk.click(at);
        assert!(!desk.board.writes(), "one click does nothing");
        desk.wait(100);
        desk.click(at);
        assert!(desk.board.writes());
        let name = desk.board.writer.as_ref().unwrap().name.clone();
        let slot = desk.board.place_of(&name).unwrap();
        let (x, y) = desk.board.corner(slot);
        let Rect { w, h, .. } = desk.board.hung[slot];
        assert!((x..x + w).contains(&800) && (y..y + h).contains(&200));
        desk.write("here");
        desk.press(Press::Escape);
        // Escape on an empty one leaves nothing behind, its place neither.
        desk.wait(1000);
        let wall = (600.0, 550.0);
        assert_eq!(desk.board.spot(wall), Spot::Wall);
        for _ in 0..2 {
            desk.click(wall);
        }
        assert_eq!(desk.board.puts.len(), 2);
        desk.press(Press::Escape);
        assert_eq!(desk.board.puts.len(), 1);
        assert!(desk.board.puts.contains_key(&name));
    }

    #[test]
    fn typing_on_an_empty_board_is_the_first_note() {
        let mut desk = Desk::new("write-first", &[], SIZE, 1.0);
        desk.draw(0);
        for c in ["H", "i", " ", "🙂"] {
            desk.write(c);
            desk.draw(1);
        }
        assert_eq!(desk.written(), "Hi 🙂");
        assert!(desk.board.finish(desk.now));
        assert_eq!(desk.names().len(), 1);
        assert_eq!(desk.read(&desk.names()[0]), "Hi 🙂");
    }

    #[test]
    fn it_saves_soon_after_a_pause_and_regularly_without_one() {
        let mut desk = desk("write-save");
        let at = desk.line("l.md", 0, 190);
        desk.click(at);
        let start = desk.now;
        desk.write("a");
        let due = desk.board.next_save().unwrap();
        assert_eq!(due - start, Duration::from_millis(300));
        // Someone who never pauses.
        for _ in 0..30 {
            desk.wait(100);
            desk.write("a");
            assert!(desk.board.next_save().unwrap() - start <= Duration::from_secs(2));
            if desk.board.next_save().unwrap() <= desk.now {
                break;
            }
        }
        desk.board.tend(desk.now);
        desk.board.saver.flush_all();
        desk.board.tend(desk.now);
        assert!(desk.read("l.md").contains("aaaaaaaaaaaa"));
        assert_eq!(desk.board.next_save(), None, "nothing left to do");
        assert_eq!(desk.board.trouble(), None);
    }

    #[test]
    fn a_note_changed_elsewhere_too_is_kept_twice() {
        let mut desk = desk("write-conflict");
        let at = desk.line("l.md", 0, 190);
        desk.click(at);
        desk.write(" Mine.");
        fs::write(desk.dir.join("l.md"), "Theirs.\n").unwrap();
        desk.board.save_all(desk.now);
        assert!(desk.board.writes(), "goes on");
        desk.write(" More.");
        desk.draw(1);
        assert!(desk.board.trouble().is_some_and(|t| t.contains("both")));
        assert_eq!(desk.board.shelf.cards.len(), 13);
        assert!(desk.board.finish(desk.now));
        assert_eq!(desk.read("l.md"), "Theirs.\n");
        let copies = |desk: &Desk| {
            let names = desk.names();
            let copy = names
                .into_iter()
                .find(|n| n.starts_with("l") && n != "l.md");
            desk.read(&copy.unwrap())
        };
        assert!(copies(&desk).contains("Mine. More."), "{}", copies(&desk));
        // Writing on the other one again doesn't touch the copy.
        let at = desk.line("l.md", 0, 190);
        desk.click(at);
        desk.write(" Again.");
        assert!(desk.board.finish(desk.now));
        assert!(desk.read("l.md").contains("Theirs. Again."));
        assert!(copies(&desk).contains("Mine. More."));
        assert_eq!(desk.board.trouble(), None);
    }

    #[test]
    #[cfg(unix)]
    fn the_board_stays_while_something_cannot_be_saved() {
        use std::os::unix::fs::PermissionsExt;
        let mut desk = desk("write-fails");
        let folder = |desk: &Desk, mode| {
            fs::set_permissions(&desk.dir, fs::Permissions::from_mode(mode)).unwrap();
        };
        let at = desk.line("l.md", 0, 190);
        desk.click(at);
        desk.write(" Kept.");
        folder(&desk, 0o555);
        if fs::write(desk.dir.join("probe"), "").is_ok() {
            return; // Root may write anywhere.
        }
        assert!(!desk.board.finish(desk.now));
        assert!(!desk.board.finish(desk.now), "a double click isn't enough");
        assert!(desk.board.writes(), "shows which note it is");
        assert!(desk.written().contains("Kept."));
        assert!(desk.board.trouble().unwrap().contains("Close again"));
        desk.draw(1);
        // It tries again by itself.
        folder(&desk, 0o755);
        desk.wait(2100);
        desk.board.tend(desk.now);
        desk.board.saver.flush_all();
        desk.board.tend(desk.now);
        assert!(desk.read("l.md").contains("Kept."));
        assert_eq!(desk.board.trouble(), None);
        // Only a second close after the warning gives the text up.
        desk.write(" Lost.");
        folder(&desk, 0o555);
        assert!(!desk.board.finish(desk.now));
        desk.wait(1100);
        assert!(desk.board.finish(desk.now));
        folder(&desk, 0o755);
    }

    #[test]
    fn reading_the_notes_again_never_loses_what_is_written() {
        let mut desk = desk("write-reload");
        let at = desk.line("l.md", 0, 190);
        desk.click(at);
        // Changed elsewhere, nothing written here yet: the new text shows.
        fs::write(desk.dir.join("l.md"), "Another text\n").unwrap();
        desk.board.reload(desk.now);
        assert_eq!(desk.written(), "Another text\n");
        desk.write("unsaved ");
        let before = desk.written();
        fs::write(desk.dir.join("m.md"), "New here").unwrap();
        desk.board.reload(desk.now);
        assert_eq!(desk.written(), before);
        assert_eq!(desk.board.shelf.cards.len(), 13);
        // Gone elsewhere: what is written here is saved all the same.
        fs::remove_file(desk.dir.join("l.md")).unwrap();
        desk.board.reload(desk.now);
        assert_eq!(desk.board.shelf.cards.len(), 13);
        assert!(desk.board.finish(desk.now));
        assert!(desk.read("l.md").contains("unsaved"));
    }

    #[test]
    fn a_note_taken_down_while_writing_falls_with_its_newest_text() {
        let mut desk = desk("write-delete");
        let at = desk.line("l.md", 0, 190);
        desk.click(at);
        desk.write(" The end.");
        let slot = desk.board.place_of("l.md").unwrap();
        let cross = middle(desk.board.button_of(slot, 0));
        let ask = desk.click(cross);
        assert_eq!(ask, Some(Ask::Delete("l.md".into())));
        desk.act(ask);
        assert!(!desk.board.writes());
        let ask = desk.press(Press::Undo);
        desk.act(ask);
        assert!(desk.read("l.md").contains("The end."));
    }

    #[test]
    fn cutting_waits_for_the_clipboard() {
        let mut desk = desk("write-cut");
        let at = desk.line("l.md", 0, 0);
        desk.click(at);
        desk.press_with(Press::End, SHIFT);
        let all = "Done is better than perfect.";
        assert_eq!(desk.press(Press::Cut), Some(Ask::Copy(all.into())));
        assert!(desk.written().starts_with(all), "still there");
        desk.board.copied(false, desk.now);
        assert!(desk.written().starts_with(all), "the clipboard failed");
        desk.press(Press::Cut);
        desk.board.copied(true, desk.now);
        assert_eq!(desk.written(), "\n");
        assert_eq!(desk.press(Press::Paste), Some(Ask::Paste));
        desk.board.stick(Some("Pasted".into()), desk.now);
        assert_eq!(desk.written(), "Pasted\n");
        // With nothing selected the whole note is copied, as it is now.
        assert_eq!(desk.press(Press::Copy), Some(Ask::Copy("Pasted\n".into())));
        desk.board.copied(true, desk.now);
        assert_eq!(desk.written(), "Pasted\n");
        desk.press(Press::Undo);
        desk.press(Press::Undo);
        assert!(desk.written().starts_with(all));
    }

    #[test]
    fn the_tools_on_the_strip_format_what_is_selected() {
        let mut desk = desk("write-tools");
        let at = desk.line("l.md", 0, 100);
        desk.click(at);
        desk.draw(1);
        desk.press(Press::SelectAll);
        let paper = |desk: &Desk| {
            let slot = desk.board.written().unwrap();
            let (corner, cut) = (desk.board.corner(slot), desk.board.cut(slot));
            (corner.0 + cut.margin, corner.1 + cut.margin, cut.paper.0)
        };
        let (x, y, wide) = paper(&desk);
        let place = |r: toolbar::Rect| ((x + r.x + r.w / 2) as f32, (y + r.y + r.h / 2) as f32);
        let bar = |desk: &Desk, n| place(desk.board.writer.as_ref().unwrap().toolbar.tool_rect(n));
        let bold = bar(&desk, 0);
        desk.click(bold);
        assert_eq!(desk.board.cursor(bold), Cursor::Hand);
        // The last one: the paper's colour.
        desk.click(bar(&desk, toolbar::TOOLS.len() - 1));
        desk.draw(1);
        let choice = {
            let tools = &desk.board.writer.as_ref().unwrap().toolbar;
            place(tools.choice_rect(toolbar::Tool::NoteColor, wide, 3))
        };
        desk.click(choice);
        desk.draw(1);
        assert!(desk.board.finish(desk.now));
        let file = desk.read("l.md");
        assert!(file.contains("**Done is better than perfect.**"), "{file}");
        assert!(file.contains("color: \"#"), "{file}");
        assert_eq!(desk.board.shelf.cards.len(), 12);
    }

    #[test]
    fn the_tools_look_the_same_with_the_systems_fonts() {
        let mut desk = desk("write-fonts");
        let at = desk.line("l.md", 0, 100);
        desk.click(at);
        desk.write("🙂");
        desk.draw(1);
        let strip = |desk: &Desk| {
            let slot = desk.board.written().unwrap();
            let sheet = desk.board.views[desk.board.order[slot]].sheet.as_ref();
            let (sheet, cut) = (sheet.unwrap(), desk.board.cut(slot));
            let rows = cut.margin + (ink::STRIP * cut.scale) as i32;
            (
                sheet.wide,
                sheet.pixels[..(rows * cut.size.0) as usize].to_vec(),
            )
        };
        let (wide, before) = strip(&desk);
        assert!(!wide && desk.board.wants_system_fonts());
        let fonts = crate::fonts::bundled_after_another();
        let artist = desk.board.practice()(fonts);
        desk.board.set_fonts(artist);
        desk.draw(1);
        let (wide, after) = strip(&desk);
        assert!(wide);
        assert!(before == after);
    }

    #[test]
    fn a_word_found_far_down_is_written_on_there() {
        let mut desk = desk("write-found");
        desk.press(text("pineapple"));
        desk.draw(1);
        desk.press(Press::Enter);
        desk.write("X");
        assert!(
            desk.written()
                .contains("\nXAnd then the last line says pineapple.")
        );
        desk.press(Press::Escape);
        desk.draw(1);
        // The same with a click behind the word.
        let slot = desk.board.place_of("k.md").unwrap();
        let ring = desk.board.views[desk.board.order[slot]]
            .sheet
            .as_ref()
            .unwrap()
            .rings[0];
        let (x, y) = desk.board.corner(slot);
        let at = (
            x as f32 + ring[0] + ring[2],
            y as f32 + ring[1] + ring[3] / 2.0,
        );
        desk.click(at);
        desk.write("s");
        assert!(desk.written().contains("pineapples."), "{}", desk.written());
    }

    #[test]
    fn a_long_note_scrolls_under_the_wheel_and_follows_the_cursor() {
        let mut desk = desk("write-scroll");
        let at = desk.line("k.md", 0, 50);
        desk.click(at);
        let there = desk.board.scroll_to;
        desk.draw(1);
        let scroll = |desk: &mut Desk| {
            let writer = desk.board.writer.as_mut().unwrap();
            let scroll = writer.note.editor().with_buffer(|b| b.scroll());
            (scroll.line, scroll.vertical as i32)
        };
        assert_eq!(scroll(&mut desk), (0, 0));
        desk.board.wheel(40.0, true);
        assert_ne!(scroll(&mut desk), (0, 0));
        assert_eq!(desk.board.scroll_to, there, "the board stays");
        desk.board.wheel(-400.0, true);
        assert_eq!(scroll(&mut desk), (0, 0));
        // To the end with the keyboard: the cursor is always in view.
        let end = Mods {
            command: true,
            word: true,
            shift: false,
        };
        desk.press_with(Press::End, end);
        desk.draw(1);
        assert_ne!(scroll(&mut desk), (0, 0));
        assert!(desk.board.caret.is_some());
    }

    /// How long a letter takes from the key to the finished picture.
    #[test]
    #[ignore = "a measurement"]
    fn writing_times() {
        let long = "All the words of a long note, one after the other. ".repeat(400);
        let lines = "- one more line in a very long list\n".repeat(4000);
        for (what, words) in [
            ("short", NOTES[0].1),
            ("20,000 letters", &long),
            ("4,000 lines", &lines),
        ] {
            let names: Vec<String> = (0..60).map(|i| format!("{i}.md")).collect();
            let notes = names.iter().zip(NOTES.iter().cycle());
            let mut notes: Vec<(&str, &str)> =
                notes.map(|(n, note)| (n.as_str(), note.1)).collect();
            notes[1].1 = words;
            let mut times = vec![Duration::MAX; 200];
            let mut opens = Duration::MAX;
            for _ in 0..4 {
                let mut desk = Desk::new("write-times", &notes, (2560, 1500), 1.25);
                desk.draw(0);
                let at = desk.line("1.md", 1, 60);
                let now = Instant::now();
                desk.click(at);
                desk.draw(1);
                opens = opens.min(now.elapsed());
                for best in &mut times {
                    desk.wait(16);
                    let now = Instant::now();
                    desk.write("e");
                    desk.draw(1);
                    *best = now.elapsed().min(*best);
                }
            }
            times.sort();
            println!(
                "{what}: click to cursor {opens:?}; a letter: median {:?}, 95 % under {:?}, slowest {:?}",
                times[100], times[190], times[199]
            );
        }
    }
}
