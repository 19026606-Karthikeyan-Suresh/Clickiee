//! Routes the app knows without asking a model, for the apps people ask
//! about most. Pure: the planner calls [`known`] first and only asks the
//! model when nothing here fits.
//!
//! A route is used only when its screen is on screen right now (so the
//! Windows 11 Notepad route is never used on classic Notepad) and the goal
//! has the route's words. If a later hop is not found, the normal re-plan
//! takes over.

use super::{
    AppInfo, ExpectedAction, Expectation, PlannedStep, Role, TargetSpec,
    matching::{self, Candidate},
};

/// Bumped when a route changes, so a recorded run can say which table it used.
#[allow(dead_code)]
pub const ROUTES_VERSION: u32 = 1;

struct KnownRoute {
    exe: &'static str,
    /// Automation ids or names that must all be on screen now.
    screen: &'static [&'static str],
    /// Every group needs one of its words in the goal.
    words: &'static [&'static [&'static str]],
    /// None of these may be in the goal.
    not: &'static [&'static str],
    /// (automation id, label, role) for each step, in order.
    hops: &'static [(&'static str, &'static str, Role)],
}

const SIZE_WORDS: &[&str] = &["size", "bigger", "larger", "smaller"];

const ROUTES: &[KnownRoute] = &[
    KnownRoute {
        exe: "notepad.exe",
        screen: &["SettingsButton"],
        words: &[&["font", "text", "letters", "writing"], SIZE_WORDS],
        not: &["zoom"],
        hops: &[
            ("SettingsButton", "Settings", Role::Button),
            ("InternalExpander", "Font", Role::Button),
            ("FontSizeComboBox", "Size", Role::ComboBox),
        ],
    },
    KnownRoute {
        exe: "notepad.exe",
        screen: &["SettingsButton"],
        words: &[&["font"]],
        not: &["size", "bigger", "larger", "smaller", "bold", "italic", "color", "colour"],
        hops: &[
            ("SettingsButton", "Settings", Role::Button),
            ("InternalExpander", "Font", Role::Button),
            ("FontFamilyComboBox", "Family", Role::ComboBox),
        ],
    },
    KnownRoute {
        exe: "notepad.exe",
        screen: &["SettingsButton", "View"],
        words: &[&["wrap"]],
        not: &[],
        hops: &[("View", "View", Role::MenuItem), ("", "Word wrap", Role::MenuItem)],
    },
    KnownRoute {
        exe: "notepad.exe",
        screen: &["SettingsButton", "View"],
        words: &[&["status"], &["bar"]],
        not: &[],
        hops: &[("View", "View", Role::MenuItem), ("", "Status bar", Role::MenuItem)],
    },
    KnownRoute {
        exe: "notepad.exe",
        screen: &["Bold"],
        words: &[&["bold"]],
        not: &[],
        hops: &[("", "Bold", Role::Button)],
    },
    KnownRoute {
        exe: "notepad.exe",
        screen: &["Italic"],
        words: &[&["italic", "italics"]],
        not: &[],
        hops: &[("", "Italic", Role::Button)],
    },
    // Classic Notepad: the one with a Format menu. Not read from a live app.
    KnownRoute {
        exe: "notepad.exe",
        screen: &["Format"],
        words: &[&["font", "text", "letters"], SIZE_WORDS],
        not: &["zoom"],
        hops: &[("", "Format", Role::MenuItem), ("", "Font", Role::MenuItem), ("", "Size", Role::ComboBox)],
    },
];

/// One step, worded the way the planner words its steps.
pub fn planned_step(label: &str, role: Role, toggles: bool, id: &str) -> PlannedStep {
    let (instruction, action) = match role {
        Role::TextField => (format!("Type in \u{201c}{label}\u{201d}, then press Enter."), ExpectedAction::Type),
        Role::ComboBox | Role::Slider => (format!("Choose a value in \u{201c}{label}\u{201d}."), ExpectedAction::Click),
        _ => (format!("Click \u{201c}{label}\u{201d}."), ExpectedAction::Click),
    };
    PlannedStep {
        instruction,
        target: TargetSpec { label: label.to_owned(), role, id: id.to_owned(), ..Default::default() },
        action,
        expect: if toggles { Expectation::Toggled } else { Expectation::None },
        hint: String::new(),
        needs_selection: false,
    }
}

fn words_of(goal: &str) -> Vec<String> {
    goal.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(str::to_owned).collect()
}

/// A visible, enabled candidate with this id or (normalized) name.
fn find<'a>(screen: &'a [Candidate], wanted: &str) -> Option<&'a Candidate> {
    let name = matching::normalize(wanted);
    screen
        .iter()
        .find(|c| c.enabled && !c.offscreen && ((!c.id.is_empty() && c.id == wanted) || matching::normalize(&c.name) == name))
}

impl KnownRoute {
    fn fits(&self, words: &[String], app: &AppInfo, screen: &[Candidate]) -> bool {
        let has = |word: &&str| words.iter().any(|goal| goal == word);
        app.exe.eq_ignore_ascii_case(self.exe)
            && self.screen.iter().all(|wanted| find(screen, wanted).is_some())
            && self.words.iter().all(|group| group.iter().any(|word| has(&word)))
            && !self.not.iter().any(|word| has(word))
    }

    fn steps(&self, screen: &[Candidate]) -> Vec<PlannedStep> {
        self.hops
            .iter()
            .map(|(id, label, role)| {
                let on_screen = find(screen, if id.is_empty() { label } else { id });
                let toggles = on_screen.is_some_and(|c| c.toggle.is_some() && c.expand.is_none());
                planned_step(label, *role, toggles, id)
            })
            .collect()
    }
}

/// The steps for `goal` in `app` when a known route fits what is on `screen`.
pub fn known(goal: &str, app: &AppInfo, screen: &[Candidate]) -> Option<Vec<PlannedStep>> {
    let words = words_of(goal);
    ROUTES.iter().find(|route| route.fits(&words, app, screen)).map(|route| route.steps(screen))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notepad() -> AppInfo {
        AppInfo { exe: "Notepad.exe".into(), name: "Notepad".into(), version: "11.2609.11.0".into(), store: true }
    }

    fn node(id: &str, name: &str, role: Role) -> Candidate {
        Candidate { id: id.into(), name: name.into(), role, enabled: true, ..Default::default() }
    }

    /// The Windows 11 Notepad main window, in the parts a route looks at.
    fn windows_11() -> Vec<Candidate> {
        let mut bold = node("", "Bold (Ctrl+B)", Role::Button);
        bold.toggle = Some(0);
        vec![
            node("SettingsButton", "Settings", Role::Button),
            node("View", "View", Role::MenuItem),
            node("Edit", "Edit", Role::MenuItem),
            bold,
            node("", "Italic (Ctrl+I)", Role::Button),
            node("", "Text editor", Role::TextField),
        ]
    }

    fn labels(steps: &[PlannedStep]) -> Vec<&str> {
        steps.iter().map(|step| step.target.label.as_str()).collect()
    }

    fn route(goal: &str) -> Option<Vec<PlannedStep>> {
        known(goal, &notepad(), &windows_11())
    }

    #[test]
    fn font_size_goes_through_settings() {
        for goal in ["How do I change the font size?", "make the text bigger permanently", "make the letters smaller"] {
            let steps = route(goal).unwrap_or_else(|| panic!("{goal}"));
            assert_eq!(labels(&steps), ["Settings", "Font", "Size"], "{goal}");
        }
        let steps = route("change the font size").unwrap();
        assert_eq!(steps[1].target.id, "InternalExpander");
        assert_eq!(steps[2].target.id, "FontSizeComboBox");
        assert_eq!(steps[2].target.role, Role::ComboBox);
        assert_eq!(steps[2].instruction, "Choose a value in \u{201c}Size\u{201d}.");
    }

    #[test]
    fn the_font_family_route_leaves_size_style_and_color_out() {
        let steps = route("use a different font").unwrap();
        assert_eq!(labels(&steps), ["Settings", "Font", "Family"]);
        assert_eq!(steps[2].target.id, "FontFamilyComboBox");
        assert_eq!(labels(&route("change the font size").unwrap()), ["Settings", "Font", "Size"]);
        for goal in ["make the font bold", "change the font colour", "use an italic font"] {
            assert!(route(goal).is_none_or(|steps| labels(&steps).last() != Some(&"Family")), "{goal}");
        }
    }

    #[test]
    fn word_wrap_is_in_the_view_menu() {
        let steps = route("turn on word wrap").unwrap();
        assert_eq!(labels(&steps), ["View", "Word wrap"]);
        assert_eq!(steps[0].target.role, Role::MenuItem);
    }

    #[test]
    fn the_status_bar_is_in_the_view_menu() {
        assert_eq!(labels(&route("hide the status bar").unwrap()), ["View", "Status bar"]);
        assert!(route("show the status").is_none());
    }

    #[test]
    fn bold_is_one_toggle_step() {
        let steps = route("How do I make a word bold?").unwrap();
        assert_eq!(labels(&steps), ["Bold"]);
        assert_eq!(steps[0].expect, Expectation::Toggled);
        assert_eq!(steps[0].target.role, Role::Button);
    }

    #[test]
    fn italic_is_one_step() {
        for goal in ["make it italic", "put this in italics"] {
            assert_eq!(labels(&route(goal).unwrap()), ["Italic"], "{goal}");
        }
    }

    #[test]
    fn classic_notepad_goes_through_format() {
        let classic = vec![
            node("", "File", Role::MenuItem),
            node("", "Edit", Role::MenuItem),
            node("", "Format", Role::MenuItem),
            node("", "View", Role::MenuItem),
            node("", "Text Editor", Role::TextField),
        ];
        let steps = known("How do I change the font size?", &notepad(), &classic).unwrap();
        assert_eq!(labels(&steps), ["Format", "Font", "Size"]);
        assert!(known("make the text bold", &notepad(), &classic).is_none());
    }

    #[test]
    fn a_known_route_needs_its_screen() {
        // The Windows 11 route is not used on the classic tree, and not away from Notepad.
        let classic = vec![node("", "Format", Role::MenuItem)];
        let steps = known("change the font size", &notepad(), &classic).unwrap();
        assert_eq!(labels(&steps), ["Format", "Font", "Size"]);
        assert!(known("change the font size", &notepad(), &[node("", "File", Role::MenuItem)]).is_none());
        let word = AppInfo { exe: "WINWORD.EXE".into(), ..AppInfo::default() };
        assert!(known("change the font size", &word, &windows_11()).is_none());
        // A control that is off screen or disabled does not count.
        let mut gone = windows_11();
        gone[0].offscreen = true;
        assert!(known("change the font size", &notepad(), &gone).is_none());
    }

    #[test]
    fn zoom_is_not_font_size() {
        assert!(route("make the text bigger with zoom").is_none());
        assert!(route("zoom in").is_none());
        // A word only counts whole: "sizeable" is not "size".
        assert!(route("make a sizeable font").is_none_or(|steps| labels(&steps).last() != Some(&"Size")));
    }
}
