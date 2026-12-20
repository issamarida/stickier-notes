//! One running copy per notes folder.
//!
//! Each launch opens the most recently changed note, so a second copy (started from the menu
//! while the first runs, or at login and again by hand) would open the same file. No text
//! would be lost, since saves never replace a version written elsewhere, but the note would
//! split into a conflict copy. So the first copy holds a lock in the notes folder, and a later
//! launch asks it to bring its window to the front, then quits.
//!
//! The lock is a file held for as long as the copy runs; the system drops it when the process
//! ends, even after a crash. The running copy listens on a loopback port and writes the port and
//! a random token to a second file (Windows won't let another process read a locked one). A
//! later launch sends `show <token>` and waits for `ok`. Both files live in this machine's own
//! cache folder, named after the notes folder, so a notes folder that a sync tool shares between
//! machines never carries them.

use std::fs::{self, File};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

/// How long a later launch keeps trying to reach the running copy, which may have taken the
/// lock a moment ago and not yet written its port.
const REACH_FOR: Duration = Duration::from_secs(3);

/// Whether this launch is the one that shows the note.
pub enum Instance {
    /// No other copy runs. Keep this for as long as the app runs.
    First(Lock),
    /// Another copy runs and was asked to show its note.
    Shown,
}

/// The held lock. Dropping it lets another copy start.
pub struct Lock {
    _file: File,
    listener: TcpListener,
    token: String,
}

/// Where the lock and port files for the notes folder `notes` live.
pub fn state_dir(notes: &Path) -> PathBuf {
    let base = dirs::runtime_dir()
        .or_else(dirs::cache_dir)
        .unwrap_or_else(std::env::temp_dir);
    let notes = fs::canonicalize(notes).unwrap_or_else(|_| notes.to_path_buf());
    let id = crate::storage::Fingerprint::of(notes.to_string_lossy().as_bytes()).hash;
    base.join("sticky-note").join(format!("instance-{id:08x}"))
}

/// Becomes the running copy, or asks the running one to show itself. `dir` comes from
/// `state_dir`.
pub fn claim(dir: &Path) -> io::Result<Instance> {
    fs::create_dir_all(dir)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("lock"))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => {
            ask_to_show(dir)?;
            return Ok(Instance::Shown);
        }
        Err(fs::TryLockError::Error(err)) => return Err(err),
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let token = format!("{:016x}", random());
    let port = listener.local_addr()?.port();
    // A new file, then a rename, so a later launch never reads half of it.
    let tmp = dir.join(format!("port.{}.tmp", std::process::id()));
    fs::write(&tmp, format!("{port} {token}\n"))?;
    fs::rename(&tmp, dir.join("port"))?;
    Ok(Instance::First(Lock {
        _file: file,
        listener,
        token,
    }))
}

impl Lock {
    /// Calls `show` on a background thread each time a later launch asks for the note.
    pub fn listen(&self, show: impl Fn() + Send + 'static) -> io::Result<()> {
        let listener = self.listener.try_clone()?;
        let token = self.token.clone();
        thread::Builder::new()
            .name("instance".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    if answer(stream, &token).unwrap_or(false) {
                        show();
                    }
                }
            })?;
        Ok(())
    }
}

/// Reads one request; true when it was a valid `show`.
fn answer(stream: TcpStream, token: &str) -> io::Result<bool> {
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    let mut line = String::new();
    BufReader::new(&stream).take_line(&mut line)?;
    if line.trim_end() != format!("show {token}") {
        return Ok(false);
    }
    (&stream).write_all(b"ok\n")?;
    Ok(true)
}

fn ask_to_show(dir: &Path) -> io::Result<()> {
    allow_focus_to_running_copy();
    let started = Instant::now();
    let mut last_err = io::Error::other("the running copy didn't answer");
    while started.elapsed() < REACH_FOR {
        match read_port(&dir.join("port")).and_then(|(port, token)| send_show(port, &token)) {
            Ok(()) => return Ok(()),
            Err(err) => last_err = err,
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(last_err)
}

fn read_port(path: &PathBuf) -> io::Result<(u16, String)> {
    let text = fs::read_to_string(path)?;
    let mut parts = text.split_whitespace();
    match (parts.next().and_then(|p| p.parse().ok()), parts.next()) {
        (Some(port), Some(token)) => Ok((port, token.to_string())),
        _ => Err(io::Error::other("unreadable port file")),
    }
}

fn send_show(port: u16, token: &str) -> io::Result<()> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let stream = TcpStream::connect_timeout(&addr, Duration::from_millis(500))?;
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    (&stream).write_all(format!("show {token}\n").as_bytes())?;
    let mut reply = String::new();
    BufReader::new(&stream).take_line(&mut reply)?;
    if reply.trim_end() == "ok" {
        Ok(())
    } else {
        Err(io::Error::other("something else answered on the port"))
    }
}

trait TakeLine {
    fn take_line(&mut self, line: &mut String) -> io::Result<()>;
}

impl<R: BufRead> TakeLine for R {
    /// Reads one line of at most 256 bytes.
    fn take_line(&mut self, line: &mut String) -> io::Result<()> {
        use std::io::Read;
        self.take(256).read_line(line).map(|_| ())
    }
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

/// Windows only lets the program the user just started take the foreground. This launch is
/// that program, so it passes the right on to the running copy before asking it to show.
#[cfg(windows)]
fn allow_focus_to_running_copy() {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn AllowSetForegroundWindow(process_id: u32) -> i32;
    }
    const ASFW_ANY: u32 = u32::MAX;
    // SAFETY: takes a plain integer and only changes foreground rights.
    unsafe {
        AllowSetForegroundWindow(ASFW_ANY);
    }
}

#[cfg(not(windows))]
fn allow_focus_to_running_copy() {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sticky-note-instance-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_second_launch_shows_the_first() {
        let dir = temp_dir("second");
        let Instance::First(lock) = claim(&dir).unwrap() else {
            panic!("the first launch must run");
        };
        let (tx, rx) = mpsc::channel();
        lock.listen(move || tx.send(()).unwrap()).unwrap();
        // Locks are per open file, so a second claim in the same process behaves like a
        // second process.
        assert!(matches!(claim(&dir).unwrap(), Instance::Shown));
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        drop(lock);
        assert!(matches!(claim(&dir).unwrap(), Instance::First(_)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_wrong_token_is_ignored() {
        let dir = temp_dir("token");
        let Instance::First(lock) = claim(&dir).unwrap() else {
            panic!("the first launch must run");
        };
        let (tx, rx) = mpsc::channel();
        lock.listen(move || tx.send(()).unwrap()).unwrap();
        let (port, _) = read_port(&dir.join("port")).unwrap();
        assert!(send_show(port, "0000").is_err());
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
