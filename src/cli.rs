//! Commands that run without opening a note: `--version`, `--help`, `--self-test` and
//! `autostart on|off|status`. Packages and their install tests use them, and `autostart` is how
//! the app starts at login on every system.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use cosmic_text::{Buffer, Color, Metrics, Shaping, SwashCache};

use crate::storage::{self, Expect, Written};
use crate::{fonts, format, note};

/// The id the app is known by to the desktop: its .desktop file, icon, window class,
/// macOS bundle and KDE widget. Windows has no use for it in code: there the installer sets it.
#[cfg_attr(windows, allow(dead_code))]
pub const APP_ID: &str = "io.github.issamarida.stickiernotes";

const HELP: &str = "\
Stickier Notes

Usage:
  stickier-notes                     open your notes
  stickier-notes board               open or close the board: every note, with search
  stickier-notes new                 open a new, empty note
  stickier-notes open <note>.md      open one note from the notes folder
  stickier-notes autostart on|off    start (or stop starting) at login
  stickier-notes autostart status    say whether it starts at login
  stickier-notes --self-test         check fonts, saving and formatting without a window
  stickier-notes --version           print the version
  stickier-notes --help              print this help

  --measure-startup                  open the notes, print the time to the first frame, quit

Environment:
  STICKIER_NOTES_DATA_DIR            the folder notes are kept in
  STICKIER_NOTES_TIMING=1            print the time from each key press to the screen
";

/// Runs a command that needs no window and returns its exit code, or `None` when the
/// arguments ask for the note window.
pub fn run(args: &[String]) -> Option<i32> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["--version" | "-V"] => {
            attach_console();
            println!("stickier-notes {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["--help" | "-h"] => {
            attach_console();
            print!("{HELP}");
            Ok(())
        }
        ["--self-test"] => {
            attach_console();
            self_test()
        }
        ["autostart", rest @ ..] => {
            attach_console();
            match rest {
                ["on"] => {
                    autostart::enable().map(|()| println!("Stickier Notes now starts at login."))
                }
                ["off"] => autostart::disable()
                    .map(|()| println!("Stickier Notes no longer starts at login.")),
                ["status"] => {
                    autostart::enabled().map(|on| println!("{}", if on { "on" } else { "off" }))
                }
                _ => Err(invalid("usage: stickier-notes autostart on|off|status")),
            }
        }
        _ => return None,
    };
    Some(match result {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("{err}");
            1
        }
    })
}

/// Starts this program again, on its own: it keeps running when this one ends. Its window comes
/// forward with `activation` (see there).
pub fn start(args: &[&str], activation: Option<&str>) -> io::Result<()> {
    use std::process::{Command, Stdio};
    let mut command = Command::new(autostart::program()?);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        // Ours, if any, is used up.
        .env_remove(crate::activation::VARIABLE);
    if let Some(token) = activation {
        command.env(crate::activation::VARIABLE, token);
    }
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn()?;
    // A child that ended stays in the process list until someone asks how it went.
    std::thread::Builder::new()
        .name("started".into())
        .spawn(move || child.wait())?;
    Ok(())
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn failed(message: String) -> io::Error {
    io::Error::other(message)
}

/// Release builds on Windows have no console of their own, so output typed in a terminal
/// would vanish. When nothing is capturing it, write to the terminal that started us.
#[cfg(windows)]
fn attach_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
        fn GetStdHandle(id: u32) -> isize;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    // SAFETY: both calls take plain integers and only change this process's console.
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        if out == 0 || out == -1 {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(not(windows))]
fn attach_console() {}

/// Checks, without a window or a display, that the installed program can draw text, save a
/// note crash-safely, keep a note changed elsewhere, and read back its own formatting. It works
/// in a fresh temporary folder and never touches the real notes.
fn self_test() -> io::Result<()> {
    let glyphs = draw_text("Stickier Notes ✓ Ünïcödé")?;
    println!("ok  bundled font draws text ({glyphs} pixels)");

    let dir = std::env::temp_dir().join(format!(
        "stickier-notes-self-test-{}-{}",
        std::process::id(),
        storage::new_note_path(Path::new(""))
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
    ));
    let result = check_saving(&dir);
    let _ = fs::remove_dir_all(&dir);
    result?;
    println!("ok  saves replace the note in one step and keep notes changed elsewhere");

    check_formatting()?;
    println!("ok  formatting reads back as written");

    println!("notes folder: {}", storage::notes_location().display());
    println!("self-test passed");
    Ok(())
}

/// Lays out and rasterizes a line with the bundled font; returns how many pixels it covered.
fn draw_text(text: &str) -> io::Result<usize> {
    let mut fs = fonts::bundled();
    let mut swash = SwashCache::new();
    let mut buffer = Buffer::new(&mut fs, Metrics::new(16.0, 20.0));
    buffer.set_size(None, None);
    buffer.set_text(text, &note::attrs(), Shaping::Advanced, None);
    buffer.shape_until_scroll(&mut fs, false);
    let mut covered = 0;
    buffer.draw(&mut fs, &mut swash, Color::rgb(0, 0, 0), |_, _, w, h, c| {
        if c.a() > 0 {
            covered += (w * h) as usize;
        }
    });
    if covered == 0 {
        return Err(failed("the bundled font drew nothing".into()));
    }
    Ok(covered)
}

fn check_saving(dir: &Path) -> io::Result<()> {
    let path = dir.join("note.md");
    let first = "first version\n";
    let Written::Saved(saved) = storage::write_checked(&path, first.as_bytes(), Expect::Missing)?
    else {
        return Err(failed("a new note was saved as a conflict copy".into()));
    };
    let (text, expect) = storage::load(&path)?;
    if text != first || expect != Expect::Content(saved) {
        return Err(failed(format!("read back {text:?} after saving {first:?}")));
    }

    let second = "second version\n";
    let Written::Saved(saved) =
        storage::write_checked(&path, second.as_bytes(), Expect::Content(saved))?
    else {
        return Err(failed(
            "an unchanged note was saved as a conflict copy".into(),
        ));
    };

    // Another program changes the file; our next save must leave that version alone.
    let elsewhere = "changed in another program\n";
    storage::write_atomic(&path, elsewhere.as_bytes())?;
    let third = "third version\n";
    match storage::write_checked(&path, third.as_bytes(), Expect::Content(saved))? {
        Written::ConflictCopy(copy, _) => {
            if fs::read_to_string(&copy)? != third {
                return Err(failed("the conflict copy doesn't hold the new text".into()));
            }
        }
        Written::Saved(_) => {
            return Err(failed("a save replaced a note changed elsewhere".into()));
        }
    }
    if fs::read_to_string(&path)? != elsewhere {
        return Err(failed("the version written elsewhere was lost".into()));
    }
    let leftovers: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "tmp"))
        .collect();
    if !leftovers.is_empty() {
        return Err(failed(format!(
            "temporary files were left behind: {leftovers:?}"
        )));
    }
    Ok(())
}

fn check_formatting() -> io::Result<()> {
    let markdown = "---\ncolor: \"#ffd6e7\"\n---\nShopping list for **Saturday**\n\
                    - eggs, *free range*\n\
                    - ==milk== and <span style=\"color: #c62828\">bread</span>\n";
    let doc = format::parse(markdown);
    if doc.color.is_none() || doc.runs.is_empty() || doc.text.contains("**") {
        return Err(failed(format!("formatting wasn't read: {doc:?}")));
    }
    let written = format::to_markdown(&doc);
    if format::parse(&written) != doc {
        return Err(failed(format!(
            "{written:?} doesn't read back as it was written"
        )));
    }
    Ok(())
}

/// Starting at login: an XDG autostart entry on Linux, a LaunchAgent on macOS and the Run key
/// on Windows (the same value the installer's "Start at login" option sets).
mod autostart {
    use std::io;
    #[cfg(not(windows))]
    use std::path::PathBuf;

    /// The program to start: the AppImage itself when running from one, not its temporary
    /// mount.
    pub fn program() -> io::Result<std::path::PathBuf> {
        if let Some(appimage) = std::env::var_os("APPIMAGE") {
            return Ok(appimage.into());
        }
        std::env::current_exe()
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn entry() -> io::Result<PathBuf> {
        let config = dirs::config_dir()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no config folder"))?;
        Ok(config
            .join("autostart")
            .join(format!("{}.desktop", super::APP_ID)))
    }

    /// Quotes a path for a .desktop file's Exec line. Inside the quotes `"`, `` ` ``, `$` and
    /// `\` take a backslash, and the file's own escaping doubles every backslash again; `%`
    /// is written `%%`.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn desktop_exec(path: &std::path::Path) -> String {
        let mut out = String::from("\"");
        for c in path.to_string_lossy().chars() {
            match c {
                '\\' => out.push_str(r"\\\\"),
                '"' | '`' | '$' => {
                    out.push_str(r"\\");
                    out.push(c);
                }
                '%' => out.push_str("%%"),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    pub fn enable() -> io::Result<()> {
        let text = format!(
            "[Desktop Entry]\nType=Application\nName=Stickier Notes\n\
             Exec={}\nIcon={}\nTerminal=false\n\
             X-GNOME-Autostart-enabled=true\n",
            desktop_exec(&program()?),
            super::APP_ID
        );
        crate::storage::write_atomic(&entry()?, text.as_bytes())
    }

    #[cfg(target_os = "macos")]
    fn entry() -> io::Result<PathBuf> {
        let home = dirs::home_dir()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home folder"))?;
        Ok(home
            .join("Library/LaunchAgents")
            .join(format!("{}.plist", super::APP_ID)))
    }

    #[cfg(target_os = "macos")]
    pub fn enable() -> io::Result<()> {
        let program = program()?
            .to_string_lossy()
            .replace('&', "&amp;")
            .replace('<', "&lt;");
        let text = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
             \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n<dict>\n\
             <key>Label</key><string>{}</string>\n\
             <key>ProgramArguments</key><array><string>{program}</string></array>\n\
             <key>RunAtLoad</key><true/>\n\
             <key>ProcessType</key><string>Interactive</string>\n\
             </dict>\n</plist>\n",
            super::APP_ID
        );
        crate::storage::write_atomic(&entry()?, text.as_bytes())
    }

    #[cfg(not(windows))]
    pub fn disable() -> io::Result<()> {
        match std::fs::remove_file(entry()?) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        }
    }

    #[cfg(not(windows))]
    pub fn enabled() -> io::Result<bool> {
        Ok(entry()?.exists())
    }

    #[cfg(windows)]
    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    /// Must match the value name in packaging/windows/stickier-notes.iss.
    #[cfg(windows)]
    const RUN_VALUE: &str = "Stickier Notes";

    #[cfg(windows)]
    fn reg(args: &[&std::ffi::OsStr]) -> io::Result<std::process::Output> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // By full path: a bare "reg" is looked up in the program's own folder first.
        let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        std::process::Command::new(std::path::Path::new(&system).join(r"System32\reg.exe"))
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
    }

    #[cfg(windows)]
    pub fn enable() -> io::Result<()> {
        let mut data = std::ffi::OsString::from("\"");
        data.push(program()?);
        data.push("\"");
        let out = reg(&[
            "add".as_ref(),
            RUN_KEY.as_ref(),
            "/v".as_ref(),
            RUN_VALUE.as_ref(),
            "/t".as_ref(),
            "REG_SZ".as_ref(),
            "/d".as_ref(),
            &data,
            "/f".as_ref(),
        ])?;
        if !out.status.success() {
            return Err(io::Error::other(
                String::from_utf8_lossy(&out.stderr).into_owned(),
            ));
        }
        Ok(())
    }

    #[cfg(windows)]
    pub fn disable() -> io::Result<()> {
        if enabled()? {
            let out = reg(&[
                "delete".as_ref(),
                RUN_KEY.as_ref(),
                "/v".as_ref(),
                RUN_VALUE.as_ref(),
                "/f".as_ref(),
            ])?;
            if !out.status.success() {
                return Err(io::Error::other(
                    String::from_utf8_lossy(&out.stderr).into_owned(),
                ));
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    pub fn enabled() -> io::Result<bool> {
        let out = reg(&[
            "query".as_ref(),
            RUN_KEY.as_ref(),
            "/v".as_ref(),
            RUN_VALUE.as_ref(),
        ])?;
        Ok(out.status.success())
    }

    #[cfg(all(test, unix, not(target_os = "macos")))]
    mod tests {
        use super::desktop_exec;
        use std::path::Path;

        #[test]
        fn exec_lines_quote_paths() {
            assert_eq!(
                desktop_exec(Path::new("/usr/bin/stickier-notes")),
                "\"/usr/bin/stickier-notes\""
            );
            assert_eq!(
                desktop_exec(Path::new("/home/a b/$x\\100%.AppImage")),
                "\"/home/a b/\\\\$x\\\\\\\\100%%.AppImage\""
            );
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn self_test_passes() {
        super::self_test().unwrap();
    }
}
