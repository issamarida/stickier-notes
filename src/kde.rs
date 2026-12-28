//! KDE's settings, read straight from its files.

use std::fs;

/// The values of `key` in `[section]` of one of KDE's settings files.
fn value<'a>(file: &'a str, section: &str, key: &str) -> Option<&'a str> {
    let mut inside = false;
    file.lines().map(str::trim).find_map(|line| {
        if line.starts_with('[') {
            inside = line == section;
            return None;
        }
        let (name, value) = line.split_once('=').filter(|_| inside)?;
        (name.trim() == key).then_some(value.trim())
    })
}

fn settings(file: &str) -> Option<String> {
    fs::read_to_string(dirs::config_dir()?.join(file)).ok()
}

/// System Settings, "Animation speed": whether that is instant.
pub fn animations_off() -> bool {
    settings("kdeglobals").is_some_and(|text| no_animations(&text))
}

fn no_animations(kdeglobals: &str) -> bool {
    value(kdeglobals, "[KDE]", "AnimationDurationFactor").and_then(|v| v.parse().ok()) == Some(0.0)
}

/// Whether a panel at the top of the screen floats: Plasma keeps no room for the gap that such
/// a panel leaves around itself, so whatever opens right under it covers its lower edge.
pub fn floating_panel_on_top() -> bool {
    let panels = settings("plasma-org.kde.plasma.desktop-appletsrc");
    let looks = settings("plasmashellrc").unwrap_or_default();
    panels.is_some_and(|panels| floats_on_top(&panels, &looks))
}

fn floats_on_top(panels: &str, looks: &str) -> bool {
    panels.lines().any(|line| {
        let number = line
            .trim()
            .strip_prefix("[Containments][")
            .and_then(|rest| rest.strip_suffix(']'))
            .filter(|number| number.bytes().all(|b| b.is_ascii_digit()));
        number.is_some_and(|number| {
            let section = format!("[Containments][{number}]");
            let is = |key, wanted| value(panels, &section, key) == Some(wanted);
            let look = format!("[PlasmaViews][Panel {number}]");
            // 3 is the top edge. Panels float unless told not to.
            is("plugin", "org.kde.panel")
                && is("location", "3")
                && value(looks, &look, "floating") != Some("0")
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_animation_speed() {
        assert!(no_animations(
            "[General]\nx=1\n\n[KDE]\nAnimationDurationFactor=0\n"
        ));
        assert!(!no_animations("[KDE]\nAnimationDurationFactor=0.5\n"));
        assert!(!no_animations("[Other]\nAnimationDurationFactor=0\n"));
        assert!(!no_animations(""));
    }

    #[test]
    fn finds_a_floating_panel_on_top() {
        let panels = |location: u32| {
            format!(
                "[Containments][1]\nlocation=0\nplugin=org.kde.desktopcontainment\n\n\
                 [Containments][2]\nlocation={location}\nplugin=org.kde.panel\n\n\
                 [Containments][2][Applets][3]\nplugin=org.kde.plasma.kickoff\n"
            )
        };
        let look = |floating: &str| format!("[PlasmaViews][Panel 2]\n{floating}\n");
        assert!(floats_on_top(&panels(3), &look("floating=1")));
        assert!(floats_on_top(&panels(3), ""));
        assert!(!floats_on_top(&panels(3), &look("floating=0")));
        assert!(!floats_on_top(&panels(4), &look("floating=1")));
        assert!(!floats_on_top("", ""));
    }
}
