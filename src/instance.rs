//! One running copy per notes folder.
//!
//! Each launch opens the notes that were open last time, so a second copy (started from the
//! menu while the first runs, or at login and again by hand) would open the same files. No text
//! would be lost, since saves never replace a version written elsewhere, but the notes would
//! split into conflict copies. So the first copy holds a lock for its notes folder, and a later
//! launch asks it to bring its notes forward, then quits.
//!
//! The lock is a file held for as long as the copy runs; the system drops it when the process
//! ends, even after a crash. The running copy listens on a loopback port and writes the port, a
//! random token and its process id to a second file (Windows won't let another process read a
//! locked one). A later launch sends its `Request` with that token; the running copy's window answers `ok`
//! when it agrees to come forward (it moves right after), or `busy` when it can't (it is
//! quitting). Both files live in a folder of this machine named after the notes folder (the
//! per-login runtime folder on Linux, the local app data folder elsewhere), so a notes folder
//! that a sync tool shares between machines never carries them, and cache cleaners leave them
//! alone (on Linux their sticky bit asks the system to keep them, as the XDG spec allows).
//!
//! On Wayland a program may only bring its window forward with a token from the one the person
//! just used, so a launch passes on the token it was started with.
//!
//! A copy that got no answer opens a new note and waits for the lock, so it becomes the running
//! copy as soon as the silent one quits, and the launch after that finds it.

use std::fs::{self, File};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

/// How long a later launch keeps starting new tries: the running copy may have taken the lock a
/// moment ago and not yet written its port, or be finishing its last save before it quits. A
/// try started just before then can take another 1.8 s, so a launch waits up to about 5 s.
const REACH_FOR: Duration = Duration::from_secs(3);
/// How long the running copy's window has to answer a `show`.
const SHOW_TIMEOUT: Duration = Duration::from_secs(1);

/// What a launch asks of the running copy. On the wire: `show <token>`, `new <token>`,
/// `open <token> <name>` or `delete <token> <name>`, where the name may hold spaces, all after
/// `with <activation> ` if there is one (see `Call`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Bring the open notes forward.
    Show,
    /// Open a new, empty note.
    New,
    /// Open this note: `<file>.md` or `widgets/<file>.md`.
    Open(String),
    /// Close this note if it is open, once it is saved, and move it to the deleted ones.
    Delete(String),
}

/// The longest request read. A file name is at most 255 bytes.
const LONGEST_REQUEST: u64 = 1024;

/// A request, and what lets a window come forward for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub request: Request,
    /// The Wayland activation token this comes with.
    pub activation: Option<String>,
}

impl From<&Request> for Call {
    fn from(request: &Request) -> Self {
        Self {
            request: request.clone(),
            activation: None,
        }
    }
}

impl Call {
    pub fn new(request: Request, activation: Option<String>) -> Self {
        // Anything else would break the line apart.
        let fits = |token: &String| {
            (1..=256).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_graphic())
        };
        Self {
            request,
            activation: activation.filter(fits),
        }
    }

    fn write(&self, token: &str) -> io::Result<String> {
        let request = self.request.write(token)?;
        Ok(match &self.activation {
            Some(activation) => format!("with {activation} {request}"),
            None => request,
        })
    }

    fn read(line: &str, token: &str) -> Option<Self> {
        let (activation, request) = match line.strip_prefix("with ") {
            Some(rest) => {
                let (activation, request) = rest.split_once(' ')?;
                (Some(activation.to_string()), request)
            }
            None => (None, line),
        };
        Some(Self::new(Request::read(request, token)?, activation))
    }
}

impl Request {
    fn write(&self, token: &str) -> io::Result<String> {
        let line = match self {
            Self::Show => format!("show {token}\n"),
            Self::New => format!("new {token}\n"),
            Self::Open(name) | Self::Delete(name) if name.contains(['\n', '\r']) => {
                return Err(io::Error::other("the note's name has a line break in it"));
            }
            Self::Open(name) => format!("open {token} {name}\n"),
            Self::Delete(name) => format!("delete {token} {name}\n"),
        };
        if line.len() as u64 > LONGEST_REQUEST {
            return Err(io::Error::other("the note's name is too long"));
        }
        Ok(line)
    }

    /// Reads a request, or `None` if it isn't one or has the wrong token.
    fn read(line: &str, token: &str) -> Option<Self> {
        let (what, rest) = line.split_once(' ')?;
        let rest = rest.strip_prefix(token)?;
        match (what, rest.strip_prefix(' ')) {
            ("show", None) if rest.is_empty() => Some(Self::Show),
            ("new", None) if rest.is_empty() => Some(Self::New),
            ("open", Some(name)) => Some(Self::Open(name.to_string())),
            ("delete", Some(name)) => Some(Self::Delete(name.to_string())),
            _ => None,
        }
    }
}

/// What this launch should do.
pub enum Instance {
    /// No other copy runs: open the note. Keep the lock for as long as the app runs.
    First(Lock),
    /// The running copy brought its note forward: quit.
    Shown,
    /// Another copy holds the lock but didn't answer. Opening the newest note would put two
    /// copies on one file, so open a new, empty note instead, and take over from the other copy
    /// once it quits with `Waiting::take_over`.
    Unreachable(Waiting, io::Error),
}

/// The lock this launch didn't get.
pub struct Waiting {
    dir: PathBuf,
    file: File,
}

/// The held lock. Dropping it lets another copy start.
pub struct Lock {
    _file: File,
    listener: Option<(TcpListener, String)>,
}

/// The folder for the lock and port files of the notes folder `notes`. The same notes folder
/// gives the same answer whether or not it exists yet, and through any symlink to it.
pub fn state_dir(notes: &Path) -> PathBuf {
    let id = crate::storage::folder_id(notes);
    // A launch without XDG_RUNTIME_DIR (cron, a system service) falls back to the data folder
    // and so doesn't see a copy started from the desktop; neither shows a window there anyway.
    dirs::runtime_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("stickier-notes")
        .join(format!("instance-{id:08x}"))
}

/// Becomes the running copy, or asks the running one for `call`. `dir` comes from `state_dir`.
pub fn claim(dir: &Path, call: impl Into<Call>) -> io::Result<Instance> {
    let mut call = call.into();
    private_dir(dir)?;
    let file = open_lock(dir)?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Instance::First(become_first(dir, file))),
            Err(fs::TryLockError::WouldBlock) => {}
            Err(fs::TryLockError::Error(err)) => return Err(err),
        }
        match ask(dir, call.clone()) {
            Ok(()) => return Ok(Instance::Shown),
            Err(err) if started.elapsed() >= REACH_FOR => {
                let waiting = Waiting {
                    dir: dir.to_path_buf(),
                    file,
                };
                return Ok(Instance::Unreachable(waiting, err));
            }
            // Version 0.1.0 knows nothing of activation tokens.
            Err(_) => call.activation = None,
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// Makes sure no copy runs, and that none starts until the answer is dropped (one that is
/// launched meanwhile waits). `None` if a copy runs.
pub fn alone(dir: &Path) -> io::Result<Option<File>> {
    private_dir(dir)?;
    let file = open_lock(dir)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(err)) => Err(err),
    }
}

fn open_lock(dir: &Path) -> io::Result<File> {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("lock"))?;
    keep(&dir.join("lock"));
    Ok(file)
}

/// Holds on to the lock even if later launches can't be told where to find us: then they
/// open a new note, which is still better than two copies of this one.
fn become_first(dir: &Path, file: File) -> Lock {
    // A port file left by an earlier run points at a port someone else may hold by now.
    let _ = fs::remove_file(dir.join("port"));
    let listener = (|| {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let token = format!("{:016x}", random());
        let port = listener.local_addr()?.port();
        // Only the lock holder writes here, so one temporary name is enough; the rename means a
        // later launch never reads half of it.
        let tmp = dir.join("port.tmp");
        private_file(&tmp, &format!("{port} {token} {}\n", std::process::id()))?;
        keep(&tmp);
        fs::rename(&tmp, dir.join("port"))?;
        io::Result::Ok((listener, token))
    })();
    match listener {
        Ok(listener) => Lock {
            _file: file,
            listener: Some(listener),
        },
        Err(err) => {
            eprintln!("later launches won't find this one: {err}");
            Lock {
                _file: file,
                listener: None,
            }
        }
    }
}

impl Lock {
    /// Answers later launches on a background thread. `deliver` hands a request to the window
    /// and returns whether it could; the window then answers on the sender whether it will
    /// bring its note forward. No answer within a second counts as no (the window is busy
    /// quitting), and the window then sees its answer fail and stays where it is.
    pub fn listen(
        &self,
        deliver: impl Fn(Call, Sender<bool>) -> bool + Send + 'static,
    ) -> io::Result<()> {
        let Some((listener, token)) = &self.listener else {
            return Ok(());
        };
        let listener = listener.try_clone()?;
        let token = token.clone();
        thread::Builder::new()
            .name("instance".into())
            .spawn(move || serve(&listener, &token, &deliver))?;
        Ok(())
    }
}

impl Waiting {
    /// Waits on a background thread for the copy that didn't answer to quit, then becomes the
    /// running copy, calls `became_first`, and answers later launches like `Lock::listen`. The
    /// lock is then held until this process ends.
    pub fn take_over(
        self,
        became_first: impl FnOnce() + Send + 'static,
        deliver: impl Fn(Call, Sender<bool>) -> bool + Send + 'static,
    ) -> io::Result<()> {
        thread::Builder::new()
            .name("instance".into())
            .spawn(move || {
                if let Err(err) = self.file.lock() {
                    eprintln!("won't take over from the copy that didn't answer: {err}");
                    return;
                }
                let lock = become_first(&self.dir, self.file);
                became_first();
                match &lock.listener {
                    Some((listener, token)) => serve(listener, token, &deliver),
                    // Keep the lock anyway (see `become_first`).
                    None => loop {
                        thread::park();
                    },
                }
            })?;
        Ok(())
    }
}

fn serve(listener: &TcpListener, token: &str, deliver: &impl Fn(Call, Sender<bool>) -> bool) -> ! {
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = answer(stream, token, deliver);
            }
            // Out of file handles or similar: don't spin.
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

fn answer(
    stream: TcpStream,
    token: &str,
    deliver: &impl Fn(Call, Sender<bool>) -> bool,
) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;
    let line = read_line(&stream)?;
    let Some(call) = Call::read(&line, token) else {
        return Ok(());
    };
    let (tx, rx) = mpsc::channel();
    let shown = deliver(call, tx) && rx.recv_timeout(SHOW_TIMEOUT).unwrap_or(false);
    // From here a late answer fails, so the window never moves after we said busy.
    drop(rx);
    let reply: &[u8] = if shown { b"ok\n" } else { b"busy\n" };
    (&stream).write_all(reply)
}

/// Asks the running copy for `call`, if one runs.
pub fn ask(dir: &Path, call: impl Into<Call>) -> io::Result<()> {
    let (port, token, pid) = read_port(&dir.join("port"))?;
    allow_focus(pid);
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let stream = TcpStream::connect_timeout(&addr, Duration::from_millis(300))?;
    stream.set_read_timeout(Some(SHOW_TIMEOUT + Duration::from_millis(500)))?;
    (&stream).write_all(call.into().write(&token)?.as_bytes())?;
    match read_line(&stream)?.as_str() {
        "ok" => Ok(()),
        "busy" => Err(io::Error::other("the running copy is quitting")),
        _ => Err(io::Error::other("something else answered on the port")),
    }
}

fn read_port(path: &Path) -> io::Result<(u16, String, u32)> {
    let text = fs::read_to_string(path)?;
    let mut parts = text.split_whitespace();
    match (
        parts.next().and_then(|p| p.parse().ok()),
        parts.next(),
        parts.next().and_then(|p| p.parse().ok()),
    ) {
        (Some(port), Some(token), Some(pid)) => Ok((port, token.to_string(), pid)),
        _ => Err(io::Error::other("unreadable port file")),
    }
}

/// Reads one line, cut at `LONGEST_REQUEST`, without its line ending.
fn read_line(stream: &TcpStream) -> io::Result<String> {
    let mut line = String::new();
    BufReader::new(stream.take(LONGEST_REQUEST)).read_line(&mut line)?;
    Ok(line.trim_end().to_string())
}

/// A random number from the standard library's per-process hash keys.
fn random() -> u64 {
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    hasher.write_u32(std::process::id());
    hasher.finish()
}

/// Only this user may read the token (other users could otherwise bring the window forward).
fn private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Files in the XDG runtime folder that go unused for 6 hours may be deleted, unless their
/// sticky bit is set; a deleted lock file would let a second copy start. (Elsewhere the bit
/// means nothing, and macOS refuses it on files.)
#[cfg(target_os = "linux")]
fn keep(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o1600));
}

#[cfg(not(target_os = "linux"))]
fn keep(_path: &Path) {}

fn private_file(path: &Path, text: &str) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(text.as_bytes())
}

/// Windows only lets the program the user just started take the foreground. This launch is
/// that program, so it passes the right on to the running copy before asking it to show.
#[cfg(windows)]
fn allow_focus(pid: u32) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn AllowSetForegroundWindow(process_id: u32) -> i32;
    }
    // SAFETY: takes a plain integer and only changes foreground rights.
    unsafe {
        AllowSetForegroundWindow(pid);
    }
}

#[cfg(not(windows))]
fn allow_focus(_pid: u32) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sticky-note-instance-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn first(dir: &Path) -> Lock {
        match claim(dir, &Request::Show).unwrap() {
            Instance::First(lock) => lock,
            _ => panic!("the first launch must run"),
        }
    }

    // Locks are per open file, so a second claim in the same process behaves like a second
    // process.

    #[test]
    fn a_second_launch_shows_the_first() {
        let dir = temp_dir("second");
        let lock = first(&dir);
        let shown = Arc::new(AtomicUsize::new(0));
        let count = shown.clone();
        lock.listen(move |_, answer| {
            count.fetch_add(1, Ordering::SeqCst);
            answer.send(true).is_ok()
        })
        .unwrap();
        assert!(matches!(
            claim(&dir, &Request::Show).unwrap(),
            Instance::Shown
        ));
        assert_eq!(shown.load(Ordering::SeqCst), 1);
        #[cfg(target_os = "linux")]
        for name in ["lock", "port"] {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.join(name)).unwrap().permissions().mode();
            assert_eq!(mode & 0o7777, 0o1600, "{name}");
        }
        drop(lock);
        assert!(matches!(
            claim(&dir, &Request::Show).unwrap(),
            Instance::First(_)
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_launch_can_ask_for_one_note() {
        let dir = temp_dir("ask");
        let lock = first(&dir);
        let (tx, rx) = mpsc::channel();
        lock.listen(move |call, answer| {
            tx.send(call).unwrap();
            answer.send(true).is_ok()
        })
        .unwrap();
        let open = |name: &str| Request::Open(name.into());
        for request in [
            Request::Show,
            Request::New,
            open("my list.md"),
            open("widgets/café.md"),
        ] {
            assert!(matches!(claim(&dir, &request).unwrap(), Instance::Shown));
            assert_eq!(rx.recv().unwrap(), Call::from(&request));
        }
        let call = Call::new(open("a b.md"), Some("kwin-7".into()));
        ask(&dir, call.clone()).unwrap();
        assert_eq!(rx.recv().unwrap(), call);
        // Names that would break the line apart never leave this copy.
        assert!(ask(&dir, &open("a\nshow.md")).is_err());
        assert!(ask(&dir, &open(&"a".repeat(2000))).is_err());
        assert!(rx.try_recv().is_err());
        drop(lock);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_whole_requests_with_the_token_count() {
        let read = |line: &str| Request::read(line, "abc");
        assert_eq!(read("show abc"), Some(Request::Show));
        assert_eq!(
            read("open abc a b.md"),
            Some(Request::Open("a b.md".into()))
        );
        let call = Call::new(Request::Show, Some("kwin-7".into()));
        assert_eq!(Call::read("with kwin-7 show abc", "abc"), Some(call));
        assert_eq!(Call::read("with kwin-7 show abd", "abc"), None);
        assert_eq!(Call::read("with show abc", "abc"), None);
        for bad in ["", "a b", "a\nshow", "é"] {
            let call = Call::new(Request::Show, Some(bad.into()));
            assert_eq!(call.activation, None, "{bad:?}");
        }
        for line in [
            "show",
            "show abd",
            "show abcd",
            "show abc x",
            "open abc",
            "open x a.md",
            "",
        ] {
            assert_eq!(read(line), None, "{line:?}");
        }
    }

    #[test]
    fn a_quitting_copy_hands_over_the_lock() {
        let dir = temp_dir("quitting");
        let lock = first(&dir);
        lock.listen(|_, _| false).unwrap();
        // The copy is quitting: it answers busy, then lets go of the lock a moment later.
        let releaser = thread::spawn(move || {
            thread::sleep(Duration::from_millis(400));
            drop(lock);
        });
        assert!(matches!(
            claim(&dir, &Request::Show).unwrap(),
            Instance::First(_)
        ));
        releaser.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_silent_copy_means_a_new_note() {
        let dir = temp_dir("silent");
        let lock = first(&dir);
        // The port file points nowhere useful, as if a cleaner deleted it.
        fs::remove_file(dir.join("port")).unwrap();
        let started = Instant::now();
        assert!(matches!(
            claim(&dir, &Request::Show).unwrap(),
            Instance::Unreachable(..)
        ));
        assert!(started.elapsed() >= REACH_FOR);
        drop(lock);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_copy_that_got_no_answer_takes_over() {
        let dir = temp_dir("take-over");
        let silent = first(&dir);
        fs::remove_file(dir.join("port")).unwrap();
        let Instance::Unreachable(waiting, _) = claim(&dir, &Request::Show).unwrap() else {
            panic!("the silent copy holds the lock");
        };
        let shown = Arc::new(AtomicBool::new(false));
        let flag = shown.clone();
        let first = Arc::new(AtomicBool::new(false));
        let became = first.clone();
        waiting
            .take_over(
                move || became.store(true, Ordering::SeqCst),
                move |_, answer| {
                    flag.store(true, Ordering::SeqCst);
                    answer.send(true).is_ok()
                },
            )
            .unwrap();
        thread::sleep(Duration::from_millis(200));
        assert!(
            !dir.join("port").exists(),
            "took over while the lock was held"
        );
        assert!(!first.load(Ordering::SeqCst));
        // The silent copy quits; the next launch finds the one that opened a new note. (The
        // waiting copy's thread then holds the lock until the test run ends.)
        drop(silent);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !dir.join("port").exists() {
            assert!(
                Instant::now() < deadline,
                "the waiting copy never took over"
            );
            thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(
            claim(&dir, &Request::Show).unwrap(),
            Instance::Shown
        ));
        assert!(shown.load(Ordering::SeqCst));
        assert!(first.load(Ordering::SeqCst), "told the app it runs now");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_late_answer_fails() {
        let dir = temp_dir("late");
        let lock = first(&dir);
        let late = Arc::new(std::sync::Mutex::new(None));
        let result = late.clone();
        lock.listen(move |_, answer| {
            let result = result.clone();
            thread::spawn(move || {
                thread::sleep(SHOW_TIMEOUT + Duration::from_millis(200));
                *result.lock().unwrap() = Some(answer.send(true).is_ok());
            });
            true
        })
        .unwrap();
        assert!(
            ask(&dir, &Request::Show).is_err(),
            "no answer in time means busy"
        );
        thread::sleep(Duration::from_millis(500));
        assert_eq!(
            *late.lock().unwrap(),
            Some(false),
            "the window must see it was too late"
        );
        drop(lock);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_old_port_file_is_removed() {
        let dir = temp_dir("old-port");
        private_dir(&dir).unwrap();
        fs::write(dir.join("port"), "1 0000 1\n").unwrap();
        let file = open_lock(&dir).unwrap();
        file.try_lock().unwrap();
        // Even when the new port file can't be written, the old one must go.
        fs::create_dir(dir.join("port.tmp")).unwrap();
        let lock = become_first(&dir, file);
        assert!(lock.listener.is_none());
        assert!(!dir.join("port").exists());
        drop(lock);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_wrong_token_is_ignored() {
        let dir = temp_dir("token");
        let lock = first(&dir);
        let shown = Arc::new(AtomicBool::new(false));
        let flag = shown.clone();
        lock.listen(move |_, answer| {
            flag.store(true, Ordering::SeqCst);
            answer.send(true).is_ok()
        })
        .unwrap();
        let (port, token, pid) = read_port(&dir.join("port")).unwrap();
        fs::write(dir.join("port"), format!("{port} 0000 {pid}\n")).unwrap();
        assert!(ask(&dir, &Request::Show).is_err());
        assert!(!shown.load(Ordering::SeqCst));
        // The listener is still there for the right token.
        fs::write(dir.join("port"), format!("{port} {token} {pid}\n")).unwrap();
        ask(&dir, &Request::Show).unwrap();
        assert!(shown.load(Ordering::SeqCst));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_state_folder_doesnt_change_when_the_notes_folder_appears() {
        let notes = temp_dir("notes-appear").join("notes");
        let parent = notes.parent().unwrap().to_path_buf();
        let _ = fs::remove_dir_all(&parent);
        fs::create_dir_all(&parent).unwrap();
        let before = state_dir(&notes);
        assert!(notes.exists(), "state_dir creates the notes folder");
        assert_eq!(state_dir(&notes), before);
        #[cfg(unix)]
        {
            let link = parent.join("link");
            std::os::unix::fs::symlink(&notes, &link).unwrap();
            assert_eq!(state_dir(&link), before, "a symlink to the same folder");
        }
        let _ = fs::remove_dir_all(&parent);
    }
}
