//! Whether the person asked the system for less movement on screen.

/// Asks the desktop. This can start a program, so it doesn't belong on the way to the first
/// frame.
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub fn wants_less() -> bool {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if desktop.contains("KDE") {
        return crate::kde::animations_off();
    }
    let answer = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "enable-animations"])
        .output();
    answer.is_ok_and(|out| out.stdout.trim_ascii() == b"false")
}

#[cfg(target_os = "macos")]
pub fn wants_less() -> bool {
    let answer = std::process::Command::new("defaults")
        .args(["read", "com.apple.universalaccess", "reduceMotion"])
        .output();
    answer.is_ok_and(|out| out.stdout.trim_ascii() == b"1")
}

#[cfg(windows)]
pub fn wants_less() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(action: u32, size: u32, value: *mut i32, notify: u32) -> i32;
    }
    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
    let mut on = 1;
    // SAFETY: this action writes one BOOL to the address given.
    let known = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut on, 0) };
    known != 0 && on == 0
}
