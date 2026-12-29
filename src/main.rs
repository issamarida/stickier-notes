#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! Stickier Notes: sticky note windows that save as you type.

mod activation;
mod board;
mod board_window;
mod cli;
mod closing;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod drop_down;
mod errands;
mod fonts;
mod format;
mod ink;
mod instance;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod kde;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod keyboard;
mod layout;
mod motion;
mod note;
mod render;
mod shelf;
mod storage;
mod toolbar;
mod trash;
mod widget;

use closing::{CloseStep, Closing, QuitStep};
use cosmic_text::{Action, Buffer, Color, Edit, FontSystem, Metrics, Motion, Shaping, SwashCache};
use instance::{Call, Request};
use note::Note;
use render::{Canvas, Clip, rgb};
use std::collections::HashSet;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use storage::{Expect, SaveResult, Saver};
use toolbar::{Command, Hover, Rect, Tool, Toolbar};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, ResizeDirection, Window, WindowId};

/// How long after the last change a note is saved.
const SAVE_DELAY: Duration = Duration::from_millis(300);
/// How long to wait before trying again after a failed save.
const RETRY_DELAY: Duration = Duration::from_secs(2);
/// How long after a window last moved or changed size its place is written down.
const LAYOUT_DELAY: Duration = Duration::from_millis(500);
/// How far a new note sits from the note it was made from, in logical pixels.
const NEW_NOTE_OFFSET: f64 = 30.0;
const DEFAULT_SIZE: (f64, f64) = (320.0, 320.0);
/// Wide enough for the toolbar and its widest row of colours.
const MIN_SIZE: (f64, f64) = (240.0, 140.0);
/// How much of a window's top bar must be on a monitor to restore it there, in logical pixels.
const REACHABLE: f64 = 24.0;
const QUIT_KEYS: &str = if cfg!(target_os = "macos") {
    "⌘Q"
} else {
    "Ctrl+Q"
};
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

const FONT_SIZE: f32 = 16.0;
const LINE_HEIGHT: f32 = 1.4;
const PADDING: f64 = 14.0;
const GRIP: f64 = 16.0;
const CLOSE_WIDTH: f64 = 32.0;

const BAR_COLOR: Color = Color::rgba(0x00, 0x00, 0x00, 0x14);
const NOTICE_BAR: Color = Color::rgba(0x00, 0x00, 0x00, 0x26);
const ERROR_BAR: Color = Color::rgba(0xc6, 0x28, 0x28, 0xff);
const TEXT: Color = Color::rgb(0x20, 0x20, 0x20);
const MUTED: Color = Color::rgba(0x20, 0x20, 0x20, 0x90);
const INK: Color = Color::rgba(0x20, 0x20, 0x20, 0xd8);
const SELECTION: Color = Color::rgba(0x3d, 0x7e, 0xe0, 0x55);

enum UserEvent {
    SystemFonts(Box<FontSystem>),
    /// This copy, started beside one that didn't answer, is now the running copy.
    TookOver,
    Saved(SaveResult),
    /// Another launch, or the board, asks for something; answer whether it will be done.
    Ask(Call, std::sync::mpsc::Sender<bool>),
}

struct NoteWindow {
    window: Rc<Window>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    note: Note,
    path: PathBuf,
    /// When the next save is due, if the text changed since the last one.
    save_due: Option<Instant>,
    saved_revision: u64,
    save_error: Option<String>,
    /// Something to tell about the note that isn't an error, and whether the next edit
    /// clears it (a clipboard hiccup) or it stays (the note moved to a conflict copy).
    notice: Option<(String, bool)>,
    /// A quit pressed in this note was refused because another note isn't saved: say so
    /// under any other message, until the next edit or until no note fails any more.
    quit_hint: bool,
    /// When closing (or quitting) was refused because the last save failed. Doing it again
    /// goes ahead without saving, but only once the message has been on screen for
    /// `closing::CONFIRM_DELAY`.
    close_armed: Option<(Instant, Closing)>,
    /// The window's outer position in physical pixels, where the system reports it (not on
    /// Wayland), for the state file.
    position: Option<(i32, i32)>,
    /// The window's inner size in logical pixels.
    size: (f64, f64),
    /// How much taller than the toolbar the bar is, to fit a message under it.
    bar_extra: f64,
    label: Buffer,
    toolbar: Toolbar,
    /// The tool whose row of choices is open.
    popup: Option<Tool>,
    hover: Option<Hover>,
    scale: f64,
    mouse: PhysicalPosition<f64>,
    selecting: bool,
    last_click: Option<(Instant, PhysicalPosition<f64>, u8)>,
    composing: bool,
    /// Bring the window forward once it has come back from being minimized (macOS ignores a
    /// focus request while the window is still minimized). Cleared once the window has focus.
    refocus: bool,
    /// When the input being drawn arrived, to measure input-to-screen time.
    input_at: Option<Instant>,
}

struct App {
    started: Instant,
    font_system: FontSystem,
    swash: SwashCache,
    saver: Saver,
    dir: PathBuf,
    notes: Vec<NoteWindow>,
    /// Every note's window as last seen, open or not. Open windows are written over it.
    layout: layout::Layout,
    /// Where the layout is written.
    layout_path: PathBuf,
    /// Whether this copy writes the layout: not a measuring run, nor a copy beside one that
    /// didn't answer (until it takes over).
    owns_layout: bool,
    /// What was last written (or read), to skip writes that change nothing.
    layout_written: layout::Layout,
    /// When the layout is next written, after a window moved, changed size, opened or closed.
    layout_due: Option<Instant>,
    /// Windows from least to most recently focused.
    focus_order: Vec<WindowId>,
    /// The notes whose windows the system closed since the user last closed one, and when:
    /// see `closing::session_closed`.
    closed_by_system: Vec<(Instant, String)>,
    /// No layout write before this, while the system may be closing every note (a session
    /// ending): see `layout_changed`.
    layout_hold: Option<Instant>,
    opened: bool,
    modifiers: ModifiersState,
    clipboard: Option<arboard::Clipboard>,
    measure_startup: bool,
    timing: bool,
    first_frame_done: bool,
    /// Open a new, empty note instead of the notes from last time: another copy has those
    /// open, and owns the layout.
    only_new_note: bool,
    /// What this launch was asked to open, instead of the notes from last time.
    asked: Request,
    /// Lets the next window opened come forward on Wayland (see `activation`).
    activation: Option<String>,
    /// The notes from last time weren't opened, because one note was asked for. They open once
    /// the notes are asked for.
    others_wait: bool,
}

/// A note's file name, the key of its line in the state file. `None` for a name that isn't
/// UTF-8, which the state file can't hold (see `layout`), and for the KDE widget's notes: their
/// place is on the desktop, not in the state file.
fn note_name(dir: &Path, path: &Path) -> Option<String> {
    if path.parent() != Some(dir) {
        return None;
    }
    path.file_name()?.to_str().map(str::to_string)
}

fn find(notes: &mut [NoteWindow], id: WindowId) -> Option<&mut NoteWindow> {
    notes.iter_mut().find(|nw| nw.window.id() == id)
}

fn metrics(scale: f64) -> Metrics {
    let size = FONT_SIZE * scale as f32;
    Metrics::new(size, (size * LINE_HEIGHT).round())
}

impl NoteWindow {
    fn px(&self, logical: f64) -> f64 {
        (logical * self.scale).round()
    }

    fn bar_height(&self) -> f64 {
        self.toolbar.height() as f64 + self.bar_extra
    }

    fn text_origin(&self) -> (f64, f64) {
        (self.px(PADDING), self.bar_height() + self.px(PADDING / 2.0))
    }

    fn resize_text_area(&mut self) {
        let size = self.window.inner_size();
        let (x, y) = self.text_origin();
        let w = (size.width as f64 - 2.0 * x).max(1.0) as f32;
        let h = (size.height as f64 - y - self.px(PADDING)).max(1.0) as f32;
        self.note
            .editor()
            .with_buffer_mut(|b| b.set_size(Some(w), Some(h)));
    }

    fn in_bar(&self, p: PhysicalPosition<f64>) -> bool {
        p.y < self.bar_height()
    }

    fn close_rect(&self) -> Rect {
        let w = self.px(CLOSE_WIDTH) as i32;
        Rect {
            x: self.window.inner_size().width as i32 - w,
            y: 0,
            w,
            h: self.toolbar.height(),
        }
    }

    fn in_close(&self, p: PhysicalPosition<f64>) -> bool {
        // The × sits in the toolbar's row, even when a message makes the bar taller.
        !cfg!(target_os = "macos") && self.close_rect().contains(p)
    }

    fn width(&self) -> i32 {
        self.window.inner_size().width as i32
    }

    /// The tool or choice under the pointer, if any.
    fn hover_at(&self, p: PhysicalPosition<f64>) -> Option<Hover> {
        if let Some(tool) = self.popup
            && let Some(j) = self.toolbar.choice_at(tool, self.width(), p)
        {
            return Some(Hover::Choice(j));
        }
        self.toolbar.tool_at(p).map(Hover::Tool)
    }

    fn in_popup(&self, p: PhysicalPosition<f64>) -> bool {
        self.popup
            .is_some_and(|tool| self.toolbar.popup_rect(tool, self.width()).contains(p))
    }

    /// Runs a toolbar command and redraws; a change to the note schedules a save.
    fn command(&mut self, command: Command) {
        let before = self.note.revision();
        match command {
            Command::Format(format) => {
                self.note.format(format);
            }
            Command::NoteColor(color) => self.note.set_color(color),
        }
        if self.note.revision() != before {
            self.changed();
        } else {
            self.window.request_redraw();
        }
    }

    fn in_grip(&self, p: PhysicalPosition<f64>) -> bool {
        let size = self.window.inner_size();
        !cfg!(target_os = "macos")
            && p.x >= size.width as f64 - self.px(GRIP)
            && p.y >= size.height as f64 - self.px(GRIP)
    }

    fn to_text(&self, p: PhysicalPosition<f64>) -> (i32, i32) {
        let (x, y) = self.text_origin();
        ((p.x - x) as i32, (p.y - y) as i32)
    }

    fn changed(&mut self) {
        if self.notice.as_ref().is_some_and(|(_, clears)| *clears) {
            self.notice = None;
        }
        self.quit_hint = false;
        self.save_due = Some(Instant::now() + SAVE_DELAY);
        self.window.request_redraw();
    }

    /// Un-minimizes the window and brings it forward. Wayland lets no program take the focus by
    /// itself; there, with `attention`, it asks the desktop to bring the note forward or mark it
    /// in the taskbar, or with a token from the program used just now (`activation`) brings it
    /// forward. Only the note that ends in `front` takes the focus again once it is no
    /// longer minimized, so it stays in front.
    fn bring_forward(&mut self, attention: bool, front: bool, activation: Option<&str>) {
        if self.window.is_minimized() == Some(true) {
            // macOS only raises a window that is no longer minimized.
            self.window.set_minimized(false);
            self.refocus = front;
        }
        self.window.focus_window();
        if activation.is_some_and(|token| activation::activate(&self.window, token)) {
            return;
        }
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        if attention {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let wayland = self
                .window
                .window_handle()
                .is_ok_and(|h| matches!(h.as_raw(), RawWindowHandle::Wayland(_)));
            if wayland {
                self.window
                    .request_user_attention(Some(winit::window::UserAttentionType::Informational));
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let _ = attention;
    }

    fn entry(&self, visible: bool) -> layout::Entry {
        layout::Entry {
            visible,
            position: self.position,
            size: self.size,
        }
    }

    /// The note now saves to a conflict copy: say so, and show the copy from now on.
    fn moved_to(&mut self, copy: PathBuf) {
        let name = copy.file_name().unwrap_or_default().to_string_lossy();
        self.notice = Some((
            format!("This note was changed somewhere else. Your version is saved as {name}."),
            false,
        ));
        self.path = copy;
        self.window.request_redraw();
    }
}

impl App {
    fn new(proxy: EventLoopProxy<UserEvent>, started: Instant, dir: PathBuf) -> Self {
        let saved = proxy.clone();
        let saver = Saver::spawn(move |result| {
            let _ = saved.send_event(UserEvent::Saved(result));
        });
        let fonts = proxy;
        fonts::load_system_in_background(move |fs| {
            let _ = fonts.send_event(UserEvent::SystemFonts(Box::new(fs)));
        });
        let args: Vec<String> = std::env::args().collect();
        let layout_path = layout::path(&dir);
        let layout = layout::load(&layout_path);
        Self {
            started,
            font_system: fonts::bundled(),
            swash: SwashCache::new(),
            saver,
            dir,
            notes: Vec::new(),
            layout_written: layout.clone(),
            layout,
            layout_path,
            owns_layout: true,
            layout_due: None,
            focus_order: Vec::new(),
            closed_by_system: Vec::new(),
            layout_hold: None,
            opened: false,
            modifiers: ModifiersState::empty(),
            clipboard: None,
            measure_startup: args.iter().any(|a| a == "--measure-startup"),
            timing: std::env::var_os("STICKIER_NOTES_TIMING").is_some(),
            first_frame_done: false,
            only_new_note: false,
            asked: Request::Show,
            activation: None,
            others_wait: false,
        }
    }

    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut()
    }

    fn index(&self, id: WindowId) -> Option<usize> {
        self.notes.iter().position(|nw| nw.window.id() == id)
    }

    /// A name for a new note that no file and no open window has.
    fn new_note_path(&self) -> PathBuf {
        storage::unused_note_path(&self.dir, |p| self.notes.iter().any(|nw| nw.path == p))
    }

    /// Opens the notes that were open last time (see `layout::notes_to_open`).
    fn open_at_launch(&mut self, event_loop: &ActiveEventLoop) {
        let asked = std::mem::replace(&mut self.asked, Request::Show);
        if self.only_new_note || asked == Request::New {
            let path = self.new_note_path();
            self.open_note(event_loop, path, None, None);
            self.others_wait = !self.only_new_note;
        } else if let Request::Open(name) = asked
            && let Some(path) = storage::note_named(&self.dir, &name)
        {
            self.open_known(event_loop, path);
            self.others_wait = true;
        } else {
            self.open_last_time(event_loop);
        }
        if self.notes.is_empty() {
            event_loop.exit();
        }
    }

    fn open_last_time(&mut self, event_loop: &ActiveEventLoop) {
        self.others_wait = false;
        let notes = storage::list_notes(&self.dir);
        match layout::notes_to_open(&notes, &self.layout) {
            Some(paths) => {
                for path in paths {
                    if self.notes.iter().all(|nw| nw.path != path) {
                        self.open_known(event_loop, path);
                    }
                }
            }
            None => {
                let path = self.new_note_path();
                self.open_note(event_loop, path, None, None);
            }
        }
    }

    /// Opens the note at `path` where its window last was.
    fn open_known(&mut self, event_loop: &ActiveEventLoop, path: PathBuf) -> Option<WindowId> {
        let entry = note_name(&self.dir, &path).and_then(|n| self.layout.get(&n).copied());
        self.open_note(event_loop, path, entry, None)
    }

    /// Does what another launch or the board asked for, if they still wait for the answer.
    fn answer(
        &mut self,
        event_loop: &ActiveEventLoop,
        call: Call,
        answer: &std::sync::mpsc::Sender<bool>,
    ) {
        let Call {
            request,
            activation,
        } = call;
        if let Request::Delete(name) = &request {
            let _ = answer.send(self.delete(event_loop, name));
            return;
        }
        let path = match &request {
            Request::Open(name) => storage::note_named(&self.dir, name),
            _ => None,
        };
        // Quitting, or the note is gone.
        if self.notes.is_empty() || (matches!(request, Request::Open(_)) && path.is_none()) {
            let _ = answer.send(false);
            return;
        }
        // Nobody waits for the answer once the launch that asked has given up (and may have
        // opened a new note): then stay where we are.
        if answer.send(true).is_err() {
            return;
        }
        self.activation = activation.clone();
        let opened = match (request, path) {
            (Request::Open(_), Some(path)) => {
                match self.notes.iter_mut().find(|nw| nw.path == path) {
                    Some(nw) => {
                        nw.bring_forward(true, true, activation.as_deref());
                        None
                    }
                    None => self.open_known(event_loop, path),
                }
            }
            (Request::New, _) => {
                let path = self.new_note_path();
                self.open_note(event_loop, path, None, None)
            }
            _ => {
                self.show_all(event_loop, activation.as_deref());
                None
            }
        };
        self.activation = None;
        if let Some(nw) = opened.and_then(|id| find(&mut self.notes, id)) {
            nw.window.focus_window();
        }
    }

    /// Moves a note to the deleted ones for the board, closing its window first. A note that
    /// can't be saved stays open: what was typed is only there.
    fn delete(&mut self, event_loop: &ActiveEventLoop, name: &str) -> bool {
        let Some(path) = storage::note_named(&self.dir, name) else {
            return false;
        };
        if let Some(i) = self.notes.iter().position(|nw| nw.path == path) {
            let id = self.notes[i].window.id();
            self.save_now(i);
            if let Some((_, err)) = self.flush().into_iter().find(|(w, _)| *w == id) {
                if let Some(nw) = find(&mut self.notes, id) {
                    nw.save_error = Some(format!("Not saved: {err}"));
                    nw.save_due.get_or_insert(Instant::now() + RETRY_DELAY);
                    nw.window.request_redraw();
                }
                return false;
            }
            // The save may have moved it to a conflict copy, which then stays open.
            if self.notes.iter().any(|nw| nw.path == path) {
                self.close_note(event_loop, id, false);
            }
        }
        match trash::delete(&self.dir, name) {
            Ok(_) => true,
            Err(err) => {
                eprintln!("could not delete {name}: {err}");
                false
            }
        }
    }

    /// Brings every note forward, the one used last on top.
    fn show_all(&mut self, event_loop: &ActiveEventLoop, activation: Option<&str>) {
        if self.others_wait {
            self.open_last_time(event_loop);
        }
        let rank = |nw: &NoteWindow| {
            let id = nw.window.id();
            self.focus_order.iter().position(|w| *w == id)
        };
        let mut order: Vec<usize> = (0..self.notes.len()).collect();
        order.sort_by_key(|&i| rank(&self.notes[i]));
        let last = order.last().copied();
        for i in order {
            // On Wayland, only the note that ends in front asks for attention.
            let activation = activation.filter(|_| Some(i) == last);
            self.notes[i].bring_forward(Some(i) == last, Some(i) == last, activation);
        }
    }

    /// Shows what the note's file holds now, if something else changed it (the KDE widget, an
    /// editor, a sync) and nothing in this window waits to be saved.
    fn reread(&mut self, id: WindowId) {
        let Some(nw) = find(&mut self.notes, id) else {
            return;
        };
        if nw.save_due.is_some()
            || nw.save_error.is_some()
            || nw.note.revision() != nw.saved_revision
            || !nw.path.is_file()
        {
            return;
        }
        let Ok((text, expect)) = storage::load(&nw.path) else {
            return;
        };
        if format::parse(&text) == nw.note.doc() {
            return;
        }
        self.saver.track(nw.path.clone(), expect);
        nw.note = nw
            .note
            .reopened(&mut self.font_system, metrics(nw.scale), &text);
        nw.saved_revision = nw.note.revision();
        nw.resize_text_area();
        nw.window.request_redraw();
    }

    /// Where a window restored at `position` (physical pixels, if any) with `size` (logical)
    /// goes: the size made to fit the monitor it lands on, and the position, kept only if the
    /// window's top bar would be on one of the monitors there are now.
    fn place(
        event_loop: &ActiveEventLoop,
        position: Option<(i32, i32)>,
        size: (f64, f64),
    ) -> (Option<(i32, i32)>, (f64, f64)) {
        let monitors: Vec<_> = event_loop.available_monitors().collect();
        let areas: Vec<layout::Area> = monitors
            .iter()
            .map(|m| {
                let (p, s) = (m.position(), m.size());
                (p.x, p.y, s.width, s.height)
            })
            .collect();
        // The monitor the window lands on, or else the main one.
        let on = position.and_then(|(px, py)| {
            monitors.iter().zip(&areas).find(|&(_, &(x, y, w, h))| {
                px >= x
                    && py >= y
                    && (px as i64) < x as i64 + w as i64
                    && (py as i64) < y as i64 + h as i64
            })
        });
        let monitor = on
            .map(|(m, _)| m.clone())
            .or_else(|| event_loop.primary_monitor())
            .or_else(|| monitors.first().cloned());
        let scale = monitor.as_ref().map_or(1.0, |m| m.scale_factor());
        let fits = monitor.as_ref().map(|m| {
            let s: LogicalSize<f64> = m.size().to_logical(scale);
            (s.width, s.height)
        });
        // A monitor that reports no size has nothing to fit into.
        let fits = fits.filter(|&(w, h)| w >= MIN_SIZE.0 && h >= MIN_SIZE.1);
        let size = layout::fit_size(size, MIN_SIZE, fits);
        let px = |v: f64| (v * scale).round().max(1.0) as u32;
        let position = position
            .filter(|&p| layout::reachable(p, (px(size.0), px(size.1)), &areas, px(REACHABLE)));
        (position, size)
    }

    /// Opens a window for the note at `path`, where `entry` last had it, or at `position`.
    fn open_note(
        &mut self,
        event_loop: &ActiveEventLoop,
        path: PathBuf,
        entry: Option<layout::Entry>,
        position: Option<(i32, i32)>,
    ) -> Option<WindowId> {
        let (text, expect, load_error) = match storage::load(&path) {
            Ok((text, expect)) => (text, expect, None),
            // Never open a note we couldn't read as empty: the next save would erase it.
            Err(err) => {
                eprintln!("could not read {}: {err}", path.display());
                (String::new(), Expect::Missing, Some(err.to_string()))
            }
        };
        let path = if load_error.is_some() {
            self.new_note_path()
        } else {
            path
        };
        self.saver.track(path.clone(), expect);

        let saved = entry.and_then(|e| e.position);
        // A saved place (or a new note's offset) on a monitor that's gone, moved or too small
        // would put the note out of reach.
        let (position, size) = Self::place(
            event_loop,
            position.or(saved),
            entry.map_or(DEFAULT_SIZE, |e| e.size),
        );
        let mut attributes = Window::default_attributes()
            .with_title("Stickier Notes")
            .with_inner_size(LogicalSize::new(size.0, size.1))
            .with_min_inner_size(LogicalSize::new(MIN_SIZE.0, MIN_SIZE.1));
        if let Some((x, y)) = position {
            attributes = attributes.with_position(PhysicalPosition::new(x, y));
        }
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let attributes = {
            // The Wayland app id and the X11 window class (both set here) match the .desktop
            // file, so the desktop shows the app's name and icon for the window.
            use winit::platform::wayland::WindowAttributesExtWayland;
            attributes.with_name(cli::APP_ID, "stickier-notes")
        };
        let attributes = match self.activation.take() {
            Some(token) => activation::with_token(attributes, event_loop, token),
            None => attributes,
        };
        #[cfg(target_os = "macos")]
        let attributes = {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attributes
                .with_titlebar_transparent(true)
                .with_title_hidden(true)
                .with_fullsize_content_view(true)
        };
        #[cfg(not(target_os = "macos"))]
        let attributes = attributes.with_decorations(false);

        let window = match event_loop.create_window(attributes) {
            Ok(window) => Rc::new(window),
            Err(err) => {
                eprintln!("could not open a window: {err}");
                return None;
            }
        };
        window.set_ime_allowed(true);
        let context = softbuffer::Context::new(window.clone()).expect("no drawing context");
        let surface = softbuffer::Surface::new(&context, window.clone()).expect("no surface");

        let scale = window.scale_factor();
        let note = Note::new(&mut self.font_system, metrics(scale), &text);
        let label = Buffer::new(&mut self.font_system, metrics(scale * 0.8));
        let toolbar = Toolbar::new(&mut self.font_system, scale);
        let inner: LogicalSize<f64> = window.inner_size().to_logical(scale);
        let mut note_window = NoteWindow {
            // Wayland never says where a window is; a place saved in an X11 session is kept.
            position: position
                .or_else(|| window.outer_position().ok().map(|p| (p.x, p.y)))
                .or(saved.filter(|_| window.outer_position().is_err())),
            size: (inner.width, inner.height),
            window,
            surface,
            note,
            path,
            save_due: None,
            saved_revision: 0,
            save_error: load_error.map(|e| format!("Couldn't open this note: {e}")),
            notice: None,
            quit_hint: false,
            close_armed: None,
            bar_extra: 0.0,
            label,
            toolbar,
            popup: None,
            hover: None,
            scale,
            mouse: PhysicalPosition::new(0.0, 0.0),
            selecting: false,
            last_click: None,
            composing: false,
            refocus: false,
            input_at: None,
        };
        note_window.resize_text_area();
        note_window.window.request_redraw();
        let id = note_window.window.id();
        self.notes.push(note_window);
        self.focus_order.push(id);
        self.layout_changed();
        Some(id)
    }

    /// Ctrl+N: a new, empty note a little below and right of the note it was made from.
    fn new_note(&mut self, event_loop: &ActiveEventLoop, from: WindowId) {
        let near = find(&mut self.notes, from).and_then(|nw| {
            let p = nw.window.outer_position().ok()?;
            let offset = (NEW_NOTE_OFFSET * nw.scale).round() as i32;
            Some((p.x + offset, p.y + offset))
        });
        let path = self.new_note_path();
        if let Some(id) = self.open_note(event_loop, path, None, near)
            && let Some(nw) = find(&mut self.notes, id)
        {
            nw.window.focus_window();
        }
    }

    fn layout_changed(&mut self) {
        if self.owns_layout {
            let due = Instant::now() + LAYOUT_DELAY;
            // While the system closes notes one after another, wait for the run to end: a write
            // in between would mark them hidden if the session ends before the last close.
            self.layout_due = Some(self.layout_hold.map_or(due, |hold| hold.max(due)));
        }
    }

    /// The layout to write (see `layout::current`). Lines for notes that are gone are dropped,
    /// unless the folder couldn't be listed or had no notes.
    fn current_layout(&self) -> layout::Layout {
        let files: HashSet<String> = storage::list_notes(&self.dir)
            .iter()
            .filter_map(|(path, _)| note_name(&self.dir, path))
            .collect();
        let names: Vec<Option<String>> = self
            .notes
            .iter()
            .map(|nw| note_name(&self.dir, &nw.path))
            .collect();
        let open: Vec<layout::Open> = self
            .notes
            .iter()
            .zip(&names)
            .map(|(nw, name)| layout::Open {
                name: name.as_deref(),
                has_file: nw.path.is_file(),
                entry: nw.entry(true),
            })
            .collect();
        layout::current(&self.layout, &open, Some(&files).filter(|f| !f.is_empty()))
    }

    /// Hands the layout to the save thread, unless nothing changed since the last write.
    fn write_layout(&mut self) {
        self.layout_due = None;
        if !self.owns_layout {
            return;
        }
        let current = self.current_layout();
        if current != self.layout_written {
            let text = layout::serialize(&current);
            self.saver
                .write(self.layout_path.clone(), text.into_bytes());
            self.layout_written = current;
        }
    }

    /// The note in window `i` now saves to its conflict copy `copy`: the window shows the copy
    /// and its line follows; the note it was opened from stays, hidden.
    fn follow_copy(&mut self, i: usize, copy: PathBuf) {
        let nw = &mut self.notes[i];
        if nw.path == copy {
            return;
        }
        let old = note_name(&self.dir, &nw.path);
        nw.moved_to(copy);
        layout::moved(&mut self.layout, old.as_deref());
        self.layout_changed();
    }

    /// Sends the note to the save thread if it changed since the last save.
    fn save_now(&mut self, i: usize) {
        let nw = &mut self.notes[i];
        nw.save_due = None;
        if nw.note.revision() == nw.saved_revision {
            return;
        }
        let text = nw.note.markdown();
        // Don't create a file for a note that never had any text.
        if text.is_empty() && !nw.path.exists() {
            nw.saved_revision = nw.note.revision();
            return;
        }
        self.saver.save(nw.path.clone(), text, nw.note.revision());
    }

    /// Waits for every queued save, follows notes that moved to conflict copies, and returns
    /// the notes whose latest save failed, by window, with the reason.
    fn flush(&mut self) -> Vec<(WindowId, String)> {
        let flushed = self.saver.flush_all();
        for (from, to) in flushed.moved {
            if let Some(i) = self.notes.iter().position(|nw| nw.path == from) {
                self.follow_copy(i, to);
            }
        }
        let open: Vec<&Path> = self.notes.iter().map(|nw| nw.path.as_path()).collect();
        closing::failing_notes(&flushed.failures, &open)
            .into_iter()
            .map(|(i, err)| (self.notes[i].window.id(), err))
            .collect()
    }

    /// Closes a note's window, after saving it: the note is kept and only hidden. If the save
    /// failed, the note stays open with the reason shown, and only a second close goes ahead
    /// without saving. Closing the last note quits.
    fn close_note(&mut self, event_loop: &ActiveEventLoop, id: WindowId, by_system: bool) {
        let Some(i) = self.index(id) else { return };
        self.save_now(i);
        let failed = self.flush().into_iter().find(|(w, _)| *w == id);
        let Some(i) = self.index(id) else { return };
        let now = Instant::now();
        let nw = &mut self.notes[i];
        match closing::close_step(failed.is_some(), nw.close_armed, now) {
            CloseStep::Close => {}
            CloseStep::CloseWithoutSaving => self.saver.forget(nw.path.clone()),
            // A double-click on × or a held Ctrl+W must not skip past the warning.
            CloseStep::Ignore => return,
            CloseStep::Warn => {
                let err = failed.map(|(_, err)| err).unwrap_or_default();
                nw.close_armed = Some((now, Closing::Hide));
                nw.save_error = Some(format!("Not saved: {err}"));
                nw.save_due.get_or_insert(now + RETRY_DELAY);
                nw.window.request_redraw();
                return;
            }
        }
        let nw = self.notes.remove(i);
        self.focus_order.retain(|w| *w != id);
        let name = note_name(&self.dir, &nw.path);
        let has_file = nw.path.is_file();
        layout::closed(&mut self.layout, name.as_deref(), has_file, nw.entry(true));
        // A close by the user ends any run of closes by the system (`session_closed` finds
        // where the last run starts).
        if !by_system {
            self.closed_by_system.clear();
            self.layout_hold = None;
        } else if closing::SESSION_CLOSES_WINDOWS {
            if has_file && let Some(name) = name {
                self.closed_by_system.push((now, name));
            }
            self.layout_hold = Some(now + closing::SESSION_GAP);
        }
        drop(nw);
        if self.notes.is_empty() {
            // Several notes closed by the system one after another: the session is ending, not
            // the user closing notes one by one, so they all reopen.
            if by_system {
                for name in closing::session_closed(&self.closed_by_system) {
                    if let Some(entry) = self.layout.get_mut(&name) {
                        entry.visible = true;
                    }
                }
            }
            self.write_layout();
            let _ = self.saver.flush_all();
            event_loop.exit();
        } else {
            self.clear_quit_hints();
            self.layout_changed();
        }
    }

    /// Saves every note, then quits with every open note still marked open, so they all
    /// reopen. If a save failed, the notes stay open with the reason shown on each failing
    /// note, and only quitting again quits without saving. The failing notes come forward, and
    /// the note Ctrl+Q was pressed in (`pressed`) says another note isn't saved, so a refused
    /// quit is never invisible.
    fn quit(&mut self, event_loop: &ActiveEventLoop, pressed: Option<WindowId>) {
        for i in 0..self.notes.len() {
            self.save_now(i);
        }
        let failed = self.flush();
        let now = Instant::now();
        let armed: Vec<closing::Armed> = failed
            .iter()
            .map(|(id, _)| self.notes.iter().find(|nw| nw.window.id() == *id))
            .map(|nw| nw.and_then(|nw| nw.close_armed))
            .collect();
        // Each failing note must have shown its own warning for a while (a held Ctrl+Q must
        // not skip past it).
        let arm = match closing::quit_step(&armed, now) {
            QuitStep::Quit => {
                self.write_layout();
                let _ = self.saver.flush_all();
                event_loop.exit();
                return;
            }
            QuitStep::Stay(arm) => arm,
        };
        for i in arm {
            let (id, err) = &failed[i];
            if let Some(nw) = find(&mut self.notes, *id) {
                nw.close_armed = Some((now, Closing::Quit));
                nw.save_error = Some(format!("Not saved: {err}"));
                nw.save_due.get_or_insert(now + RETRY_DELAY);
                nw.window.request_redraw();
            }
        }
        let failing: Vec<usize> = failed
            .iter()
            .filter_map(|(id, _)| self.index(*id))
            .collect();
        let pressed = pressed.and_then(|id| self.index(id));
        let recency = |i: usize| {
            let id = self.notes[i].window.id();
            self.focus_order.iter().position(|w| *w == id).unwrap_or(0)
        };
        let (order, notice) = closing::refused_quit(&failing, pressed, recency);
        let front = order.last().copied();
        for i in order {
            self.notes[i].bring_forward(true, Some(i) == front, None);
        }
        if notice && let Some(p) = pressed {
            let nw = &mut self.notes[p];
            nw.quit_hint = true;
            nw.window.request_redraw();
        }
    }

    /// Drops the "another note isn't saved" line once no note fails to save any more.
    fn clear_quit_hints(&mut self) {
        if self.notes.iter().any(|nw| nw.save_error.is_some()) {
            return;
        }
        for nw in &mut self.notes {
            if std::mem::take(&mut nw.quit_hint) {
                nw.window.request_redraw();
            }
        }
    }

    fn handle_key(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        let mods = self.modifiers;
        let command = if cfg!(target_os = "macos") {
            mods.super_key()
        } else {
            mods.control_key()
        };
        if event.repeat && !repeats(&event.logical_key, command, shortcut_letter(&event)) {
            return;
        }
        // The key that jumps by word: Option on macOS, Ctrl elsewhere.
        let word = if cfg!(target_os = "macos") {
            mods.alt_key()
        } else {
            mods.control_key()
        };
        let shift = mods.shift_key();
        let fs = &mut self.font_system;
        let Some(nw) = find(&mut self.notes, id) else {
            return;
        };
        if nw.composing {
            return;
        }
        // Any key closes an open row of choices; Escape does only that.
        if nw.popup.take().is_some() {
            nw.window.request_redraw();
            if event.logical_key == Key::Named(NamedKey::Escape) {
                return;
            }
        }
        let before = nw.note.revision();
        let mac = cfg!(target_os = "macos");
        let mut moved = true;
        let mut clipboard_out = None;
        let mut paste = false;
        let mut quit = false;
        let mut close = false;
        let mut new_note = false;

        match &event.logical_key {
            Key::Named(named) => {
                let motion = match named {
                    NamedKey::ArrowLeft if mac && command => Some(Motion::Home),
                    NamedKey::ArrowRight if mac && command => Some(Motion::End),
                    NamedKey::ArrowUp if mac && command => Some(Motion::BufferStart),
                    NamedKey::ArrowDown if mac && command => Some(Motion::BufferEnd),
                    NamedKey::ArrowLeft if word => Some(Motion::PreviousWord),
                    NamedKey::ArrowRight if word => Some(Motion::NextWord),
                    NamedKey::ArrowLeft => Some(Motion::Left),
                    NamedKey::ArrowRight => Some(Motion::Right),
                    NamedKey::ArrowUp => Some(Motion::Up),
                    NamedKey::ArrowDown => Some(Motion::Down),
                    NamedKey::Home if command => Some(Motion::BufferStart),
                    NamedKey::End if command => Some(Motion::BufferEnd),
                    NamedKey::Home => Some(Motion::Home),
                    NamedKey::End => Some(Motion::End),
                    NamedKey::PageUp => Some(Motion::PageUp),
                    NamedKey::PageDown => Some(Motion::PageDown),
                    _ => None,
                };
                if let Some(motion) = motion {
                    nw.note.move_cursor(fs, motion, shift);
                } else {
                    match named {
                        NamedKey::Backspace if word => {
                            nw.note.delete_word(fs, Motion::PreviousWord)
                        }
                        NamedKey::Delete if word => nw.note.delete_word(fs, Motion::NextWord),
                        NamedKey::Backspace => nw.note.edit(fs, Action::Backspace),
                        NamedKey::Delete => nw.note.edit(fs, Action::Delete),
                        NamedKey::Enter => nw.note.edit(fs, Action::Enter),
                        NamedKey::Tab if !command => nw.note.type_text(fs, "\t"),
                        NamedKey::Escape => nw.note.edit(fs, Action::Escape),
                        NamedKey::Space if !command => nw.note.type_text(fs, " "),
                        _ => moved = false,
                    }
                }
            }
            Key::Character(_) if command => match shortcut_letter(&event) {
                Some('a') => nw.note.select_all(),
                Some('b') => {
                    nw.note.format(note::Format::Bold);
                }
                Some('i') => {
                    nw.note.format(note::Format::Italic);
                }
                Some('u') => {
                    nw.note.format(note::Format::Underline);
                }
                Some('x') if shift => {
                    nw.note.format(note::Format::Strike);
                }
                Some('z') if shift => nw.note.redo(),
                Some('z') => nw.note.undo(),
                Some('y') if !mac => nw.note.redo(),
                Some('c') => clipboard_out = nw.note.copy().map(|t| (t, false)),
                // Cut removes the text only once the clipboard has it.
                Some('x') => clipboard_out = nw.note.copy().map(|t| (t, true)),
                Some('v') => paste = true,
                Some('q') => quit = true,
                Some('w') => close = true,
                Some('n') => new_note = true,
                Some('o') => {
                    moved = false;
                    if let Err(err) = cli::start(&["board"], None) {
                        nw.notice = Some((format!("Couldn't open the board: {err}"), true));
                        nw.window.request_redraw();
                    }
                }
                _ => moved = false,
            },
            _ => {
                let text = event.text.as_deref().unwrap_or("");
                if !text.is_empty() && !text.chars().any(|c| c.is_control()) {
                    nw.note.type_text(fs, text);
                } else {
                    moved = false;
                }
            }
        }

        if quit {
            self.quit(event_loop, Some(id));
            return;
        }
        if close {
            self.close_note(event_loop, id, false);
            return;
        }
        if new_note {
            self.new_note(event_loop, id);
            return;
        }
        if let Some((text, cut)) = clipboard_out {
            let copied = self.clipboard().is_some_and(|cb| cb.set_text(text).is_ok());
            if let Some(nw) = find(&mut self.notes, id) {
                if !copied {
                    nw.notice = Some((
                        "Couldn't use the clipboard, so nothing was copied.".into(),
                        true,
                    ));
                    nw.window.request_redraw();
                } else if cut {
                    nw.note.cut();
                }
            }
        }
        if paste {
            let pasted = self.clipboard().and_then(|cb| cb.get_text().ok());
            if let (Some(text), Some(nw)) = (pasted, find(&mut self.notes, id)) {
                nw.note.paste(&text);
            }
        }
        let Some(nw) = find(&mut self.notes, id) else {
            return;
        };
        if nw.note.revision() != before {
            nw.changed();
        } else if moved {
            nw.window.request_redraw();
        }
        if moved {
            nw.input_at = Some(Instant::now());
        }
    }

    fn handle_mouse_button(
        &mut self,
        event_loop: &ActiveEventLoop,
        id: WindowId,
        state: ElementState,
        button: MouseButton,
    ) {
        let Some(nw) = find(&mut self.notes, id) else {
            return;
        };
        if button != MouseButton::Left {
            return;
        }
        if state == ElementState::Released {
            nw.selecting = false;
            return;
        }
        let p = nw.mouse;
        if let Some(open) = nw.popup.take() {
            nw.window.request_redraw();
            if let Some(j) = nw.toolbar.choice_at(open, nw.width(), p) {
                nw.command(open.command(open.choices()[j]));
                return;
            }
            // A click on another tool opens that one; any other click only closes the row.
            if nw.toolbar.tool_at(p).is_none_or(|tool| tool == open) {
                return;
            }
        }
        if nw.in_close(p) {
            self.close_note(event_loop, id, false);
            return;
        }
        if nw.in_grip(p) {
            let _ = nw.window.drag_resize_window(ResizeDirection::SouthEast);
            return;
        }
        if let Some(tool) = nw.toolbar.tool_at(p) {
            if tool.choices().is_empty() {
                nw.command(tool.command(None));
            } else {
                nw.popup = Some(tool);
                nw.window.request_redraw();
            }
            return;
        }
        if nw.in_bar(p) {
            let _ = nw.window.drag_window();
            return;
        }
        let now = Instant::now();
        let count = match nw.last_click {
            Some((at, pos, n))
                if now.duration_since(at) < DOUBLE_CLICK
                    && (pos.x - p.x).abs() < 4.0
                    && (pos.y - p.y).abs() < 4.0 =>
            {
                n % 3 + 1
            }
            _ => 1,
        };
        nw.last_click = Some((now, p, count));
        let (x, y) = nw.to_text(p);
        let action = match count {
            1 => Action::Click { x, y },
            2 => Action::DoubleClick { x, y },
            _ => Action::TripleClick { x, y },
        };
        nw.note.pointer(&mut self.font_system, action);
        nw.selecting = true;
        nw.input_at = Some(now);
        nw.window.request_redraw();
    }

    fn handle_cursor_moved(&mut self, id: WindowId, position: PhysicalPosition<f64>) {
        let Some(nw) = find(&mut self.notes, id) else {
            return;
        };
        nw.mouse = position;
        if nw.selecting {
            let (x, y) = nw.to_text(position);
            nw.note
                .pointer(&mut self.font_system, Action::Drag { x, y });
            nw.window.request_redraw();
        }
        let hover = nw.hover_at(position);
        if hover != nw.hover {
            nw.hover = hover;
            nw.window.request_redraw();
        }
        let icon = if hover.is_some() {
            CursorIcon::Pointer
        } else if nw.in_popup(position) {
            CursorIcon::Default
        } else if nw.in_grip(position) {
            CursorIcon::SeResize
        } else if nw.in_close(position) {
            CursorIcon::Pointer
        } else if nw.in_bar(position) {
            CursorIcon::Move
        } else {
            CursorIcon::Text
        };
        nw.window.set_cursor(icon);
    }

    fn draw(&mut self, id: WindowId) {
        let Some(nw) = find(&mut self.notes, id) else {
            return;
        };
        let message = match (&nw.save_error, &nw.notice) {
            (Some(err), _) if nw.close_armed.is_some_and(|(_, c)| c == Closing::Hide) => Some(
                format!("{err}. Your text is still here; close again to close without saving."),
            ),
            (Some(err), _) if nw.close_armed.is_some() => Some(format!(
                "{err}. Your text is still here; press {QUIT_KEYS} again to quit without saving."
            )),
            (Some(err), _) => Some(err.clone()),
            (None, Some((notice, _))) => Some(notice.clone()),
            (None, None) => None,
        };
        // Under any notice (a conflict copy's must stay readable), never under this note's
        // own save error, which already says to press again.
        let message = if nw.quit_hint && nw.save_error.is_none() {
            let hint = format!(
                "Another note isn't saved. Press {QUIT_KEYS} again to quit without saving."
            );
            Some(match message {
                Some(message) => format!("{message}\n{hint}"),
                None => hint,
            })
        } else {
            message
        };
        let failing = nw.save_error.is_some();
        // A message goes in a strip under the toolbar that grows to fit it, never over the note.
        let mut bar_extra = 0.0;
        if let Some(text) = message.as_deref() {
            let width = nw.window.inner_size().width as f64 - nw.px(2.0 * PADDING);
            nw.label.set_size(Some(width.max(1.0) as f32), None);
            nw.label
                .set_text(text, &note::attrs(), Shaping::Advanced, None);
            nw.label.shape_until_scroll(&mut self.font_system, false);
            let lines = nw.label.layout_runs().count().max(1);
            bar_extra = (lines as f64 * nw.label.metrics().line_height as f64).round()
                + nw.px(PADDING / 2.0) * 2.0;
        }
        if bar_extra != nw.bar_extra {
            nw.bar_extra = bar_extra;
            nw.resize_text_area();
        }
        let close = nw.close_rect();
        let shown = nw.note.shown_style();
        let note_color = nw.note.color();
        let NoteWindow {
            window,
            surface,
            note,
            label,
            toolbar,
            popup,
            hover,
            scale,
            input_at,
            ..
        } = nw;
        let px = |logical: f64| (logical * *scale).round();
        let size = window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return;
        };
        if surface.resize(w, h).is_err() {
            return;
        }
        let Ok(mut frame) = surface.buffer_mut() else {
            return;
        };
        let mut canvas = Canvas {
            pixels: &mut frame,
            width: size.width,
            height: size.height,
        };
        let c = note_color.unwrap_or(toolbar::DEFAULT_NOTE);
        canvas.fill(rgb((c >> 16) as u8, (c >> 8) as u8, c as u8));
        let full = canvas.full();
        let tool_h = toolbar.height();
        let bar_h = tool_h + bar_extra as i32;
        canvas.blend_rect(0, 0, size.width, tool_h as u32, BAR_COLOR, full);
        if message.is_some() {
            let strip = if failing { ERROR_BAR } else { NOTICE_BAR };
            canvas.blend_rect(0, tool_h, size.width, bar_extra as u32, strip, full);
        }

        let fs = &mut self.font_system;
        toolbar.draw(
            &mut canvas,
            fs,
            &mut self.swash,
            shown,
            note_color,
            *hover,
            *popup,
            INK,
        );

        // A failed save is shown on the note itself, never only in a log.
        if message.is_some() {
            let label_color = if failing {
                Color::rgb(0xff, 0xff, 0xff)
            } else {
                MUTED
            };
            let top = tool_h + px(PADDING / 2.0) as i32;
            let left = px(PADDING) as i32;
            label.draw(fs, &mut self.swash, label_color, |x, y, w, h, c| {
                canvas.blend_rect(left + x, top + y, w, h, c, full);
            });
        }

        if !cfg!(target_os = "macos") {
            toolbar.draw_close(&mut canvas, fs, &mut self.swash, close, INK);

            // Resize grip: a triangle of dots in the bottom-right corner.
            let dot = px(2.0) as u32;
            let step = px(4.0) as i32;
            let right = size.width as i32 - px(5.0) as i32;
            let bottom = size.height as i32 - px(5.0) as i32;
            for (dx, dy) in [(0, 2), (1, 1), (2, 0), (0, 1), (1, 0), (0, 0)] {
                canvas.blend_rect(right - dx * step, bottom - dy * step, dot, dot, MUTED, full);
            }
        }

        // The note's text, clipped below the bar, with highlights drawn behind it.
        let tx = px(PADDING) as i32;
        let ty = bar_h + px(PADDING / 2.0) as i32;
        let clip = Clip {
            x0: 0,
            y0: bar_h,
            x1: size.width as i32,
            y1: size.height as i32,
        };
        note.editor().shape_as_needed(fs, true);
        note.highlights(|x, y, w, h, color| {
            let x0 = x.floor() as i32;
            let x1 = (x + w).ceil() as i32;
            canvas.blend_rect(
                tx + x0,
                ty + y as i32,
                (x1 - x0).max(0) as u32,
                h.ceil() as u32,
                toolbar::rgb_color(color),
                clip,
            );
        });
        note.editor().draw(
            fs,
            &mut self.swash,
            TEXT,
            TEXT,
            SELECTION,
            TEXT,
            |x, y, w, h, c| {
                canvas.blend_rect(tx + x, ty + y, w, h, c, clip);
            },
        );

        if let Some(tool) = *popup {
            toolbar.draw_popup(
                &mut canvas,
                fs,
                &mut self.swash,
                tool,
                shown,
                note_color,
                *hover,
            );
        }

        window.pre_present_notify();
        if frame.present().is_err() {
            return;
        }
        if let Some(at) = input_at.take()
            && self.timing
        {
            eprintln!("input to screen: {:?}", at.elapsed());
        }
        if !self.first_frame_done {
            self.first_frame_done = true;
            if self.timing || self.measure_startup {
                eprintln!("first frame on screen: {:?}", self.started.elapsed());
                if let Some(rss) = resident_memory_kb() {
                    eprintln!("memory in use: {rss} KB");
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn resident_memory_kb() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(not(target_os = "linux"))]
fn resident_memory_kb() -> Option<u64> {
    None
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if !std::mem::replace(&mut self.opened, true) {
            self.open_at_launch(event_loop);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.close_note(event_loop, id, true),
            WindowEvent::Resized(size) => {
                let Some(nw) = find(&mut self.notes, id) else {
                    return;
                };
                nw.resize_text_area();
                nw.window.request_redraw();
                if std::mem::take(&mut nw.refocus) {
                    nw.window.focus_window();
                }
                let logical: LogicalSize<f64> = size.to_logical(nw.window.scale_factor());
                // A minimized window reports no size; keep the last real one.
                if size != PhysicalSize::new(0, 0)
                    && nw.window.is_minimized() != Some(true)
                    && (logical.width, logical.height) != nw.size
                {
                    nw.size = (logical.width, logical.height);
                    self.layout_changed();
                }
            }
            WindowEvent::Moved(_) => {
                let Some(nw) = find(&mut self.notes, id) else {
                    return;
                };
                // Windows parks a minimized window far off screen; keep where it was.
                if nw.window.is_minimized() != Some(true)
                    && let Ok(p) = nw.window.outer_position()
                    && nw.position != Some((p.x, p.y))
                {
                    nw.position = Some((p.x, p.y));
                    self.layout_changed();
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(nw) = find(&mut self.notes, id) {
                    nw.scale = scale_factor;
                    nw.note
                        .relayout(&mut self.font_system, metrics(scale_factor));
                    nw.label.set_metrics(metrics(scale_factor * 0.8));
                    nw.toolbar = Toolbar::new(&mut self.font_system, scale_factor);
                    nw.resize_text_area();
                    nw.window.request_redraw();
                }
            }
            // macOS reports a window coming back from the Dock as visible again, often without
            // a resize.
            WindowEvent::Occluded(false) => {
                if let Some(nw) = find(&mut self.notes, id)
                    && std::mem::take(&mut nw.refocus)
                {
                    nw.window.focus_window();
                }
            }
            WindowEvent::Focused(true) => {
                if let Some(nw) = find(&mut self.notes, id) {
                    nw.refocus = false;
                }
                self.focus_order.retain(|w| *w != id);
                self.focus_order.push(id);
                self.reread(id);
            }
            WindowEvent::ModifiersChanged(mods) => self.modifiers = mods.state(),
            WindowEvent::KeyboardInput { event, .. } => self.handle_key(event_loop, id, event),
            WindowEvent::Ime(ime) => {
                let fs = &mut self.font_system;
                if let Some(nw) = find(&mut self.notes, id) {
                    match ime {
                        Ime::Preedit(text, _) => nw.composing = !text.is_empty(),
                        Ime::Commit(text) => {
                            nw.composing = false;
                            nw.note.type_text(fs, &text);
                            nw.input_at = Some(Instant::now());
                            nw.changed();
                        }
                        Ime::Enabled | Ime::Disabled => nw.composing = false,
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => self.handle_cursor_moved(id, position),
            WindowEvent::MouseInput { state, button, .. } => {
                self.handle_mouse_button(event_loop, id, state, button)
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if let Some(nw) = find(&mut self.notes, id) {
                    let line = metrics(nw.scale).line_height;
                    let pixels = match delta {
                        MouseScrollDelta::LineDelta(_, y) => -y * line * 3.0,
                        MouseScrollDelta::PixelDelta(p) => -p.y as f32,
                    };
                    nw.note
                        .pointer(&mut self.font_system, Action::Scroll { pixels });
                    nw.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                self.draw(id);
                if self.measure_startup {
                    self.quit(event_loop, None);
                }
            }
            _ => {}
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::SystemFonts(font_system) => {
                self.font_system = *font_system;
                self.swash = SwashCache::new();
                for nw in &mut self.notes {
                    nw.note.relayout(&mut self.font_system, metrics(nw.scale));
                    nw.label = Buffer::new(&mut self.font_system, metrics(nw.scale * 0.8));
                    nw.toolbar = Toolbar::new(&mut self.font_system, nw.scale);
                    nw.window.request_redraw();
                }
                if self.timing {
                    eprintln!("system fonts ready: {:?}", self.started.elapsed());
                }
            }
            UserEvent::TookOver => {
                // The copy that didn't answer has quit: from now on this one keeps the windows'
                // places, starting from what that copy last wrote.
                if !self.measure_startup {
                    self.layout = layout::load(&self.layout_path);
                    self.layout_written = self.layout.clone();
                    self.owns_layout = true;
                    self.layout_changed();
                }
            }
            UserEvent::Ask(call, answer) => self.answer(event_loop, call, &answer),
            UserEvent::Saved(result) => {
                let Some(i) = self.notes.iter().position(|nw| {
                    nw.path == result.path || result.conflict_copy.as_ref() == Some(&nw.path)
                }) else {
                    return;
                };
                if let Some(copy) = result.conflict_copy {
                    self.follow_copy(i, copy);
                }
                let nw = &mut self.notes[i];
                // A new note's first save gives it a file, and so a line in the layout.
                let first_save = note_name(&self.dir, &nw.path)
                    .is_some_and(|name| !self.layout_written.contains_key(&name));
                match result.result {
                    Ok(()) => {
                        nw.saved_revision = nw.saved_revision.max(result.revision);
                        nw.close_armed = None;
                        if nw.save_error.take().is_some() {
                            nw.window.request_redraw();
                            self.clear_quit_hints();
                        }
                    }
                    Err(err) => {
                        // Never fail quietly: show it on the note and keep trying.
                        nw.save_error = Some(format!("Not saved: {err}"));
                        nw.save_due.get_or_insert(Instant::now() + RETRY_DELAY);
                        nw.window.request_redraw();
                    }
                }
                if first_save {
                    self.layout_changed();
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        for i in 0..self.notes.len() {
            if self.notes[i].save_due.is_some_and(|at| now >= at) {
                self.save_now(i);
            }
        }
        if self.layout_due.is_some_and(|at| now >= at) {
            self.write_layout();
        }
        let next = self
            .notes
            .iter()
            .filter_map(|nw| nw.save_due)
            .chain(self.layout_due)
            .min();
        event_loop.set_control_flow(match next {
            Some(at) => ControlFlow::WaitUntil(at),
            // Nothing to do: sleep until the next input, using no processor time.
            None => ControlFlow::Wait,
        });
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        for i in 0..self.notes.len() {
            self.save_now(i);
        }
        // Quitting is already under way (logout, the system closing the app): nothing can
        // stop it, so a failure can't change anything. The open notes reopen next time.
        let _ = self.flush();
        self.write_layout();
        let _ = self.saver.flush_all();
    }
}

/// Whether holding a key down does it again and again: typing, deleting and moving do. Of the
/// Ctrl/Cmd shortcuts only undo, redo and paste do; a held Ctrl+Q must not count as closing
/// twice, nor a held Ctrl+W close every note. A held Escape only closes the open row of choices.
fn repeats(key: &Key, command: bool, shortcut: Option<char>) -> bool {
    match key {
        Key::Character(_) if command => matches!(shortcut, Some('z' | 'y' | 'v')),
        Key::Named(NamedKey::Escape) => false,
        _ => true,
    }
}

/// The letter of a Ctrl/Cmd shortcut. On layouts without Latin letters (Russian, Greek,
/// Arabic…) the key's position decides, so Ctrl+C still copies.
fn shortcut_letter(event: &KeyEvent) -> Option<char> {
    if let Key::Character(c) = &event.logical_key {
        let mut chars = c.chars();
        if let (Some(ch), None) = (chars.next(), chars.next())
            && ch.is_ascii_alphabetic()
        {
            return Some(ch.to_ascii_lowercase());
        }
    }
    let PhysicalKey::Code(code) = event.physical_key else {
        return None;
    };
    Some(match code {
        KeyCode::KeyA => 'a',
        KeyCode::KeyB => 'b',
        KeyCode::KeyC => 'c',
        KeyCode::KeyI => 'i',
        KeyCode::KeyN => 'n',
        KeyCode::KeyO => 'o',
        KeyCode::KeyP => 'p',
        KeyCode::KeyQ => 'q',
        KeyCode::KeyU => 'u',
        KeyCode::KeyV => 'v',
        KeyCode::KeyW => 'w',
        KeyCode::KeyX => 'x',
        KeyCode::KeyY => 'y',
        KeyCode::KeyZ => 'z',
        _ => return None,
    })
}

fn main() {
    let started = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = cli::run(&args) {
        std::process::exit(code);
    }
    if args.first().is_some_and(|a| a == "widget") {
        std::process::exit(widget::run(&args[1..]));
    }
    let measure = args.iter().any(|a| a == "--measure-startup");
    let asked = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["board", ..] => std::process::exit(board_window::run(started, measure)),
        ["open", name] => Request::Open(name.to_string()),
        ["new"] => Request::New,
        _ => Request::Show,
    };
    let activation = activation::from_launch();
    let dir = storage::notes_dir();
    // One running copy per notes folder; a later launch shows that copy's notes and quits.
    // `--measure-startup` opens a window every time, to be measured.
    let mut new_note = false;
    let mut waiting = None;
    let instance = if measure {
        None
    } else {
        let call = Call::new(asked.clone(), activation.clone());
        match instance::claim(&instance::state_dir(&dir), call) {
            Ok(instance::Instance::Shown) => return,
            Ok(instance::Instance::First(lock)) => Some(lock),
            Ok(instance::Instance::Unreachable(wait, err)) => {
                eprintln!("another copy is running but didn't answer ({err}); opening a new note");
                new_note = true;
                waiting = Some(wait);
                None
            }
            // Never keep someone from their note over this.
            Err(err) => {
                eprintln!("could not check for a running copy: {err}");
                None
            }
        }
    };
    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(event_loop) => event_loop,
        Err(err) => {
            eprintln!("could not start: {err}");
            std::process::exit(1);
        }
    };
    let proxy = event_loop.create_proxy();
    let took_over = event_loop.create_proxy();
    let deliver = move |call, answer| proxy.send_event(UserEvent::Ask(call, answer)).is_ok();
    let listening = match (&instance, waiting) {
        (Some(lock), _) => lock.listen(deliver),
        (None, Some(waiting)) => waiting.take_over(
            move || {
                let _ = took_over.send_event(UserEvent::TookOver);
            },
            deliver,
        ),
        (None, None) => Ok(()),
    };
    if let Err(err) = listening {
        eprintln!("could not listen for later launches: {err}");
    }
    let mut app = App::new(event_loop.create_proxy(), started, dir);
    app.only_new_note = new_note;
    app.asked = asked;
    app.activation = activation;
    // A measuring run, or a copy beside one that didn't answer (until it takes over), leaves
    // the windows' places to the copy that owns them.
    if new_note || measure {
        app.owns_layout = false;
    }
    if let Err(err) = event_loop.run_app(&mut app) {
        eprintln!("stopped with an error: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holding_a_key_repeats_edits_but_never_closes_or_toggles() {
        let letter = |c: &str| Key::Character(c.into());
        for named in [NamedKey::Backspace, NamedKey::Delete, NamedKey::ArrowLeft] {
            assert!(repeats(&Key::Named(named), false, None));
            assert!(repeats(&Key::Named(named), true, None));
        }
        assert!(repeats(&letter("q"), false, Some('q')));
        for c in ["z", "y", "v"] {
            assert!(repeats(&letter(c), true, c.chars().next()));
        }
        for c in ["q", "w", "n", "b", "i", "x"] {
            assert!(!repeats(&letter(c), true, c.chars().next()));
        }
    }
}
