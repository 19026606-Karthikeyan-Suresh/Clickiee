//! How a capture was started: hotkeys, tray, deep links, CLI arguments and
//! cursor mode.

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Selected text in the foreground app (selection hotkey).
    Selection,
    /// A region selected in Snap Mode (snip hotkey, double-click on empty space).
    Snip,
    /// Step-by-step help in the foreground app.
    Guide,
    /// The command bar.
    Palette,
    /// Whatever the pointer rested on in cursor mode.
    Cursor,
    /// A question asked out loud after pressing the voice hotkey. Not
    /// reachable from deep links or flags: only the key opens the microphone.
    Voice,
}

impl Mode {
    pub fn from_args(args: &[String]) -> Option<Self> {
        args.iter().find_map(|arg| {
            if let Some(value) = arg.strip_prefix("--mode=") {
                match value {
                    "selection" => Some(Self::Selection),
                    "snip" => Some(Self::Snip),
                    "guide" => Some(Self::Guide),
                    "palette" => Some(Self::Palette),
                    _ => None,
                }
            } else {
                Self::from_uri(arg)
            }
        })
    }

    pub fn from_uri(raw: &str) -> Option<Self> {
        match raw.trim_end_matches('/') {
            "desktopai://capture-selection" => Some(Self::Selection),
            "desktopai://snip" => Some(Self::Snip),
            "desktopai://guide" => Some(Self::Guide),
            "desktopai://palette" => Some(Self::Palette),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_flags_and_deep_links() {
        let args = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            Mode::from_args(&args(&["clickiee.exe", "--mode=snip"])),
            Some(Mode::Snip)
        );
        assert_eq!(
            Mode::from_args(&args(&["clickiee.exe", "desktopai://palette/"])),
            Some(Mode::Palette)
        );
        assert_eq!(Mode::from_args(&args(&["clickiee.exe", "--mode=cursor"])), None);
    }
}
