//! `stickier-notes widget …`: the storage side of the KDE Plasma widget.
//!
//! A Plasma widget written in QML can't write files itself, so it runs this program for every
//! read and save. That keeps one crash-safe save path (`storage::write_checked`) for the app and
//! the widget. The note crosses the command line in the wire format of `format` (the note's
//! colour and its text in styled pieces), percent-encoded (`encodeURIComponent` on the QML
//! side), so quotes, newlines and any language survive the shell. The file itself is Markdown,
//! the same as the app's. One argument is capped at 128 KiB on Linux, so a long note arrives in
//! numbered parts that are joined before the note is replaced.
//!
//! `read` and `write` carry the file's text as it is, for widgets from before formatting: Plasma
//! keeps running a widget's old code until it restarts, while `install.sh` replaces this
//! program at once, so the old widget must keep working. `read-styled` and `write-styled` carry
//! the wire format.
//!
//! Every save says what the widget last saw in the file (`<len>:<hash>`, a fingerprint), so a
//! save never replaces a version written elsewhere: that one is kept, and the widget's text goes
//! to a conflict copy instead.
//!
//! Commands, each exiting 0 on success and printing the reason on stderr otherwise:
//! - `widget new`: makes an empty note for a new widget and prints its path.
//! - `widget read-styled <path>`: prints `<fingerprint> <note, percent-encoded>`. A missing file
//!   is an error, never an empty note, so a moved or unmounted note can't blank the widget.
//! - `widget write-styled <path> <fingerprint|any> <save-id> <part> <parts> <encoded>`: saves part
//!   `part` of `parts` (counted from 0). Parts of one save are gathered in a staging file named
//!   after its save id, so two saves never share one. After the last part it prints
//!   `saved <fingerprint>`, or `conflict <fingerprint> <path of the copy>` when the file had
//!   changed elsewhere.
//!   With the exit code 3, the note was deleted and can still be put back.
//! - `widget restore <path>`: puts that deleted note back and prints its path.
//! - `widget read …` and `widget write …`: the same with the file's text as it is.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::format;
use crate::storage::{self, Expect, Fingerprint, Written};
use crate::trash;

/// The exit code for a note that is among the deleted ones.
const DELETED: i32 = 3;

/// Runs a widget command and returns the process exit code.
pub fn run(args: &[String]) -> i32 {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if let ["read" | "read-styled", path] = args.as_slice()
        && !Path::new(path).exists()
        && deleted(Path::new(path)).is_some()
    {
        eprintln!("this note was deleted");
        return DELETED;
    }
    let result = match args.as_slice() {
        ["new"] => new_note(&storage::notes_dir()).map(|path| println!("{}", path.display())),
        ["restore", path] => restore(Path::new(path)).map(|path| println!("{}", path.display())),
        [command @ ("read" | "read-styled"), path] => {
            read(Path::new(path), Form::of(command)).map(|out| print!("{out}"))
        }
        [
            command @ ("write" | "write-styled"),
            path,
            expect,
            save_id,
            part,
            parts,
            encoded,
        ] => match (parse_expect(expect), part.parse(), parts.parse()) {
            (Some(expect), Ok(part), Ok(parts)) => {
                let save = Save {
                    expect,
                    id: save_id,
                    form: Form::of(command),
                };
                write_part(Path::new(path), &save, part, parts, encoded).map(|done| {
                    if let Some(out) = done {
                        println!("{out}");
                    }
                })
            }
            _ => Err(invalid("bad fingerprint or part numbers")),
        },
        _ => Err(invalid(
            "usage: stickier-notes widget new | restore <path> | read[-styled] <path> | \
             write[-styled] <path> <fingerprint|any> <save-id> <part> <parts> <text>",
        )),
    };
    match result {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

/// Creates an empty note under `<notes>/widgets/` and returns its path. The file exists from the
/// start so the widget's saved setting always points at a real note.
fn new_note(notes: &Path) -> io::Result<PathBuf> {
    let dir = notes.join(storage::WIDGETS);
    fs::create_dir_all(&dir)?;
    let base = storage::new_note_path(&dir);
    let stem = base.file_stem().unwrap_or_default().to_string_lossy();
    for n in 0.. {
        let path = match n {
            0 => base.clone(),
            n => dir.join(format!("{stem}-{n}.md")),
        };
        // create_new: two widgets added in the same millisecond never share a note.
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    unreachable!()
}

/// The notes folder of the note at `path`, and the note among the deleted ones there.
fn deleted(path: &Path) -> Option<(&Path, trash::Fallen)> {
    let folder = path.parent()?;
    let file = path.file_name()?.to_str()?;
    let (dir, name) = if folder.ends_with(storage::WIDGETS) {
        (folder.parent()?, format!("{}/{file}", storage::WIDGETS))
    } else {
        (folder, file.to_string())
    };
    Some((dir, trash::last_named(dir, &name)?))
}

fn restore(path: &Path) -> io::Result<PathBuf> {
    match deleted(path) {
        // Put back already, on the board or by another widget.
        _ if path.is_file() => Ok(path.to_path_buf()),
        Some((dir, note)) => trash::restore(dir, &note.path),
        None => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the note is no longer among the deleted ones",
        )),
    }
}

/// How a command carries the note: the file's text as it is, or the wire format.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Text,
    Styled,
}

impl Form {
    fn of(command: &str) -> Self {
        if command.ends_with("-styled") {
            Form::Styled
        } else {
            Form::Text
        }
    }
}

fn read(path: &Path, form: Form) -> io::Result<String> {
    check_note_path(path)?;
    match storage::load(path)? {
        (text, Expect::Content(fp)) => Ok(format!(
            "{} {}",
            show(fp),
            encode(&match form {
                Form::Text => text,
                Form::Styled => format::to_wire(&format::parse(&text)),
            })
        )),
        _ => Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("the note's file is missing: {}", path.display()),
        )),
    }
}

fn show(fp: Fingerprint) -> String {
    format!("{}:{:08x}", fp.len, fp.hash)
}

fn parse_expect(text: &str) -> Option<Expect> {
    if text == "any" {
        return Some(Expect::Anything);
    }
    let (len, hash) = text.split_once(':')?;
    Some(Expect::Content(Fingerprint {
        len: len.parse().ok()?,
        hash: u32::from_str_radix(hash, 16).ok()?,
    }))
}

/// One save from the widget: what it expects the file to hold, and an id unique to this save.
struct Save<'a> {
    expect: Expect,
    id: &'a str,
    form: Form,
}

/// Takes one part; after the last one, saves and returns what to print.
fn write_part(
    path: &Path,
    save_info: &Save,
    part: usize,
    parts: usize,
    encoded: &str,
) -> io::Result<Option<String>> {
    check_note_path(path)?;
    if parts == 0 || part >= parts {
        return Err(invalid("part is out of range"));
    }
    let id_ok = !save_info.id.is_empty()
        && save_info
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !id_ok {
        return Err(invalid(
            "the save id may only hold letters, digits, - and _",
        ));
    }
    let bytes = decode(encoded)?;
    if parts == 1 {
        return save(path, bytes, save_info).map(Some);
    }

    let staging = staging_path(path, save_info.id);
    // The first part starts the staging file; later parts only add to it, so a part that
    // arrives without the ones before it fails instead of saving half a note.
    let mut file = if part == 0 {
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&staging)?
    } else {
        OpenOptions::new()
            .append(true)
            .open(&staging)
            .map_err(|_| invalid("earlier parts of this save are missing"))?
    };
    file.write_all(&bytes)?;
    drop(file);
    if part + 1 < parts {
        return Ok(None);
    }
    let all = fs::read(&staging)?;
    let result = save(path, all, save_info);
    let _ = fs::remove_file(&staging);
    result.map(Some)
}

/// Replaces the note, refusing anything that isn't a valid note so a garbled save can't replace
/// it, and never replacing a version written elsewhere.
fn save(path: &Path, bytes: Vec<u8>, save_info: &Save) -> io::Result<String> {
    let text = String::from_utf8(bytes).map_err(|_| invalid("the text arrived garbled"))?;
    let text = match save_info.form {
        Form::Text => text,
        Form::Styled => format::to_markdown(
            &format::from_wire(&text)
                .map_err(|e| invalid(&format!("the note arrived garbled: {e}")))?,
        ),
    };
    Ok(
        match storage::write_checked(path, text.as_bytes(), save_info.expect)? {
            Written::Saved(fp) => format!("saved {}", show(fp)),
            Written::ConflictCopy(copy, fp) => format!("conflict {} {}", show(fp), copy.display()),
        },
    )
}

fn staging_path(path: &Path, save_id: &str) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{name}.{save_id}.parts"))
}

/// Only Markdown notes: a mistyped path can't overwrite some other file.
fn check_note_path(path: &Path) -> io::Result<()> {
    if path.extension().is_some_and(|ext| ext == "md") {
        Ok(())
    } else {
        Err(invalid("not a note: the path must end in .md"))
    }
}

/// Percent-encodes everything except printable ASCII, so the output has no whitespace or
/// control characters and `decodeURIComponent` restores it exactly.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for &byte in text.as_bytes() {
        if byte.is_ascii_graphic() && byte != b'%' {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn decode(encoded: &str) -> io::Result<Vec<u8>> {
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes
                .get(i + 1..i + 3)
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .ok_or_else(|| invalid("the text arrived garbled"))?;
            out.push(hex);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(out)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sticky-widget-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    const SAMPLE: &str = "Shopping: eggs, 'milk' & \"bread\"\n\t100% done ✓ 🙂 مرحبا\r\n";

    /// Plain text as the widget sends it: one unstyled piece and no note colour.
    fn wire(text: &str) -> String {
        format!("\u{1e}\u{1f}{text}")
    }

    #[test]
    fn encoding_round_trips_and_has_no_whitespace() {
        let encoded = encode(SAMPLE);
        assert!(!encoded.chars().any(char::is_whitespace));
        assert_eq!(decode(&encoded).unwrap(), SAMPLE.as_bytes());
    }

    #[test]
    fn decodes_what_encode_uri_component_produces() {
        // encodeURIComponent("a b'ç") with ' replaced by %27, as the widget sends it.
        assert_eq!(decode("a%20b%27%C3%A7").unwrap(), "a b'ç".as_bytes());
    }

    #[test]
    fn a_deleted_note_is_put_back() {
        let dir = temp_dir("restore");
        let path = new_note(&dir).unwrap();
        fs::write(&path, "text").unwrap();
        let shown = path.to_str().unwrap().to_string();
        let read = |command: &str| run(&[command.to_string(), shown.clone()]);
        assert_eq!(read("read-styled"), 0);
        let name = format!("widgets/{}", path.file_name().unwrap().to_str().unwrap());
        trash::delete(&dir, &name).unwrap();
        assert_eq!(read("read-styled"), DELETED);
        assert_eq!(restore(&path).unwrap(), path);
        assert_eq!(fs::read_to_string(&path).unwrap(), "text");
        assert_eq!(restore(&path).unwrap(), path, "twice does no harm");
        fs::remove_file(&path).unwrap();
        assert_eq!(read("read-styled"), 1, "missing, but not deleted by us");
        assert!(restore(&path).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bad_escapes_are_refused() {
        assert!(decode("50%").is_err());
        assert!(decode("%zz").is_err());
    }

    #[test]
    fn new_note_is_an_empty_file_in_the_widgets_folder() {
        let dir = temp_dir("new");
        let path = new_note(&dir).unwrap();
        assert_eq!(path.parent().unwrap(), dir.join("widgets"));
        assert_eq!(fs::read(&path).unwrap(), b"");
    }

    fn split_read(out: &str) -> (Expect, Vec<u8>) {
        let (fp, text) = out.split_once(' ').unwrap();
        (parse_expect(fp).unwrap(), decode(text).unwrap())
    }

    #[test]
    fn single_part_write_then_read() {
        let dir = temp_dir("single");
        let path = dir.join("n.md");
        fs::write(&path, "").unwrap();
        let (expect, text) = split_read(&read(&path, Form::Styled).unwrap());
        assert!(text.is_empty());
        let out = write_part(
            &path,
            &Save {
                expect,
                id: "t1",
                form: Form::Styled,
            },
            0,
            1,
            &encode(&wire(SAMPLE)),
        )
        .unwrap()
        .unwrap();
        assert!(out.starts_with("saved "), "{out}");
        assert_eq!(fs::read_to_string(&path).unwrap(), SAMPLE);
        let (expect, text) = split_read(&read(&path, Form::Styled).unwrap());
        assert_eq!(text, wire(SAMPLE).as_bytes());
        // The fingerprint printed after saving is the one the next read reports.
        assert_eq!(out, format!("saved {}", show_expect(expect)));
    }

    fn show_expect(expect: Expect) -> String {
        match expect {
            Expect::Content(fp) => show(fp),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn formatting_from_the_widget_is_saved_as_markdown_and_read_back() {
        let dir = temp_dir("formatted");
        let path = dir.join("n.md");
        fs::write(&path, "").unwrap();
        let sent =
            "#ffd6e7\u{1e}\u{1f}buy \u{1e}b\u{1f}milk\u{1e}\u{1f}\n\u{1e}s20,c#c62828\u{1f}today";
        write_part(&path, &any(), 0, 1, &encode(sent)).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "---\ncolor: \"#ffd6e7\"\n---\nbuy **milk**\n\
             <span style=\"color: #c62828; font-size: 20px\">today</span>"
        );
        let (_, back) = split_read(&read(&path, Form::Styled).unwrap());
        assert_eq!(String::from_utf8(back).unwrap(), sent);
    }

    #[test]
    fn a_garbled_note_keeps_the_old_one() {
        let dir = temp_dir("bad-wire");
        let path = dir.join("n.md");
        fs::write(&path, "keep me").unwrap();
        assert!(write_part(&path, &any(), 0, 1, "plain%20text%20without%20pieces").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "keep me");
    }

    #[test]
    fn a_missing_note_is_an_error_not_an_empty_note() {
        let dir = temp_dir("missing");
        assert!(read(&dir.join("gone.md"), Form::Styled).is_err());
    }

    #[test]
    fn multi_part_write_replaces_the_note_only_at_the_end() {
        let dir = temp_dir("parts");
        let path = dir.join("n.md");
        fs::write(&path, "old").unwrap();
        let (expect, _) = split_read(&read(&path, Form::Styled).unwrap());
        // Split mid-character: parts carry bytes and are joined before the UTF-8 check.
        let encoded = encode(&wire("héllo wörld"));
        let (a, b) = encoded.split_at(encoded.find("%B6").unwrap());
        assert_eq!(
            write_part(
                &path,
                &Save {
                    expect,
                    id: "t2",
                    form: Form::Styled
                },
                0,
                2,
                a
            )
            .unwrap(),
            None
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert!(
            write_part(
                &path,
                &Save {
                    expect,
                    id: "t2",
                    form: Form::Styled
                },
                1,
                2,
                b
            )
            .unwrap()
            .is_some()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "héllo wörld");
        assert!(!staging_path(&path, "t2").exists());
    }

    #[test]
    fn an_edit_made_elsewhere_is_kept_and_the_widget_text_goes_to_a_copy() {
        let dir = temp_dir("conflict");
        let path = dir.join("n.md");
        fs::write(&path, "seen by the widget").unwrap();
        let (expect, _) = split_read(&read(&path, Form::Styled).unwrap());
        fs::write(&path, "edited in another app").unwrap();
        let out = write_part(
            &path,
            &Save {
                expect,
                id: "t1",
                form: Form::Styled,
            },
            0,
            1,
            &encode(&wire("typed in widget")),
        )
        .unwrap()
        .unwrap();
        let rest = out.strip_prefix("conflict ").expect(&out);
        let (_, copy) = rest.split_once(' ').unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "edited in another app");
        assert_eq!(fs::read_to_string(copy).unwrap(), "typed in widget");
    }

    #[test]
    fn garbled_text_keeps_the_old_note() {
        let dir = temp_dir("garbled");
        let path = dir.join("n.md");
        fs::write(&path, "keep me").unwrap();
        assert!(write_part(&path, &any(), 0, 1, "%FF%FE").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "keep me");
    }

    #[test]
    fn refuses_paths_that_are_not_notes() {
        let dir = temp_dir("paths");
        let other = dir.join("config.toml");
        fs::write(&other, "x").unwrap();
        assert!(write_part(&other, &any(), 0, 1, "y").is_err());
        assert!(read(&other, Form::Styled).is_err());
        assert_eq!(fs::read_to_string(&other).unwrap(), "x");
    }

    fn any() -> Save<'static> {
        Save {
            expect: Expect::Anything,
            id: "t",
            form: Form::Styled,
        }
    }

    #[test]
    fn two_long_saves_at_once_never_mix() {
        let dir = temp_dir("two-saves");
        let path = dir.join("n.md");
        let a = encode(&wire(&"A".repeat(1000)));
        let b = encode(&wire(&"b".repeat(3000)));
        let (a1, a2) = a.split_at(500);
        let (b1, b2) = b.split_at(1500);
        let sa = Save {
            expect: Expect::Anything,
            id: "a",
            form: Form::Styled,
        };
        let sb = Save {
            expect: Expect::Anything,
            id: "b",
            form: Form::Styled,
        };
        // Interleaved: each save's parts stay in its own staging file.
        write_part(&path, &sa, 0, 2, a1).unwrap();
        write_part(&path, &sb, 0, 2, b1).unwrap();
        write_part(&path, &sa, 1, 2, a2).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "A".repeat(1000));
        write_part(&path, &sb, 1, 2, b2).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "b".repeat(3000));
    }

    #[test]
    fn a_later_part_without_the_first_fails_and_leaves_the_note() {
        let dir = temp_dir("orphan-part");
        let path = dir.join("n.md");
        fs::write(&path, "keep").unwrap();
        assert!(write_part(&path, &any(), 1, 2, "tail").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "keep");
    }

    #[test]
    fn save_ids_cannot_reach_other_files() {
        let dir = temp_dir("bad-id");
        let path = dir.join("n.md");
        let bad = Save {
            expect: Expect::Anything,
            id: "../x",
            form: Form::Styled,
        };
        assert!(write_part(&path, &bad, 0, 2, "a").is_err());
    }

    #[test]
    fn fingerprints_parse() {
        assert_eq!(parse_expect("any"), Some(Expect::Anything));
        assert_eq!(
            parse_expect("5:0a0b0c0d"),
            Some(Expect::Content(Fingerprint {
                len: 5,
                hash: 0x0a0b0c0d
            }))
        );
        assert_eq!(parse_expect("5"), None);
        assert_eq!(parse_expect("x:1"), None);
    }

    #[test]
    fn a_widget_from_before_formatting_still_reads_and_saves_text() {
        let dir = temp_dir("old-widget");
        let path = dir.join("n.md");
        fs::write(&path, "---\ncolor: \"#ffd6e7\"\n---\nbuy **milk**").unwrap();
        let (expect, text) = split_read(&read(&path, Form::Text).unwrap());
        assert_eq!(text, b"---\ncolor: \"#ffd6e7\"\n---\nbuy **milk**");
        let save = Save {
            expect,
            id: "old",
            form: Form::Text,
        };
        write_part(&path, &save, 0, 1, &encode("hello, no pieces")).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "hello, no pieces");
    }
}
