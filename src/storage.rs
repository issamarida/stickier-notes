//! Where notes live on disk and how they are written.
//!
//! Every save goes to a temporary file in the same folder, is flushed to disk, and then
//! replaces the note in one rename. A crash or power cut at any point leaves either the old
//! note or the new one, never an empty or half-written file. Saves run on their own thread so
//! typing never waits for the disk.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

/// The folder inside the notes folder that holds the KDE widget's notes.
pub const WIDGETS: &str = "widgets";

/// Folder that holds the notes, after moving the folder from before the rename over (see
/// `move_old_folder`). `STICKIER_NOTES_DATA_DIR` overrides it (tests, measurements).
pub fn notes_dir() -> PathBuf {
    if override_dir().is_none() {
        let (old, new) = app_folders();
        move_old_folder(&old, &new);
    }
    notes_location()
}

/// Where the notes are now, without moving anything: the old folder while it still waits to
/// be moved (a move that failed must not hide the notes behind a new, empty folder).
pub fn notes_location() -> PathBuf {
    if let Some(dir) = override_dir() {
        return dir;
    }
    let (old, new) = app_folders();
    if waits_to_move(&old, &new) { old } else { new }.join("notes")
}

fn override_dir() -> Option<PathBuf> {
    std::env::var_os("STICKIER_NOTES_DATA_DIR")
        .or_else(|| std::env::var_os("STICKY_NOTE_DATA_DIR"))
        .map(PathBuf::from)
}

/// The app's data folder from before the rename to Stickier Notes, and the current one.
fn app_folders() -> (PathBuf, PathBuf) {
    let data = dirs::data_dir().unwrap_or_else(|| PathBuf::from("."));
    (data.join("sticky-note"), data.join("stickier-notes"))
}

/// Whether `old` is a folder (or a link to one, e.g. into a synced folder) that hasn't been
/// moved to `new` yet. The link this module leaves behind doesn't count.
fn waits_to_move(old: &Path, new: &Path) -> bool {
    let ours = fs::read_link(old).is_ok_and(|target| Some(target.as_os_str()) == new.file_name());
    old.is_dir() && !ours && fs::symlink_metadata(new).is_err()
}

/// The app used to be called sticky-note and kept its notes in a folder of that name. Moves
/// that folder (or the user's link to it) to `new` once, in one rename, and leaves a link in
/// its place so a copy of the old program (the KDE widget, say) still finds the notes.
fn move_old_folder(old: &Path, new: &Path) {
    if !waits_to_move(old, new) {
        return;
    }
    if fs::rename(old, new).is_ok() {
        #[cfg(unix)]
        if let Some(name) = new.file_name() {
            let _ = std::os::unix::fs::symlink(name, old);
        }
    }
}

/// The notes directly in `dir` (never those in a subfolder, such as the KDE widget's
/// `widgets/`), with when each last changed. A link to a note counts as that note.
pub fn list_notes(dir: &Path) -> Vec<(PathBuf, SystemTime)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "md"))
        .filter_map(|e| {
            // `DirEntry::metadata` doesn't follow links; this does.
            let meta = fs::metadata(e.path()).ok()?;
            meta.is_file().then_some((e.path(), meta.modified().ok()?))
        })
        .collect()
}

/// The note that `name` stands for: `<file>.md` in the notes folder `dir`, or
/// `widgets/<file>.md`. `None` if there is no such note. The name may come from another
/// program, so it can never lead out of the folder.
pub fn note_named(dir: &Path, name: &str) -> Option<PathBuf> {
    let (folder, file) = match name.split_once('/') {
        Some((WIDGETS, file)) => (dir.join(WIDGETS), file),
        Some(_) => return None,
        None => (dir.to_path_buf(), name),
    };
    // On Windows these would name another folder or a stream inside a file.
    if !file.ends_with(".md")
        || file.contains(['/', '\\', ':']) && cfg!(windows)
        || file.contains('/')
    {
        return None;
    }
    let path = folder.join(file);
    path.is_file().then_some(path)
}

/// A file name for a new note, from the current time. Nothing is written until it has text.
pub fn new_note_path(dir: &Path) -> PathBuf {
    unused_note_path(dir, |_| false)
}

/// Like `new_note_path`, but never a name that exists or that `taken` claims (a note open in a
/// window that has no file yet): two new notes in the same millisecond get different names.
pub fn unused_note_path(dir: &Path, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    (0..)
        .map(|n| match n {
            0 => dir.join(format!("{millis}.md")),
            n => dir.join(format!("{millis}-{n}.md")),
        })
        .find(|p| !taken(p) && fs::symlink_metadata(p).is_err())
        .expect("an unused name")
}

/// A number naming the notes folder `notes`, for files kept about it elsewhere on this machine.
/// The same folder gives the same number whether or not it exists yet, and through any symlink
/// to it.
pub fn folder_id(notes: &Path) -> u32 {
    let _ = fs::create_dir_all(notes);
    let notes = fs::canonicalize(notes)
        .or_else(|_| std::path::absolute(notes))
        .unwrap_or_else(|_| notes.to_path_buf());
    Fingerprint::of(notes.to_string_lossy().as_bytes()).hash
}

/// Reads a note and what its file held, for `Saver::track`. A missing file is an empty note.
/// A file that isn't valid UTF-8 is copied to `<name>.bak` before it is opened, so nothing in
/// it can be lost by the next save.
pub fn load(path: &Path) -> io::Result<(String, Expect)> {
    match fs::read(path) {
        Ok(bytes) => {
            let expect = Expect::Content(Fingerprint::of(&bytes));
            let text = match String::from_utf8(bytes) {
                Ok(text) => text,
                Err(err) => {
                    let backup = path.with_extension("md.bak");
                    fs::write(&backup, err.as_bytes())?;
                    String::from_utf8_lossy(err.as_bytes()).into_owned()
                }
            };
            Ok((text, expect))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok((String::new(), Expect::Missing)),
        Err(err) => Err(err),
    }
}

/// Replaces `path` with `bytes` so that a crash leaves either the old or the new content.
/// Each write uses its own temporary file, so two writers never share one.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "note path has no file name"))?;
    let tmp = dir.join(format!(
        ".{}.{}-{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));

    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        rename_replacing(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
        return result;
    }
    // The note is already replaced; some filesystems (exFAT, network shares) can't sync a
    // folder, and that must not be reported as a failed save.
    let _ = sync_dir(dir);
    Ok(())
}

/// Identifies a file's content, to notice when it was changed somewhere else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fingerprint {
    pub len: u64,
    pub hash: u32,
}

impl Fingerprint {
    /// FNV-1a over the bytes. The widget computes the same in QML.
    pub fn of(bytes: &[u8]) -> Self {
        let mut hash: u32 = 0x811c_9dc5;
        for &b in bytes {
            hash ^= b as u32;
            hash = hash.wrapping_mul(0x0100_0193);
        }
        Self {
            len: bytes.len() as u64,
            hash,
        }
    }
}

/// What a note's file is expected to hold before it is replaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expect {
    /// Write without checking.
    Anything,
    /// The file didn't exist (a new note): replace it only if it is still missing or empty.
    Missing,
    /// The file held this when it was last read or written.
    Content(Fingerprint),
}

/// What a checked write did.
#[derive(Debug, PartialEq, Eq)]
pub enum Written {
    /// The note was replaced.
    Saved(Fingerprint),
    /// The file had been changed elsewhere, so it was left alone and the text went to a new
    /// file next to it.
    ConflictCopy(PathBuf, Fingerprint),
}

/// Replaces the note with `bytes` unless it was changed elsewhere since `expect`; then the
/// text goes to a conflict copy instead, so neither version is lost. Writers in the same
/// folder take turns through a lock file, so check and replace happen as one step.
pub fn write_checked(path: &Path, bytes: &[u8], expect: Expect) -> io::Result<Written> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let _lock = lock_folder(dir)?;

    let on_disk = match fs::read(path) {
        Ok(current) => Some(Fingerprint::of(&current)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => return Err(err),
    };
    let changed_elsewhere = match (expect, on_disk) {
        (Expect::Anything, _) | (_, None) => false,
        (Expect::Missing, Some(now)) => now.len > 0,
        (Expect::Content(was), Some(now)) => was != now,
    };
    let written = Fingerprint::of(bytes);
    if changed_elsewhere {
        let copy = conflict_path(path);
        write_atomic(&copy, bytes)?;
        return Ok(Written::ConflictCopy(copy, written));
    }
    write_atomic(path, bytes)?;
    Ok(Written::Saved(written))
}

/// Waits for its turn to change the notes in `dir`, which lasts until the answer is dropped.
pub fn lock_folder(dir: &Path) -> io::Result<fs::File> {
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        // The old name, shared with copies of the program from before the rename.
        .open(dir.join(".sticky-note.lock"))?;
    lock.lock()?;
    Ok(lock)
}

/// Moves the file `from` to `to`, unless `to` exists (`AlreadyExists`): it never replaces one.
pub fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    // A second name for the file fails if `to` appeared just now, which a rename wouldn't. For
    // a moment the file has both names; it never has none.
    match fs::hard_link(from, to) {
        Ok(()) => {
            if let Err(err) = fs::remove_file(from) {
                let _ = fs::remove_file(to);
                return Err(err);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => return Err(err),
        // Not every disk has links (exFAT, some network shares).
        Err(_) => match rename_replacing(from, to) {
            Err(err) if err.kind() == io::ErrorKind::CrossesDevices => {
                // `widgets` may be a link to another disk.
                write_atomic(to, &fs::read(from)?)?;
                fs::remove_file(from)?;
            }
            other => other?,
        },
    }
    for path in [from, to] {
        let _ = sync_dir(path.parent().unwrap_or_else(|| Path::new(".")));
    }
    Ok(())
}

/// `notes/1734.md` becomes `notes/1734 (conflict 1797700000000).md`, never an existing file.
fn conflict_path(path: &Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    (0..)
        .map(|n| match n {
            0 => path.with_file_name(format!("{stem} (conflict {millis}).md")),
            n => path.with_file_name(format!("{stem} (conflict {millis}-{n}).md")),
        })
        .find(|candidate| !candidate.exists())
        .expect("an unused name")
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
    fs::File::open(dir)?.sync_all()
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
    /// Set when the note had changed elsewhere: the text was saved to this new file instead,
    /// and later saves of `path` go there too.
    pub conflict_copy: Option<PathBuf>,
    pub result: Result<(), String>,
}

/// What `Saver::flush_all` found once every queued save was tried.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Flushed {
    /// Each note whose latest save failed, by the file its saves now go to, with the reason.
    pub failures: Vec<(PathBuf, String)>,
    /// Every note that moved to a conflict copy so far: from its name to the copy.
    pub moved: Vec<(PathBuf, PathBuf)>,
}

enum Job {
    Track(PathBuf, Expect),
    Save {
        path: PathBuf,
        text: String,
        revision: u64,
    },
    /// Replace a file that isn't a note (the window state) with these bytes.
    Write(PathBuf, Vec<u8>),
    /// Stop reporting a failed save of this note: its text was given up.
    Forget(PathBuf),
    Flush(Sender<Flushed>),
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

    /// Records what the note's file held when it was opened, so a save never replaces a
    /// version written elsewhere (another window, another device's sync, an editor).
    pub fn track(&self, path: PathBuf, expect: Expect) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Job::Track(path, expect));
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

    /// Replaces `path` with `bytes` on the save thread, so the window never waits for the
    /// disk. Only the newest bytes queued for a path are written. Failures are only logged:
    /// this is for files that can be rebuilt (the window state), never for notes.
    pub fn write(&self, path: PathBuf, bytes: Vec<u8>) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Job::Write(path, bytes));
        }
    }

    /// Stops reporting that the latest save of `path` failed (its window closed without saving).
    pub fn forget(&self, path: PathBuf) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Job::Forget(path));
        }
    }

    /// Blocks until every save and write queued so far was tried, and says which notes failed
    /// (so closing and quitting can refuse to throw that text away) and which moved to
    /// conflict copies. If the save thread stopped, the failure has an empty path: it belongs
    /// to every note.
    pub fn flush_all(&self) -> Flushed {
        let stopped = || Flushed {
            failures: vec![(PathBuf::new(), "the save thread stopped".into())],
            moved: Vec::new(),
        };
        let Some(tx) = &self.tx else {
            return Flushed::default();
        };
        let (done_tx, done_rx) = mpsc::channel();
        if tx.send(Job::Flush(done_tx)).is_err() {
            return stopped();
        }
        done_rx.recv().unwrap_or_else(|_| stopped())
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
    let mut expect: HashMap<PathBuf, Expect> = HashMap::new();
    let mut redirect: HashMap<PathBuf, PathBuf> = HashMap::new();
    let mut failing: HashMap<PathBuf, String> = HashMap::new();
    let mut next = None;
    while let Some(first) = next.take().or_else(|| rx.recv().ok()) {
        let mut latest: HashMap<PathBuf, (String, u64)> = HashMap::new();
        let mut order: Vec<PathBuf> = Vec::new();
        let mut writes: HashMap<PathBuf, Vec<u8>> = HashMap::new();
        let mut flushes = Vec::new();
        for job in std::iter::once(first).chain(rx.try_iter()) {
            match job {
                // What was sent before the note was opened again goes where it went until now.
                Job::Track(path, what) if latest.contains_key(&path) => {
                    next = Some(Job::Track(path, what));
                    break;
                }
                // Opened again: a copy made of it earlier is another note.
                Job::Track(path, what) => {
                    redirect.remove(&path);
                    expect.insert(path, what);
                }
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
                Job::Write(path, bytes) => {
                    writes.insert(path, bytes);
                }
                Job::Forget(path) => {
                    failing.retain(|p, _| p != &path && redirect.get(p) != Some(&path));
                }
                Job::Flush(done) => flushes.push(done),
            }
        }
        for path in order {
            let Some((text, revision)) = latest.remove(&path) else {
                continue;
            };
            let target = redirect.get(&path).cloned().unwrap_or_else(|| path.clone());
            let what = expect.get(&target).copied().unwrap_or(Expect::Anything);
            let mut conflict_copy = None;
            let result = match write_checked(&target, text.as_bytes(), what) {
                Ok(Written::Saved(fp)) => {
                    expect.insert(target, Expect::Content(fp));
                    Ok(())
                }
                Ok(Written::ConflictCopy(copy, fp)) => {
                    expect.insert(copy.clone(), Expect::Content(fp));
                    redirect.insert(path.clone(), copy.clone());
                    conflict_copy = Some(copy);
                    Ok(())
                }
                Err(err) => Err(err.to_string()),
            };
            let saved_to = redirect.get(&path).cloned().unwrap_or_else(|| path.clone());
            match &result {
                // Clears the failure of every name that now saves to the same file, including
                // the original name of a note that moved to a conflict copy.
                Ok(()) => failing.retain(|p, _| redirect.get(p).unwrap_or(p) != &saved_to),
                Err(err) => {
                    failing.insert(path.clone(), err.clone());
                }
            }
            on_saved(SaveResult {
                path,
                revision,
                conflict_copy,
                result,
            });
        }
        for (path, bytes) in writes {
            if let Err(err) = write_atomic(&path, &bytes) {
                eprintln!("could not write {}: {err}", path.display());
            }
        }
        for done in flushes {
            let _ = done.send(Flushed {
                failures: failing
                    .iter()
                    .map(|(p, err)| (redirect.get(p).unwrap_or(p).clone(), err.clone()))
                    .collect(),
                moved: redirect
                    .iter()
                    .map(|(from, to)| (from.clone(), to.clone()))
                    .collect(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "stickier-notes-test-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_name_never_leads_out_of_the_notes_folder() {
        let root = std::env::temp_dir().join(format!("note-named-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("notes");
        for folder in ["widgets", "other"] {
            fs::create_dir_all(dir.join(folder)).unwrap();
        }
        for file in [
            "a b.md",
            "widgets/w.md",
            "other/o.md",
            "secret.txt",
            "../out.md",
        ] {
            fs::write(dir.join(file), "x").unwrap();
        }
        assert_eq!(note_named(&dir, "a b.md"), Some(dir.join("a b.md")));
        let widget = dir.join("widgets").join("w.md");
        assert_eq!(note_named(&dir, "widgets/w.md"), Some(widget));
        let absolute = dir.join("a b.md");
        for name in [
            "",
            "gone.md",
            "secret.txt",
            "../out.md",
            "widgets/../../out.md",
            "widgets/../a b.md",
            "other/o.md",
            "widgets",
            absolute.to_str().unwrap(),
        ] {
            assert_eq!(note_named(&dir, name), None, "{name:?}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn notes_move_from_the_old_folder_once() {
        let data = temp_dir("rename");
        let (old, new) = (data.join("sticky-note"), data.join("stickier-notes"));
        fs::create_dir_all(old.join("notes")).unwrap();
        fs::write(old.join("notes/a.md"), "kept").unwrap();
        move_old_folder(&old, &new);
        assert_eq!(fs::read_to_string(new.join("notes/a.md")).unwrap(), "kept");
        #[cfg(unix)]
        assert_eq!(
            fs::read_to_string(old.join("notes/a.md")).unwrap(),
            "kept",
            "the old program still finds them"
        );
        // Later launches leave both alone.
        fs::write(new.join("notes/b.md"), "new").unwrap();
        move_old_folder(&old, &new);
        assert!(new.join("notes/b.md").exists());
        // A user's link (into a synced folder, say) moves as a link.
        let linked = temp_dir("rename-link");
        fs::create_dir_all(linked.join("synced/notes")).unwrap();
        fs::write(linked.join("synced/notes/a.md"), "synced").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(linked.join("synced"), linked.join("sticky-note")).unwrap();
            let (old, new) = (linked.join("sticky-note"), linked.join("stickier-notes"));
            assert!(waits_to_move(&old, &new));
            move_old_folder(&old, &new);
            assert_eq!(
                fs::read_to_string(new.join("notes/a.md")).unwrap(),
                "synced"
            );
            assert!(
                !waits_to_move(&old, &new),
                "the link left behind isn't moved again"
            );
        }
        let _ = fs::remove_dir_all(&linked);
        // With both folders there, nothing moves.
        let other = temp_dir("rename-both");
        fs::create_dir_all(other.join("sticky-note")).unwrap();
        fs::create_dir_all(other.join("stickier-notes")).unwrap();
        move_old_folder(&other.join("sticky-note"), &other.join("stickier-notes"));
        assert!(other.join("sticky-note").is_dir() && !other.join("sticky-note").is_symlink());
        let _ = fs::remove_dir_all(&data);
        let _ = fs::remove_dir_all(&other);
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

    #[cfg(unix)]
    #[test]
    fn a_failed_write_keeps_the_old_note() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("failed");
        let path = dir.join("a.md");
        write_atomic(&path, b"keep me").unwrap();
        // A read-only folder makes creating the temporary file fail.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        let result = write_atomic(&path, b"lost");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "keep me");
    }

    #[test]
    fn concurrent_writers_never_mix_their_text() {
        let dir = temp_dir("concurrent");
        let path = dir.join("a.md");
        let a = "A".repeat(90_000);
        let b = "b".repeat(30_000);
        for _ in 0..50 {
            let threads: Vec<_> = [a.clone(), b.clone()]
                .into_iter()
                .map(|text| {
                    let path = path.clone();
                    thread::spawn(move || write_checked(&path, text.as_bytes(), Expect::Anything))
                })
                .collect();
            for t in threads {
                t.join().unwrap().unwrap();
            }
            let now = fs::read_to_string(&path).unwrap();
            assert!(now == a || now == b, "mixed file of {} bytes", now.len());
        }
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn a_note_changed_elsewhere_is_kept_and_the_text_goes_to_a_conflict_copy() {
        let dir = temp_dir("conflict");
        let path = dir.join("a.md");
        fs::write(&path, "opened").unwrap();
        let opened = Expect::Content(Fingerprint::of(b"opened"));
        fs::write(&path, "changed in another window").unwrap();

        let written = write_checked(&path, b"typed here", opened).unwrap();
        let Written::ConflictCopy(copy, _) = written else {
            panic!("expected a conflict copy, got {written:?}")
        };
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "changed in another window"
        );
        assert_eq!(fs::read_to_string(&copy).unwrap(), "typed here");
        assert!(
            copy.file_name()
                .unwrap()
                .to_string_lossy()
                .contains("conflict")
        );

        // Unchanged since it was opened: replaced normally.
        let now = Expect::Content(Fingerprint::of(b"changed in another window"));
        assert!(matches!(
            write_checked(&path, b"next", now).unwrap(),
            Written::Saved(_)
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), "next");
    }

    #[test]
    fn a_new_note_never_replaces_a_file_someone_else_created() {
        let dir = temp_dir("new-conflict");
        let path = dir.join("a.md");
        assert!(matches!(
            write_checked(&path, b"mine", Expect::Missing).unwrap(),
            Written::Saved(_)
        ));
        let other = dir.join("b.md");
        fs::write(&other, "theirs").unwrap();
        assert!(matches!(
            write_checked(&other, b"mine", Expect::Missing).unwrap(),
            Written::ConflictCopy(..)
        ));
        assert_eq!(fs::read_to_string(&other).unwrap(), "theirs");
    }

    #[test]
    fn saver_redirects_to_the_conflict_copy_and_flush_reports_failures() {
        let dir = temp_dir("saver-conflict");
        let path = dir.join("a.md");
        fs::write(&path, "opened").unwrap();
        let results = Arc::new(Mutex::new(Vec::new()));
        let seen = results.clone();
        let saver = Saver::spawn(move |r| seen.lock().unwrap().push(r));
        saver.track(path.clone(), Expect::Content(Fingerprint::of(b"opened")));
        fs::write(&path, "changed elsewhere").unwrap();
        saver.save(path.clone(), "mine 1".into(), 1);
        assert!(saver.flush_all().failures.is_empty());
        saver.save(path.clone(), "mine 2".into(), 2);
        assert!(saver.flush_all().failures.is_empty());
        let copy = results.lock().unwrap()[0].conflict_copy.clone().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "changed elsewhere");
        assert_eq!(fs::read_to_string(&copy).unwrap(), "mine 2");

        // A save that fails makes flush report it, until a later save works.
        let blocked = dir.join("blocked.md");
        fs::create_dir(&blocked).unwrap();
        saver.save(blocked.clone(), "x".into(), 1);
        assert!(!saver.flush_all().failures.is_empty());
        fs::remove_dir(&blocked).unwrap();
        saver.save(blocked.clone(), "x".into(), 2);
        assert!(saver.flush_all().failures.is_empty());
    }

    #[test]
    fn a_failure_before_a_conflict_copy_is_cleared_by_saves_to_the_copy() {
        let dir = temp_dir("redirect-failure");
        let path = dir.join("a.md");
        fs::write(&path, "opened").unwrap();
        let results = Arc::new(Mutex::new(Vec::new()));
        let seen = results.clone();
        let saver = Saver::spawn(move |r| seen.lock().unwrap().push(r));
        saver.track(path.clone(), Expect::Content(Fingerprint::of(b"opened")));
        fs::write(&path, "changed elsewhere").unwrap();
        saver.save(path.clone(), "mine".into(), 1);
        assert!(saver.flush_all().failures.is_empty());
        let copy = results.lock().unwrap()[0].conflict_copy.clone().unwrap();

        // The copy can't be written for a moment: the failure is reported...
        fs::remove_file(&copy).unwrap();
        fs::create_dir(&copy).unwrap();
        saver.save(path.clone(), "mine 2".into(), 2);
        assert!(!saver.flush_all().failures.is_empty());
        // ...and cleared once the app, now on the copy, saves it successfully.
        fs::remove_dir(&copy).unwrap();
        saver.save(copy.clone(), "mine 3".into(), 3);
        assert!(saver.flush_all().failures.is_empty());
        assert_eq!(fs::read_to_string(&copy).unwrap(), "mine 3");
    }

    #[test]
    fn flush_names_failing_notes_by_their_copy_and_forget_clears_them() {
        let dir = temp_dir("flush-all");
        let path = dir.join("a.md");
        fs::write(&path, "opened").unwrap();
        let saver = Saver::spawn(|_| {});
        saver.track(path.clone(), Expect::Content(Fingerprint::of(b"opened")));
        fs::write(&path, "changed elsewhere").unwrap();
        saver.save(path.clone(), "mine".into(), 1);
        let flushed = saver.flush_all();
        assert!(flushed.failures.is_empty());
        let copy = flushed.moved[0].1.clone();
        assert_eq!(flushed.moved, vec![(path.clone(), copy.clone())]);

        // Saves of the old name now fail at the copy, and are reported under the copy's name.
        fs::remove_file(&copy).unwrap();
        fs::create_dir(&copy).unwrap();
        saver.save(path.clone(), "mine 2".into(), 2);
        let flushed = saver.flush_all();
        assert_eq!(flushed.failures.len(), 1);
        assert_eq!(flushed.failures[0].0, copy);
        // The window was closed without saving: no longer reported.
        saver.forget(copy.clone());
        assert_eq!(saver.flush_all().failures, vec![]);
    }

    #[test]
    fn writes_keep_only_the_newest_bytes_and_survive_failures() {
        let dir = temp_dir("write");
        let saver = Saver::spawn(|_| {});
        let file = dir.join("state/windows.txt");
        for n in 0..20 {
            saver.write(file.clone(), format!("version {n}").into_bytes());
        }
        // A write that fails is only logged, and never counts as a failed note.
        let blocked = dir.join("blocked");
        fs::create_dir(&blocked).unwrap();
        saver.write(blocked, b"x".to_vec());
        assert_eq!(saver.flush_all(), Flushed::default());
        assert_eq!(fs::read_to_string(&file).unwrap(), "version 19");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_note_is_listed_and_a_broken_link_or_folder_link_is_not() {
        use std::os::unix::fs::symlink;
        let dir = temp_dir("links");
        let elsewhere = temp_dir("links-target");
        fs::write(elsewhere.join("real.md"), "real").unwrap();
        fs::create_dir_all(elsewhere.join("folder")).unwrap();
        symlink(elsewhere.join("real.md"), dir.join("linked.md")).unwrap();
        symlink(elsewhere.join("missing.md"), dir.join("broken.md")).unwrap();
        symlink(elsewhere.join("folder"), dir.join("folder.md")).unwrap();
        let names: Vec<_> = list_notes(&dir)
            .into_iter()
            .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["linked.md"]);
    }

    #[test]
    fn lists_only_the_notes_directly_in_the_folder() {
        let dir = temp_dir("list");
        fs::write(dir.join("a.md"), "a").unwrap();
        fs::write(dir.join("a.md.bak"), "backup").unwrap();
        fs::write(dir.join("notes.txt"), "x").unwrap();
        fs::create_dir_all(dir.join("widgets")).unwrap();
        fs::write(dir.join("widgets/w.md"), "widget").unwrap();
        fs::create_dir_all(dir.join("folder.md")).unwrap();
        let names: Vec<_> = list_notes(&dir)
            .into_iter()
            .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["a.md"]);
    }

    #[test]
    fn new_names_skip_files_and_open_notes() {
        let dir = temp_dir("unused");
        let first = unused_note_path(&dir, |_| false);
        fs::write(&first, "taken").unwrap();
        let second = unused_note_path(&dir, |_| false);
        assert_ne!(first, second);
        let third = unused_note_path(&dir, |p| p == second);
        assert!(third != first && third != second);
        assert_eq!(third.extension().unwrap(), "md");
    }

    #[test]
    fn missing_note_loads_as_empty() {
        let dir = temp_dir("missing");
        assert_eq!(
            load(&dir.join("none.md")).unwrap(),
            (String::new(), Expect::Missing)
        );
    }

    #[test]
    fn invalid_utf8_is_backed_up_before_opening() {
        let dir = temp_dir("utf8");
        let path = dir.join("a.md");
        fs::write(&path, b"ok \xff bytes").unwrap();
        let text = load(&path).map(|(t, _)| t).unwrap();
        assert!(text.starts_with("ok "));
        assert_eq!(fs::read(dir.join("a.md.bak")).unwrap(), b"ok \xff bytes");
    }

    #[test]
    fn lists_each_note_with_when_it_last_changed() {
        let dir = temp_dir("pick");
        fs::write(dir.join("old.md"), "old").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.join("new.md"), "new").unwrap();
        fs::write(dir.join("ignored.txt"), "x").unwrap();
        let newest = list_notes(&dir).into_iter().max_by_key(|(_, t)| *t);
        assert_eq!(newest.map(|(p, _)| p), Some(dir.join("new.md")));
    }

    #[test]
    fn empty_folder_gets_a_new_md_name() {
        let dir = temp_dir("empty");
        assert!(list_notes(&dir).is_empty());
        let path = new_note_path(&dir);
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
        assert!(saver.flush_all().failures.is_empty());
        assert_eq!(fs::read_to_string(&path).unwrap(), "text 50");
        let results = results.lock().unwrap();
        assert!(results.iter().all(|r| r.result.is_ok()));
        assert_eq!(results.last().unwrap().revision, 50);
    }
}
