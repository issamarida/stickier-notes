//! Where notes live on disk and how they are written.
//!
//! Every save goes to a temporary file in the same folder, is flushed to disk, and then
//! replaces the note in one rename. A crash or power cut at any point leaves either the old
//! note or the new one, never an empty or half-written file. Saves run on their own thread so
//! typing never waits for the disk.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

/// Folder that holds the notes. `STICKY_NOTE_DATA_DIR` overrides it (tests, measurements).
pub fn notes_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("STICKY_NOTE_DATA_DIR") {
        return PathBuf::from(dir);
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("sticky-note")
        .join("notes")
}

/// The note to open at launch: the most recently changed one, or a new file name.
pub fn pick_note(dir: &Path) -> PathBuf {
    let newest = fs::read_dir(dir).ok().and_then(|entries| {
        entries
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "md"))
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .max_by_key(|(modified, _)| *modified)
            .map(|(_, path)| path)
    });
    newest.unwrap_or_else(|| new_note_path(dir))
}

/// A file name for a new note, from the current time. Nothing is written until it has text.
pub fn new_note_path(dir: &Path) -> PathBuf {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    dir.join(format!("{millis}.md"))
}

/// Reads a note. A missing file is an empty note. A file that isn't valid UTF-8 is copied to
/// `<name>.bak` before it is opened, so nothing in it can be lost by the next save.
pub fn load_text(path: &Path) -> io::Result<String> {
    match fs::read(path) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => Ok(text),
            Err(err) => {
                let backup = path.with_extension("md.bak");
                fs::write(&backup, err.as_bytes())?;
                Ok(String::from_utf8_lossy(err.as_bytes()).into_owned())
            }
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(err),
    }
}

/// Replaces `path` with `bytes` so that a crash leaves either the old or the new content.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "note path has no file name"))?;
    let tmp = dir.join(format!(".{}.tmp", name.to_string_lossy()));

    let result = (|| {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        rename_replacing(&tmp, path)?;
        sync_dir(dir)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn rename_replacing(from: &Path, to: &Path) -> io::Result<()> {
    // On Windows a virus scanner or indexer can hold the old file open for a moment.
    let mut attempt = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(_) if cfg!(windows) && attempt < 5 => {
                attempt += 1;
                thread::sleep(std::time::Duration::from_millis(20 * attempt));
            }
            Err(err) => return Err(err),
        }
    }
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> io::Result<()> {
    // Makes the rename itself survive a power cut.
    File::open(dir)?.sync_all()
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> io::Result<()> {
    Ok(())
}

/// What the save thread reports back after each write.
#[derive(Debug)]
pub struct SaveResult {
    pub path: PathBuf,
    pub revision: u64,
    pub result: Result<(), String>,
}

enum Job {
    Save {
        path: PathBuf,
        text: String,
        revision: u64,
    },
    Flush(Sender<()>),
}

/// Background thread that writes notes. Queued saves of the same note are merged, so only the
/// newest text is written.
pub struct Saver {
    tx: Option<Sender<Job>>,
    handle: Option<JoinHandle<()>>,
}

impl Saver {
    pub fn spawn(on_saved: impl Fn(SaveResult) + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let handle = thread::Builder::new()
            .name("note-saver".into())
            .spawn(move || run(rx, on_saved))
            .expect("could not start the save thread");
        Self {
            tx: Some(tx),
            handle: Some(handle),
        }
    }

    pub fn save(&self, path: PathBuf, text: String, revision: u64) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Job::Save {
                path,
                text,
                revision,
            });
        }
    }

    /// Blocks until every save queued so far is on disk.
    pub fn flush(&self) {
        let Some(tx) = &self.tx else { return };
        let (done_tx, done_rx) = mpsc::channel();
        if tx.send(Job::Flush(done_tx)).is_ok() {
            let _ = done_rx.recv();
        }
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run(rx: Receiver<Job>, on_saved: impl Fn(SaveResult)) {
    while let Ok(first) = rx.recv() {
        let mut latest: HashMap<PathBuf, (String, u64)> = HashMap::new();
        let mut order: Vec<PathBuf> = Vec::new();
        let mut flushes = Vec::new();
        for job in std::iter::once(first).chain(rx.try_iter()) {
            match job {
                Job::Save {
                    path,
                    text,
                    revision,
                } => {
                    if !latest.contains_key(&path) {
                        order.push(path.clone());
                    }
                    latest.insert(path, (text, revision));
                }
                Job::Flush(done) => flushes.push(done),
            }
        }
        for path in order {
            if let Some((text, revision)) = latest.remove(&path) {
                let result = write_atomic(&path, text.as_bytes()).map_err(|e| e.to_string());
                on_saved(SaveResult {
                    path,
                    revision,
                    result,
                });
            }
        }
        for done in flushes {
            let _ = done.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sticky-note-test-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn atomic_write_creates_then_replaces_and_leaves_no_temp_file() {
        let dir = temp_dir("atomic");
        let path = dir.join("a.md");
        write_atomic(&path, b"first").unwrap();
        write_atomic(&path, b"second, longer").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "second, longer");
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("a.md")]);
    }

    #[test]
    fn a_failed_write_keeps_the_old_note() {
        let dir = temp_dir("failed");
        let path = dir.join("a.md");
        write_atomic(&path, b"keep me").unwrap();
        // A folder where the temporary file should go makes the write fail.
        fs::create_dir(dir.join(".a.md.tmp")).unwrap();
        assert!(write_atomic(&path, b"lost").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "keep me");
    }

    #[test]
    fn missing_note_loads_as_empty() {
        let dir = temp_dir("missing");
        assert_eq!(load_text(&dir.join("none.md")).unwrap(), "");
    }

    #[test]
    fn invalid_utf8_is_backed_up_before_opening() {
        let dir = temp_dir("utf8");
        let path = dir.join("a.md");
        fs::write(&path, b"ok \xff bytes").unwrap();
        let text = load_text(&path).unwrap();
        assert!(text.starts_with("ok "));
        assert_eq!(fs::read(dir.join("a.md.bak")).unwrap(), b"ok \xff bytes");
    }

    #[test]
    fn opens_the_most_recently_changed_note() {
        let dir = temp_dir("pick");
        fs::write(dir.join("old.md"), "old").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.join("new.md"), "new").unwrap();
        fs::write(dir.join("ignored.txt"), "x").unwrap();
        assert_eq!(pick_note(&dir), dir.join("new.md"));
    }

    #[test]
    fn empty_folder_gets_a_new_md_name() {
        let dir = temp_dir("empty");
        let path = pick_note(&dir);
        assert_eq!(path.extension().unwrap(), "md");
        assert!(!path.exists());
    }

    #[test]
    fn saver_writes_newest_text_and_flush_waits_for_it() {
        let dir = temp_dir("saver");
        let path = dir.join("a.md");
        let results = Arc::new(Mutex::new(Vec::new()));
        let sink = results.clone();
        let saver = Saver::spawn(move |r| sink.lock().unwrap().push(r));
        for revision in 1..=50 {
            saver.save(path.clone(), format!("text {revision}"), revision);
        }
        saver.flush();
        assert_eq!(fs::read_to_string(&path).unwrap(), "text 50");
        let results = results.lock().unwrap();
        assert!(results.iter().all(|r| r.result.is_ok()));
        assert_eq!(results.last().unwrap().revision, 50);
    }
}
