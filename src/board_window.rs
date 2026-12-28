//! The board in a window of its own, on every system: `stickier-notes board`.
//!
//! It is a separate, short-lived process, so nothing of it stays in memory while it is closed.
//! Notes open in the app: the board asks the running copy, or starts one.

use crate::board::{Ask, Board, Next, Press, Spot, pins_path};
use crate::instance::{self, Instance, Request};
use crate::render::Canvas;
use crate::trash::{self, Fallen};
use crate::{cli, fonts, ink, motion, storage};
use cosmic_text::FontSystem;
use std::io;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, ResizeDirection, Window, WindowId};

const SIZE: (f64, f64) = (1180.0, 760.0);
const MIN_SIZE: (f64, f64) = (420.0, 380.0);
/// How wide the edge is that resizes the window, in logical pixels.
const EDGE: f64 = 6.0;
/// The frame is wider at the top on macOS, for the window's buttons.
const TOP: f32 = if cfg!(target_os = "macos") {
    28.0
} else {
    ink::FRAME
};

enum Event {
    SystemFonts(Box<FontSystem>),
    LessMotion,
    /// The board was asked for again.
    Show(Sender<bool>),
    /// A note was moved to the deleted ones, or put back.
    Deleted(String, io::Result<Fallen>),
    Restored(PathBuf, io::Result<PathBuf>),
}

struct App {
    started: Instant,
    dir: PathBuf,
    proxy: EventLoopProxy<Event>,
    shown: Option<Shown>,
    modifiers: ModifiersState,
    clipboard: Option<arboard::Clipboard>,
    /// Deletes and restores that may still be running: the board waits for them when it closes.
    moves: Vec<JoinHandle<()>>,
    /// What was copied last, to keep it available after the board closes.
    copied: Option<String>,
    fonts_asked: bool,
    composing: bool,
    timing: bool,
    measure: bool,
    first_frame_done: bool,
}

struct Shown {
    window: Rc<Window>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    board: Board,
    mouse: PhysicalPosition<f64>,
    pressed: Option<Spot>,
    focused: bool,
    input_at: Option<Instant>,
}

/// Shows the board until it is closed, and returns the exit code. When a board is open already,
/// it comes forward, or closes if it was in front: the same key opens and closes it.
pub fn run(started: Instant, measure: bool) -> i32 {
    let dir = storage::notes_dir();
    let state = instance::state_dir(&dir).join("board");
    let lock = match instance::claim(&state, &Request::Show) {
        Ok(Instance::First(lock)) => Some(lock),
        Ok(Instance::Shown) => return 0,
        Ok(Instance::Unreachable(_, err)) => {
            eprintln!("the board is open already, but doesn't answer: {err}");
            return 1;
        }
        Err(err) => {
            eprintln!("could not check for an open board: {err}");
            None
        }
    };
    let event_loop = match EventLoop::<Event>::with_user_event().build() {
        Ok(event_loop) => event_loop,
        Err(err) => {
            eprintln!("could not open a window: {err}");
            return 1;
        }
    };
    if let Some(lock) = &lock {
        let show = event_loop.create_proxy();
        let listening = lock.listen(move |_, answer| show.send_event(Event::Show(answer)).is_ok());
        if let Err(err) = listening {
            eprintln!("opening the board again won't find this one: {err}");
        }
    }
    let calm = event_loop.create_proxy();
    let old = dir.clone();
    let _ = std::thread::Builder::new()
        .name("motion".into())
        .spawn(move || {
            if motion::wants_less() {
                let _ = calm.send_event(Event::LessMotion);
            }
            trash::clear_old(&old, SystemTime::now());
        });
    let mut app = App {
        started,
        dir,
        proxy: event_loop.create_proxy(),
        shown: None,
        modifiers: ModifiersState::empty(),
        clipboard: None,
        moves: Vec::new(),
        copied: None,
        fonts_asked: false,
        composing: false,
        timing: std::env::var_os("STICKIER_NOTES_TIMING").is_some(),
        measure,
        first_frame_done: false,
    };
    let result = event_loop.run_app(&mut app);
    app.shown = None;
    for busy in app.moves.drain(..) {
        let _ = busy.join();
    }
    // The next board may open from here on.
    drop(lock);
    if let Some(text) = app.copied.take() {
        keep_copied(app.clipboard.take(), text);
    }
    match result {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

/// On Linux, what a program copied is gone when the program ends, unless the desktop keeps it.
/// KDE does; elsewhere this process stays, without a window, until something else is copied.
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn keep_copied(clipboard: Option<arboard::Clipboard>, text: String) {
    use arboard::SetExtLinux;
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let Some(mut clipboard) = clipboard else {
        return;
    };
    if desktop.contains("KDE") || clipboard.get_text().ok().as_ref() != Some(&text) {
        return;
    }
    let _ = clipboard.set().wait().text(text);
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
fn keep_copied(_clipboard: Option<arboard::Clipboard>, _text: String) {}

/// Has the app open the note at `path`, or a new one: the running copy, or else a new one.
fn open_in_app(dir: &Path, path: Option<&Path>) {
    let request = match path {
        None => Request::New,
        Some(path) => {
            let name = path.strip_prefix(dir).unwrap_or(path).to_string_lossy();
            Request::Open(name.replace('\\', "/"))
        }
    };
    if instance::ask(&instance::state_dir(dir), &request).is_ok() {
        return;
    }
    let args: &[&str] = match &request {
        Request::Open(name) => &["open", name],
        _ => &["new"],
    };
    if let Err(err) = cli::start(args) {
        eprintln!("could not start Stickier Notes: {err}");
    }
}

/// Moves the note `name` to the deleted ones. If the app runs, it does that, because it may have
/// the note open with changes that aren't saved yet. Otherwise it is kept from starting
/// meanwhile.
fn delete(dir: &Path, name: &str) -> io::Result<Fallen> {
    let state = instance::state_dir(dir);
    let started = Instant::now();
    loop {
        if let Some(_alone) = instance::alone(&state)? {
            return trash::delete(dir, name);
        }
        let asked = instance::ask(&state, &Request::Delete(name.to_string()));
        // The app may quit right after, with its last window, before its answer gets here. So
        // the file tells how it went.
        if storage::note_named(dir, name).is_none() {
            let gone = || io::Error::new(io::ErrorKind::NotFound, "that note is gone");
            return trash::last_named(dir, name).ok_or_else(gone);
        }
        if started.elapsed() > Duration::from_secs(2) {
            return Err(asked
                .err()
                .unwrap_or_else(|| io::Error::other("the app kept the note")));
        }
        thread::sleep(Duration::from_millis(40));
    }
}

impl App {
    /// Runs `job` beside the window, which goes on drawing.
    fn beside(&mut self, job: impl FnOnce() -> Event + Send + 'static) {
        let proxy = self.proxy.clone();
        self.moves.retain(|busy| !busy.is_finished());
        self.moves.push(thread::spawn(move || {
            let _ = proxy.send_event(job());
        }));
    }

    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut()
    }

    fn open_window(&mut self, event_loop: &ActiveEventLoop) -> Option<Shown> {
        let monitor = event_loop
            .primary_monitor()
            .or_else(|| event_loop.available_monitors().next());
        let fits = monitor.map(|m| m.size().to_logical::<f64>(m.scale_factor()));
        let size = fits.filter(|s| s.width > MIN_SIZE.0).map_or(SIZE, |s| {
            (SIZE.0.min(s.width * 0.94), SIZE.1.min(s.height * 0.86))
        });
        let attributes = Window::default_attributes()
            .with_title("Stickier Notes board")
            .with_inner_size(LogicalSize::new(size.0, size.1))
            .with_min_inner_size(LogicalSize::new(MIN_SIZE.0, MIN_SIZE.1));
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let attributes = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            attributes.with_name(cli::APP_ID, "stickier-notes")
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
        let size = window.inner_size();
        let board = Board::new(
            self.dir.clone(),
            pins_path(&self.dir),
            fonts::bundled(),
            window.scale_factor() as f32,
            (size.width, size.height),
            TOP,
        );
        window.request_redraw();
        Some(Shown {
            window,
            surface,
            board,
            mouse: PhysicalPosition::new(-1.0, -1.0),
            pressed: None,
            focused: false,
            input_at: None,
        })
    }

    /// Does what the board asked for.
    fn act(&mut self, event_loop: &ActiveEventLoop, ask: Option<Ask>) {
        let Some(ask) = ask else { return };
        let now = Instant::now();
        match ask {
            Ask::Close => event_loop.exit(),
            Ask::Open(path) => open_in_app(&self.dir, Some(&path)),
            Ask::New => open_in_app(&self.dir, None),
            Ask::Delete(name) => {
                let dir = self.dir.clone();
                self.beside(move || {
                    let result = delete(&dir, &name);
                    Event::Deleted(name, result)
                });
            }
            Ask::Restore(path) => {
                let dir = self.dir.clone();
                self.beside(move || {
                    let result = trash::restore(&dir, &path);
                    Event::Restored(path, result)
                });
            }
            Ask::Copy(text) => {
                let worked = self
                    .clipboard()
                    .is_some_and(|cb| cb.set_text(text.clone()).is_ok());
                if worked {
                    self.copied = Some(text);
                }
                if let Some(shown) = &mut self.shown {
                    shown.board.copied(worked, now);
                }
            }
            Ask::Paste => {
                let text = self.clipboard().and_then(|cb| cb.get_text().ok());
                if let Some(shown) = &mut self.shown {
                    shown.board.stick(text, now);
                }
            }
        }
    }

    fn draw(&mut self) {
        let Some(shown) = &mut self.shown else { return };
        let size = shown.window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return;
        };
        if shown.surface.resize(w, h).is_err() {
            return;
        }
        let Ok(mut frame) = shown.surface.buffer_mut() else {
            return;
        };
        let age = frame.age();
        let started = Instant::now();
        let drawn = shown.board.draw(
            &mut Canvas {
                pixels: &mut frame,
                width: size.width,
                height: size.height,
            },
            age,
            started,
        );
        let took = started.elapsed();
        let damage: Vec<softbuffer::Rect> = drawn
            .iter()
            .filter_map(|&(x0, y0, x1, y1)| {
                Some(softbuffer::Rect {
                    x: x0.max(0) as u32,
                    y: y0.max(0) as u32,
                    width: NonZeroU32::new((x1 - x0.max(0)) as u32)?,
                    height: NonZeroU32::new((y1 - y0.max(0)) as u32)?,
                })
            })
            .collect();
        if !damage.is_empty() {
            shown.window.pre_present_notify();
            if frame.present_with_damage(&damage).is_err() {
                shown.board.redraw_all();
                return;
            }
        }
        if self.timing
            && let Some(at) = shown.input_at.take()
        {
            eprintln!("input to screen: {:?}, drawing {took:?}", at.elapsed());
        }
        if !std::mem::replace(&mut self.first_frame_done, true) && (self.timing || self.measure) {
            eprintln!("first frame on screen: {:?}", self.started.elapsed());
            if let Some(rss) = crate::resident_memory_kb() {
                eprintln!("memory in use: {rss} KB");
            }
        }
        if shown.board.wants_system_fonts() && !std::mem::replace(&mut self.fonts_asked, true) {
            let proxy = self.proxy.clone();
            fonts::load_system_in_background(move |fonts| {
                let _ = proxy.send_event(Event::SystemFonts(Box::new(fonts)));
            });
        }
    }

    fn key(&mut self, event_loop: &ActiveEventLoop, event: KeyEvent) {
        if event.state != ElementState::Pressed || self.composing {
            return;
        }
        let mods = self.modifiers;
        let command = if cfg!(target_os = "macos") {
            mods.super_key()
        } else {
            mods.control_key()
        };
        let Some(shown) = &mut self.shown else { return };
        let now = Instant::now();
        let ask = if command && let Key::Character(_) = &event.logical_key {
            match crate::shortcut_letter(&event) {
                // The key that opened the board also closes it.
                Some('w' | 'q' | 'o') if !event.repeat => Some(Ask::Close),
                Some('c') if !event.repeat => shown.board.press(Press::Copy, now),
                Some('v') if !event.repeat => shown.board.press(Press::Paste, now),
                Some('n') if !event.repeat => shown.board.press(Press::New, now),
                Some('p') if !event.repeat => shown.board.press(Press::Pin, now),
                Some('z') if !event.repeat => shown.board.press(Press::Undo, now),
                _ => return,
            }
        } else {
            match press_for(&event, command, command || mods.alt_key(), mods.shift_key()) {
                // Held down, these would act on one note after another.
                Some(Press::Enter | Press::Escape | Press::Delete) if event.repeat => return,
                Some(press) => shown.board.press(press, now),
                None => return,
            }
        };
        shown.input_at = Some(now);
        shown.window.request_redraw();
        self.act(event_loop, ask);
    }

    fn mouse_button(&mut self, event_loop: &ActiveEventLoop, state: ElementState) {
        let Some(shown) = &mut self.shown else { return };
        let at = (shown.mouse.x as f32, shown.mouse.y as f32);
        let now = Instant::now();
        if state == ElementState::Pressed {
            if let Some(edge) = shown.edge() {
                let _ = shown.window.drag_resize_window(edge);
                return;
            }
            let spot = shown.board.spot(at);
            if spot == Spot::Frame {
                let _ = shown.window.drag_window();
                return;
            }
            shown.pressed = Some(spot);
            return;
        }
        // A click counts when it is let go where it began.
        if shown.pressed.take() != Some(shown.board.spot(at)) {
            return;
        }
        let ask = shown.board.click(at, now);
        shown.input_at = Some(now);
        shown.window.request_redraw();
        self.act(event_loop, ask);
    }
}

impl Shown {
    /// The window edge under the pointer, if any.
    fn edge(&self) -> Option<ResizeDirection> {
        if cfg!(target_os = "macos") {
            return None;
        }
        let size = self.window.inner_size();
        let edge = EDGE * self.window.scale_factor();
        let left = self.mouse.x < edge;
        let right = self.mouse.x >= size.width as f64 - edge;
        let top = self.mouse.y < edge;
        let bottom = self.mouse.y >= size.height as f64 - edge;
        Some(match (left, right, top, bottom) {
            (true, _, true, _) => ResizeDirection::NorthWest,
            (_, true, true, _) => ResizeDirection::NorthEast,
            (true, _, _, true) => ResizeDirection::SouthWest,
            (_, true, _, true) => ResizeDirection::SouthEast,
            (true, ..) => ResizeDirection::West,
            (_, true, ..) => ResizeDirection::East,
            (_, _, true, _) => ResizeDirection::North,
            (_, _, _, true) => ResizeDirection::South,
            _ => return None,
        })
    }

    fn cursor(&self) -> CursorIcon {
        if let Some(edge) = self.edge() {
            return edge.into();
        }
        match self.board.spot((self.mouse.x as f32, self.mouse.y as f32)) {
            Spot::Frame | Spot::Wall => CursorIcon::Default,
            _ => CursorIcon::Pointer,
        }
    }
}

/// What a key means to the board, apart from the Ctrl and Cmd shortcuts.
fn press_for(event: &KeyEvent, command: bool, word: bool, shift: bool) -> Option<Press> {
    Some(match &event.logical_key {
        Key::Named(named) => match named {
            // A Mac's own key for deleting a file; Option+Backspace deletes a word there.
            NamedKey::Backspace if cfg!(target_os = "macos") && command => Press::Delete,
            NamedKey::Backspace if word => Press::BackWord,
            NamedKey::Delete => Press::Delete,
            NamedKey::Backspace => Press::Backspace,
            NamedKey::Enter => Press::Enter,
            NamedKey::Escape => Press::Escape,
            NamedKey::ArrowLeft => Press::Left,
            NamedKey::ArrowRight => Press::Right,
            NamedKey::Tab if shift => Press::Left,
            NamedKey::Tab => Press::Right,
            NamedKey::ArrowUp => Press::Up,
            NamedKey::ArrowDown => Press::Down,
            NamedKey::PageUp => Press::PageUp,
            NamedKey::PageDown => Press::PageDown,
            NamedKey::Home => Press::Home,
            NamedKey::End => Press::End,
            NamedKey::Space => Press::Text(" ".into()),
            _ => return None,
        },
        _ => {
            let text = event.text.as_deref()?;
            if text.is_empty() || text.chars().any(char::is_control) {
                return None;
            }
            Press::Text(text.to_string())
        }
    })
}

impl ApplicationHandler<Event> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.shown.is_none() {
            self.shown = self.open_window(event_loop);
            if self.shown.is_none() {
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(shown) = &mut self.shown else { return };
        let now = Instant::now();
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                let scale = shown.window.scale_factor() as f32;
                if size.width > 0 && size.height > 0 {
                    shown.board.resize((size.width, size.height), scale);
                }
                shown.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                let size = shown.window.inner_size();
                shown
                    .board
                    .resize((size.width.max(1), size.height.max(1)), scale_factor as f32);
                shown.window.request_redraw();
            }
            WindowEvent::Focused(focused) => {
                // Notes may have changed while another window was in front.
                if focused && !shown.focused && self.first_frame_done {
                    shown.board.reload(now);
                    shown.window.request_redraw();
                }
                shown.focused = focused;
            }
            WindowEvent::ModifiersChanged(mods) => self.modifiers = mods.state(),
            WindowEvent::KeyboardInput { event, .. } => self.key(event_loop, event),
            WindowEvent::Ime(ime) => match ime {
                Ime::Preedit(text, _) => self.composing = !text.is_empty(),
                Ime::Commit(text) => {
                    self.composing = false;
                    shown.board.press(Press::Text(text), now);
                    shown.window.request_redraw();
                }
                Ime::Enabled | Ime::Disabled => self.composing = false,
            },
            WindowEvent::CursorMoved { position, .. } => {
                shown.mouse = position;
                shown
                    .board
                    .point(Some((position.x as f32, position.y as f32)));
                shown.window.set_cursor(shown.cursor());
                shown.window.request_redraw();
            }
            WindowEvent::CursorLeft { .. } => {
                shown.pressed = None;
                shown.board.point(None);
                shown.window.request_redraw();
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => self.mouse_button(event_loop, state),
            WindowEvent::MouseWheel { delta, .. } => {
                match delta {
                    MouseScrollDelta::LineDelta(_, y) => {
                        let step = shown.board.wheel_step();
                        shown.board.scroll_by(-y * step, true);
                    }
                    MouseScrollDelta::PixelDelta(p) => {
                        shown.board.scroll_by(-p.y as f32, false);
                    }
                }
                shown.input_at = Some(now);
                shown.window.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                self.draw();
                if self.measure {
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: Event) {
        let Some(shown) = &mut self.shown else { return };
        match event {
            Event::SystemFonts(fonts) => shown.board.set_fonts(*fonts),
            Event::LessMotion => shown.board.calm = true,
            Event::Deleted(name, result) => {
                let ask = shown.board.fell(&name, result, Instant::now());
                shown.window.request_redraw();
                return self.act(event_loop, ask);
            }
            Event::Restored(from, result) => {
                shown.board.stuck_back(&from, result, Instant::now());
            }
            Event::Show(answer) => {
                if answer.send(true).is_err() {
                    return;
                }
                if shown.focused {
                    event_loop.exit();
                    return;
                }
                shown.window.set_minimized(false);
                shown.window.focus_window();
                #[cfg(any(target_os = "linux", target_os = "freebsd"))]
                shown
                    .window
                    .request_user_attention(Some(winit::window::UserAttentionType::Informational));
            }
        }
        shown.window.request_redraw();
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(shown) = &self.shown else { return };
        event_loop.set_control_flow(match shown.board.next() {
            Next::Frame => {
                shown.window.request_redraw();
                ControlFlow::Wait
            }
            Next::At(at) if at <= Instant::now() => {
                shown.window.request_redraw();
                ControlFlow::Wait
            }
            Next::At(at) => ControlFlow::WaitUntil(at),
            // Nothing moves: sleep until the next input, using no processor time.
            Next::Idle => ControlFlow::Wait,
        });
    }
}
