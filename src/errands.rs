//! What the board has done outside its own window: notes opened in the app, deleted and put
//! back, the clipboard, and the slow things that run beside it. The window (`board_window`) and
//! the board that drops down (`drop_down`) share this.

use crate::board::{Artist, Ask, Board};
use crate::instance::{self, Call, Request};
use crate::trash::{self, Fallen};
use crate::{cli, fonts, motion, storage};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};
use winit::event_loop::EventLoopProxy;

/// What happened beside the board.
pub enum News {
    SystemFonts(Box<Artist>),
    LessMotion,
    /// The board was asked for again.
    Show(Sender<bool>),
    /// A note was moved to the deleted ones, or put back.
    Deleted(String, io::Result<Fallen>),
    Restored(PathBuf, io::Result<PathBuf>),
    /// What was written on the board is in its file, or couldn't be put there.
    Saved,
}

/// Takes news to the board from another thread, waking it up.
#[derive(Clone)]
pub enum Messenger {
    Window(EventLoopProxy<News>),
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    DropDown(crate::drop_down::Bell),
}

impl Messenger {
    /// False once the board is gone.
    pub fn tell(&self, news: News) -> bool {
        match self {
            Self::Window(proxy) => proxy.send_event(news).is_ok(),
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            Self::DropDown(bell) => bell.ring(news),
        }
    }
}

/// What the board has to do next.
pub enum Then {
    Nothing,
    Close,
    /// Answer whether it comes forward, and do so.
    Show(Sender<bool>),
}

pub struct Errands {
    dir: PathBuf,
    messenger: Messenger,
    clipboard: Option<arboard::Clipboard>,
    /// What was copied last, to keep it available after the board closes.
    copied: Option<String>,
    /// What may still be running: the board waits for it when it closes.
    busy: Vec<JoinHandle<()>>,
    fonts_asked: bool,
}

impl Errands {
    /// Also starts what every board needs done once it opens.
    pub fn new(dir: PathBuf, messenger: Messenger) -> Self {
        let (calm, old) = (messenger.clone(), dir.clone());
        let _ = thread::Builder::new().name("motion".into()).spawn(move || {
            if motion::wants_less() {
                calm.tell(News::LessMotion);
            }
            trash::clear_old(&old, SystemTime::now());
        });
        Self {
            dir,
            messenger,
            clipboard: None,
            copied: None,
            busy: Vec::new(),
            fonts_asked: false,
        }
    }

    /// Has the save thread of `board` wake it up.
    pub fn listen_to(&self, board: &Board) {
        let messenger = self.messenger.clone();
        board.wake_with(move || {
            messenger.tell(News::Saved);
        });
    }

    /// Runs `job` beside the board, which goes on drawing.
    fn beside(&mut self, job: impl FnOnce() -> Option<News> + Send + 'static) {
        let messenger = self.messenger.clone();
        self.busy.retain(|busy| !busy.is_finished());
        self.busy.push(thread::spawn(move || {
            if let Some(news) = job() {
                messenger.tell(news);
            }
        }));
    }

    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut()
    }

    /// Does what the board asked for; `Close` is left to the caller. A note that opens comes
    /// forward with `activation`.
    pub fn run(&mut self, board: &mut Board, ask: Option<Ask>, activation: Option<String>) -> Then {
        let Some(ask) = ask else { return Then::Nothing };
        let now = Instant::now();
        let dir = self.dir.clone();
        match ask {
            Ask::Close => return Then::Close,
            Ask::Open(path) => self.beside(move || {
                open_in_app(&dir, &path, activation);
                None
            }),
            Ask::Delete(name) => self.beside(move || {
                let result = delete(&dir, &name);
                Some(News::Deleted(name, result))
            }),
            Ask::Restore(path) => self.beside(move || {
                let result = trash::restore(&dir, &path);
                Some(News::Restored(path, result))
            }),
            Ask::Copy(text) => {
                let worked = self
                    .clipboard()
                    .is_some_and(|cb| cb.set_text(text.clone()).is_ok());
                if worked {
                    self.copied = Some(text);
                }
                board.copied(worked, now);
            }
            Ask::Paste => {
                let text = self.clipboard().and_then(|cb| cb.get_text().ok());
                board.stick(text, now);
            }
        }
        Then::Nothing
    }

    /// Passes on to the board what happened beside it.
    pub fn hear(&mut self, board: &mut Board, news: News) -> Then {
        match news {
            News::SystemFonts(fonts) => board.set_fonts(*fonts),
            News::LessMotion => board.calm = true,
            News::Show(answer) => return Then::Show(answer),
            News::Deleted(name, result) => {
                let ask = board.fell(&name, result, Instant::now());
                return self.run(board, ask, None);
            }
            News::Saved => board.tend(Instant::now()),
            News::Restored(from, result) => board.stuck_back(&from, result, Instant::now()),
        }
        Then::Nothing
    }

    /// Loads the system's fonts once the board has met a character that needs them.
    pub fn fetch_fonts(&mut self, board: &Board) {
        if board.wants_system_fonts() && !std::mem::replace(&mut self.fonts_asked, true) {
            let messenger = self.messenger.clone();
            let practice = board.practice();
            fonts::load_system_in_background(move |fonts| {
                messenger.tell(News::SystemFonts(Box::new(practice(fonts))));
            });
        }
    }

    /// Finishes everything once the board is off the screen. `lock` keeps the next board from
    /// opening until the notes are where they belong.
    pub fn finish(mut self, lock: Option<instance::Lock>) {
        for busy in self.busy.drain(..) {
            let _ = busy.join();
        }
        drop(lock);
        if let Some(text) = self.copied.take() {
            keep_copied(self.clipboard.take(), text);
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

/// Has the app open the note at `path`: the running copy, or else a new one.
fn open_in_app(dir: &Path, path: &Path, activation: Option<String>) {
    let name = path.strip_prefix(dir).unwrap_or(path).to_string_lossy();
    let name = name.replace('\\', "/");
    let call = Call::new(Request::Open(name.clone()), activation);
    if instance::ask(&instance::state_dir(dir), call.clone()).is_ok() {
        return;
    }
    if let Err(err) = cli::start(&["open", &name], call.activation.as_deref()) {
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
