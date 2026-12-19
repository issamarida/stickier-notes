#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! A sticky note that never loses what you write.

mod fonts;
mod note;
mod render;
mod storage;

use cosmic_text::{Action, Buffer, Color, Edit, FontSystem, Metrics, Motion, Shaping, SwashCache};
use note::Note;
use render::{Canvas, Clip, rgb};
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use storage::{SaveResult, Saver};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, ResizeDirection, Window, WindowId};

/// How long after the last change a note is saved.
const SAVE_DELAY: Duration = Duration::from_millis(300);
/// How long to wait before trying again after a failed save.
const RETRY_DELAY: Duration = Duration::from_secs(2);
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

const FONT_SIZE: f32 = 16.0;
const LINE_HEIGHT: f32 = 1.4;
const BAR_HEIGHT: f64 = 28.0;
const PADDING: f64 = 14.0;
const GRIP: f64 = 16.0;
const CLOSE_WIDTH: f64 = 32.0;

const NOTE_COLOR: u32 = rgb(0xff, 0xf3, 0x9e);
const BAR_COLOR: Color = Color::rgba(0x00, 0x00, 0x00, 0x14);
const ERROR_BAR: Color = Color::rgba(0xc6, 0x28, 0x28, 0xff);
const TEXT: Color = Color::rgb(0x20, 0x20, 0x20);
const MUTED: Color = Color::rgba(0x20, 0x20, 0x20, 0x90);
const SELECTION: Color = Color::rgba(0x3d, 0x7e, 0xe0, 0x55);

enum UserEvent {
    SystemFonts(Box<FontSystem>),
    Saved(SaveResult),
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
    label: Buffer,
    scale: f64,
    mouse: PhysicalPosition<f64>,
    selecting: bool,
    last_click: Option<(Instant, PhysicalPosition<f64>, u8)>,
    composing: bool,
    /// When the input being drawn arrived, to measure input-to-screen time.
    input_at: Option<Instant>,
}

struct App {
    started: Instant,
    font_system: FontSystem,
    swash: SwashCache,
    saver: Saver,
    note: Option<NoteWindow>,
    modifiers: ModifiersState,
    clipboard: Option<arboard::Clipboard>,
    measure_startup: bool,
    timing: bool,
    first_frame_done: bool,
}

fn metrics(scale: f64) -> Metrics {
    let size = FONT_SIZE * scale as f32;
    Metrics::new(size, (size * LINE_HEIGHT).round())
}

impl NoteWindow {
    fn px(&self, logical: f64) -> f64 {
        (logical * self.scale).round()
    }

    fn text_origin(&self) -> (f64, f64) {
        (
            self.px(PADDING),
            self.px(BAR_HEIGHT) + self.px(PADDING / 2.0),
        )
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
        p.y < self.px(BAR_HEIGHT)
    }

    fn in_close(&self, p: PhysicalPosition<f64>) -> bool {
        !cfg!(target_os = "macos")
            && self.in_bar(p)
            && p.x >= self.window.inner_size().width as f64 - self.px(CLOSE_WIDTH)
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
        self.save_due = Some(Instant::now() + SAVE_DELAY);
        self.window.request_redraw();
    }
}

impl App {
    fn new(proxy: EventLoopProxy<UserEvent>, started: Instant) -> Self {
        let saved = proxy.clone();
        let saver = Saver::spawn(move |result| {
            let _ = saved.send_event(UserEvent::Saved(result));
        });
        let fonts = proxy;
        fonts::load_system_in_background(move |fs| {
            let _ = fonts.send_event(UserEvent::SystemFonts(Box::new(fs)));
        });
        let args: Vec<String> = std::env::args().collect();
        Self {
            started,
            font_system: fonts::bundled(),
            swash: SwashCache::new(),
            saver,
            note: None,
            modifiers: ModifiersState::empty(),
            clipboard: None,
            measure_startup: args.iter().any(|a| a == "--measure-startup"),
            timing: std::env::var_os("STICKY_NOTE_TIMING").is_some(),
            first_frame_done: false,
        }
    }

    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut()
    }

    fn open_note(&mut self, event_loop: &ActiveEventLoop) {
        let dir = storage::notes_dir();
        let path = storage::pick_note(&dir);
        let (text, load_error) = match storage::load_text(&path) {
            Ok(text) => (text, None),
            // Never open a note we couldn't read as empty: the next save would erase it.
            Err(err) => {
                eprintln!("could not read {}: {err}", path.display());
                (String::new(), Some(err.to_string()))
            }
        };
        let path = if load_error.is_some() {
            storage::new_note_path(&dir)
        } else {
            path
        };

        let attributes = Window::default_attributes()
            .with_title("Sticky note")
            .with_inner_size(LogicalSize::new(320.0, 320.0))
            .with_min_inner_size(LogicalSize::new(160.0, 120.0));
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let attributes = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            attributes.with_name("sticky-note", "sticky-note")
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
                event_loop.exit();
                return;
            }
        };
        window.set_ime_allowed(true);
        let context = softbuffer::Context::new(window.clone()).expect("no drawing context");
        let surface = softbuffer::Surface::new(&context, window.clone()).expect("no surface");

        let scale = window.scale_factor();
        let note = Note::new(&mut self.font_system, metrics(scale), &text);
        let label = Buffer::new(&mut self.font_system, metrics(scale * 0.8));
        let mut note_window = NoteWindow {
            window,
            surface,
            note,
            path,
            save_due: None,
            saved_revision: 0,
            save_error: load_error.map(|e| format!("Couldn't open the last note: {e}")),
            label,
            scale,
            mouse: PhysicalPosition::new(0.0, 0.0),
            selecting: false,
            last_click: None,
            composing: false,
            input_at: None,
        };
        note_window.resize_text_area();
        note_window.window.request_redraw();
        self.note = Some(note_window);
    }

    /// Sends the note to the save thread if it changed since the last save.
    fn save_now(&mut self) {
        let Some(nw) = self.note.as_mut() else { return };
        nw.save_due = None;
        if nw.note.revision() == nw.saved_revision {
            return;
        }
        let text = nw.note.text();
        // Don't create a file for a note that never had any text.
        if text.is_empty() && !nw.path.exists() {
            nw.saved_revision = nw.note.revision();
            return;
        }
        self.saver.save(nw.path.clone(), text, nw.note.revision());
    }

    fn quit(&mut self, event_loop: &ActiveEventLoop) {
        self.save_now();
        self.saver.flush();
        event_loop.exit();
    }

    fn handle_key(&mut self, event_loop: &ActiveEventLoop, event: KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        let mods = self.modifiers;
        let command = if cfg!(target_os = "macos") {
            mods.super_key()
        } else {
            mods.control_key()
        };
        // The key that jumps by word: Option on macOS, Ctrl elsewhere.
        let word = if cfg!(target_os = "macos") {
            mods.alt_key()
        } else {
            mods.control_key()
        };
        let shift = mods.shift_key();
        let fs = &mut self.font_system;
        let Some(nw) = self.note.as_mut() else { return };
        if nw.composing {
            return;
        }
        let before = nw.note.revision();
        let mac = cfg!(target_os = "macos");
        let mut moved = true;
        let mut clipboard_out = None;
        let mut paste = false;
        let mut quit = false;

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
            Key::Character(c) if command => match c.to_lowercase().as_str() {
                "a" => nw.note.select_all(),
                "z" if shift => nw.note.redo(),
                "z" => nw.note.undo(),
                "y" if !mac => nw.note.redo(),
                "c" => clipboard_out = nw.note.copy(),
                "x" => clipboard_out = nw.note.cut(),
                "v" => paste = true,
                "q" => quit = true,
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
            self.quit(event_loop);
            return;
        }
        if let Some(text) = clipboard_out
            && let Some(cb) = self.clipboard()
        {
            let _ = cb.set_text(text);
        }
        if paste {
            let pasted = self.clipboard().and_then(|cb| cb.get_text().ok());
            if let (Some(text), Some(nw)) = (pasted, self.note.as_mut()) {
                nw.note.paste(&text);
            }
        }
        let Some(nw) = self.note.as_mut() else { return };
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
        state: ElementState,
        button: MouseButton,
    ) {
        let Some(nw) = self.note.as_mut() else { return };
        if button != MouseButton::Left {
            return;
        }
        if state == ElementState::Released {
            nw.selecting = false;
            return;
        }
        let p = nw.mouse;
        if nw.in_close(p) {
            self.quit(event_loop);
            return;
        }
        if nw.in_grip(p) {
            let _ = nw.window.drag_resize_window(ResizeDirection::SouthEast);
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

    fn handle_cursor_moved(&mut self, position: PhysicalPosition<f64>) {
        let Some(nw) = self.note.as_mut() else { return };
        nw.mouse = position;
        if nw.selecting {
            let (x, y) = nw.to_text(position);
            nw.note
                .pointer(&mut self.font_system, Action::Drag { x, y });
            nw.window.request_redraw();
        }
        let icon = if nw.in_grip(position) {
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

    fn draw(&mut self) {
        let Some(nw) = self.note.as_mut() else { return };
        let NoteWindow {
            window,
            surface,
            note,
            label,
            scale,
            save_error,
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
        canvas.fill(NOTE_COLOR);
        let full = canvas.full();
        let bar_h = px(BAR_HEIGHT) as i32;
        let failing = save_error.is_some();
        canvas.blend_rect(
            0,
            0,
            size.width,
            bar_h as u32,
            if failing { ERROR_BAR } else { BAR_COLOR },
            full,
        );

        let fs = &mut self.font_system;
        let label_color = if failing {
            Color::rgb(0xff, 0xff, 0xff)
        } else {
            MUTED
        };

        // A failed save is shown on the note itself, never only in a log.
        if let Some(err) = save_error.as_deref() {
            let width = size.width as f32 - px(PADDING + CLOSE_WIDTH) as f32;
            label.set_size(Some(width.max(1.0)), Some(bar_h as f32));
            label.set_text(err, &note::attrs(), Shaping::Advanced, None);
            let top = (bar_h - label.metrics().line_height as i32) / 2;
            let left = px(PADDING) as i32;
            label.draw(fs, &mut self.swash, label_color, |x, y, w, h, c| {
                canvas.blend_rect(left + x, top + y, w, h, c, full);
            });
        }

        if !cfg!(target_os = "macos") {
            let mut close = Buffer::new(fs, metrics(*scale * 1.1));
            close.set_text("×", &note::attrs(), Shaping::Advanced, None);
            let cw = px(CLOSE_WIDTH) as i32;
            let left = size.width as i32 - cw / 2 - px(5.0) as i32;
            let top = (bar_h - close.metrics().line_height as i32) / 2;
            close.draw(fs, &mut self.swash, label_color, |x, y, w, h, c| {
                canvas.blend_rect(left + x, top + y, w, h, c, full);
            });

            // Resize grip: a triangle of dots in the bottom-right corner.
            let dot = px(2.0) as u32;
            let step = px(4.0) as i32;
            let right = size.width as i32 - px(5.0) as i32;
            let bottom = size.height as i32 - px(5.0) as i32;
            for (dx, dy) in [(0, 2), (1, 1), (2, 0), (0, 1), (1, 0), (0, 0)] {
                canvas.blend_rect(right - dx * step, bottom - dy * step, dot, dot, MUTED, full);
            }
        }

        // The note's text, clipped below the bar.
        let tx = px(PADDING) as i32;
        let ty = bar_h + px(PADDING / 2.0) as i32;
        let clip = Clip {
            x0: 0,
            y0: bar_h,
            x1: size.width as i32,
            y1: size.height as i32,
        };
        let editor = note.editor();
        editor.shape_as_needed(fs, true);
        editor.draw(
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
        if self.note.is_none() {
            self.open_note(event_loop);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.quit(event_loop),
            WindowEvent::Resized(_) => {
                if let Some(nw) = self.note.as_mut() {
                    nw.resize_text_area();
                    nw.window.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(nw) = self.note.as_mut() {
                    nw.scale = scale_factor;
                    nw.note
                        .editor()
                        .with_buffer_mut(|b| b.set_metrics(metrics(scale_factor)));
                    nw.label.set_metrics(metrics(scale_factor * 0.8));
                    nw.resize_text_area();
                    nw.window.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(mods) => self.modifiers = mods.state(),
            WindowEvent::KeyboardInput { event, .. } => self.handle_key(event_loop, event),
            WindowEvent::Ime(ime) => {
                let fs = &mut self.font_system;
                if let Some(nw) = self.note.as_mut() {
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
            WindowEvent::CursorMoved { position, .. } => self.handle_cursor_moved(position),
            WindowEvent::MouseInput { state, button, .. } => {
                self.handle_mouse_button(event_loop, state, button)
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if let Some(nw) = self.note.as_mut() {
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
                self.draw();
                if self.measure_startup {
                    self.quit(event_loop);
                }
            }
            _ => {}
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::SystemFonts(font_system) => {
                self.font_system = *font_system;
                self.swash = SwashCache::new();
                if let Some(nw) = self.note.as_mut() {
                    nw.note.relayout(&mut self.font_system);
                    nw.label = Buffer::new(&mut self.font_system, metrics(nw.scale * 0.8));
                    nw.window.request_redraw();
                }
                if self.timing {
                    eprintln!("system fonts ready: {:?}", self.started.elapsed());
                }
            }
            UserEvent::Saved(result) => {
                let Some(nw) = self.note.as_mut() else { return };
                if result.path != nw.path {
                    return;
                }
                match result.result {
                    Ok(()) => {
                        nw.saved_revision = nw.saved_revision.max(result.revision);
                        if nw.save_error.take().is_some() {
                            nw.window.request_redraw();
                        }
                    }
                    Err(err) => {
                        // Never fail quietly: show it on the note and keep trying.
                        nw.save_error = Some(format!("Not saved: {err}"));
                        nw.save_due.get_or_insert(Instant::now() + RETRY_DELAY);
                        nw.window.request_redraw();
                    }
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let due = self.note.as_ref().and_then(|nw| nw.save_due);
        match due {
            Some(at) if Instant::now() >= at => {
                self.save_now();
                event_loop.set_control_flow(ControlFlow::Wait);
            }
            Some(at) => event_loop.set_control_flow(ControlFlow::WaitUntil(at)),
            // Nothing to do: sleep until the next input, using no processor time.
            None => event_loop.set_control_flow(ControlFlow::Wait),
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.save_now();
        self.saver.flush();
    }
}

fn main() {
    let started = Instant::now();
    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(event_loop) => event_loop,
        Err(err) => {
            eprintln!("could not start: {err}");
            std::process::exit(1);
        }
    };
    let mut app = App::new(event_loop.create_proxy(), started);
    if let Err(err) = event_loop.run_app(&mut app) {
        eprintln!("stopped with an error: {err}");
    }
}
