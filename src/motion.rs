//! Whether the person asked the system for less movement on screen.

/// Asks the desktop. This can start a program, so it doesn't belong on the way to the first
/// frame.
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub fn wants_less() -> bool {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if desktop.contains("KDE") {
        // System Settings, "Animation speed": 0 is instant.
        let globals = dirs::config_dir().map(|dir| dir.join("kdeglobals"));
        let text = globals.and_then(|path| std::fs::read_to_string(path).ok());
        return text.is_some_and(|text| kde_animations_off(&text));
    }
    let answer = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "enable-animations"])
        .output();
    answer.is_ok_and(|out| out.stdout.trim_ascii() == b"false")
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn kde_animations_off(kdeglobals: &str) -> bool {
    let mut in_kde = false;
    let mut off = false;
    for line in kdeglobals.lines().map(str::trim) {
        if line.starts_with('[') {
            in_kde = line == "[KDE]";
        } else if in_kde
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == "AnimationDurationFactor"
        {
            off = value.trim().parse() == Ok(0.0);
        }
    }
    off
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::kde_animations_off;

    #[test]
    fn reads_the_animation_speed_from_kdes_settings() {
        assert!(kde_animations_off(
            "[General]\nx=1\n\n[KDE]\nAnimationDurationFactor=0\n"
        ));
        assert!(!kde_animations_off("[KDE]\nAnimationDurationFactor=0.5\n"));
        assert!(!kde_animations_off("[Other]\nAnimationDurationFactor=0\n"));
        assert!(!kde_animations_off(""));
    }
}
