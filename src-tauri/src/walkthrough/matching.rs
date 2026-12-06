//! Scores UI Automation candidates against a step's [`TargetSpec`].
//!
//! Pure: the UIA worker builds [`Candidate`]s from its cached tree walk and
//! calls [`best`]. Names never leave the worker; callers only see the rect.

use super::{Role, TargetSpec};
use crate::platform::Rect;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// A match needs at least this score...
pub const ACCEPT_SCORE: f32 = 0.75;
/// ...and this much lead over the runner-up, or it is treated as ambiguous.
pub const ACCEPT_MARGIN: f32 = 0.10;

/// `Candidate::under` bits: the control sits below a scroll bar...
pub const UNDER_SCROLLBAR: u8 = 1; // control type 50014
/// ...a title bar...
pub const UNDER_TITLEBAR: u8 = 2; // control type 50037
/// ...or a tab item.
pub const UNDER_TAB: u8 = 4; // control type 50019

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Candidate {
    pub name: String,
    pub role: Role,
    pub rect: Rect,
    pub enabled: bool,
    pub offscreen: bool,
    /// 0 for the front-most app window, then increasing with depth in the z-order.
    pub window_rank: usize,
    /// UI Automation control type id, such as 50000 for a button.
    pub control_type: u32,
    /// AutomationId, at most 80 characters.
    pub id: String,
    /// ClassName, at most 80 characters.
    pub class: String,
    /// Containers above it: the `UNDER_*` bits.
    pub under: u8,
    /// 0 off, 1 on, 2 mixed.
    pub toggle: Option<i32>,
    /// 0 collapsed, 1 expanded, 2 partly; leaf nodes (3) are `None`.
    pub expand: Option<i32>,
    pub selected: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Match {
    pub index: usize,
    /// 0..1.
    pub score: f32,
    /// Lead over the second-best candidate (0 when it is alone it equals the score).
    pub margin: f32,
}

impl Match {
    pub fn is_confident(self) -> bool {
        self.score >= ACCEPT_SCORE && self.margin >= ACCEPT_MARGIN
    }
}

/// Maps a UI Automation control type id to a [`Role`]. Anything unlisted is `Other`.
pub fn role_from_control_type(id: u32) -> Role {
    match id {
        50000 | 50031 => Role::Button,   // Button, SplitButton
        50011 => Role::MenuItem,         // MenuItem
        50019 => Role::Tab,              // TabItem
        50004 | 50030 => Role::TextField, // Edit, Document
        50002 => Role::Checkbox,         // CheckBox
        50013 => Role::Radio,            // RadioButton
        50005 => Role::Link,             // Hyperlink
        50007 | 50029 => Role::ListItem, // ListItem, DataItem
        50024 => Role::TreeItem,         // TreeItem
        50003 => Role::ComboBox,         // ComboBox
        50015 | 50016 => Role::Slider,   // Slider, Spinner
        _ => Role::Other,
    }
}

/// Longest label handed to the planner; longer names are usually content.
const PLANNER_LABEL: usize = 40;

/// The control labels worth telling the planner about, as `"File (menu item)"`:
/// only menus, buttons, tabs and similar controls (never text fields, list or
/// tree items, which hold the person's content), shown as the person sees them
/// (no `&` accelerator, no shortcut suffix), one per name, in the order given
/// with front windows first, at most `limit`.
pub fn planner_labels<'a>(controls: impl IntoIterator<Item = (usize, Role, &'a str)>, limit: usize) -> Vec<String> {
    let mut controls: Vec<_> = controls.into_iter().collect();
    controls.sort_by_key(|(rank, ..)| *rank);
    let mut seen = HashSet::new();
    let mut labels = Vec::new();
    for (_, role, name) in controls {
        let kind = match role {
            Role::Button => "button",
            Role::MenuItem => "menu item",
            Role::Tab => "tab",
            Role::Checkbox => "checkbox",
            Role::Radio => "radio button",
            Role::ComboBox => "drop-down",
            Role::Slider => "slider",
            _ => continue,
        };
        let head = name.split('\t').next().unwrap_or("");
        let shown = head.replace('&', "").split_whitespace().collect::<Vec<_>>().join(" ");
        if shown.is_empty() || shown.chars().count() > PLANNER_LABEL || !seen.insert(normalize(&shown)) {
            continue;
        }
        labels.push(format!("{shown} ({kind})"));
        if labels.len() == limit {
            break;
        }
    }
    labels
}

/// Lowercases and strips what menus and labels add around a name: `&`
/// accelerators, shortcut suffixes after a tab ("Save\tCtrl+S"), a trailing
/// ellipsis or colon, and extra whitespace.
pub fn normalize(text: &str) -> String {
    let head = text.split('\t').next().unwrap_or("");
    let lowered: String = head.chars().filter(|c| *c != '&').collect::<String>().to_lowercase();
    let mut trimmed = lowered.trim();
    trimmed = trimmed
        .strip_suffix('…')
        .or_else(|| trimmed.strip_suffix("..."))
        .unwrap_or(trimmed)
        .trim_end();
    trimmed = trimmed.strip_suffix(':').unwrap_or(trimmed);
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How well `name` matches `label` (both normalized), 0..1.
fn name_score(name: &str, label: &str) -> f32 {
    if name.is_empty() || label.is_empty() {
        return 0.;
    }
    if name == label {
        return 1.;
    }
    let (short, long) = if name.chars().count() <= label.chars().count() {
        (name, label)
    } else {
        (label, name)
    };
    let ratio = short.chars().count() as f32 / long.chars().count() as f32;
    if long.starts_with(short) && ratio >= 0.6 {
        return 0.85;
    }
    if long.contains(short) {
        return 0.7;
    }
    let tokens = |text: &str| -> HashSet<String> {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|token| !token.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let (a, b) = (tokens(name), tokens(label));
    let union = a.union(&b).count();
    if union == 0 {
        return 0.;
    }
    a.intersection(&b).count() as f32 / union as f32 * 0.7
}

/// True when `other` sits within twice `rect`'s height above it or to its left
/// and lines up with it, the way a field label does.
fn labels(other: Rect, rect: Rect) -> bool {
    let reach = rect.h.max(1).saturating_mul(2);
    let above = other.center().1 < rect.center().1
        && rect.y - other.bottom() <= reach
        && other.x < rect.right()
        && other.right() > rect.x;
    let left = other.center().0 < rect.center().0
        && rect.x - other.right() <= reach
        && other.y < rect.bottom()
        && other.bottom() > rect.y;
    above || left
}

/// Scores every candidate and returns the best, with its margin over the runner-up.
pub fn best(candidates: &[Candidate], spec: &TargetSpec) -> Option<Match> {
    let scored = ranked(candidates, spec);
    let (index, top) = *scored.first()?;
    let second = scored.get(1).map_or(0., |entry| entry.1);
    Some(Match {
        index,
        score: top.clamp(0., 1.),
        margin: top - second,
    })
}

/// Up to `limit` candidate indexes scoring at least `floor`, best first. Used
/// to snap a vision box to the closest plausible control when no single
/// candidate is confident.
pub fn shortlist(candidates: &[Candidate], spec: &TargetSpec, limit: usize, floor: f32) -> Vec<usize> {
    ranked(candidates, spec)
        .into_iter()
        .filter(|(_, score)| *score >= floor)
        .take(limit)
        .map(|(index, _)| index)
        .collect()
}

/// Every candidate with its raw score (not clamped, so ties stay visible), best first.
fn ranked(candidates: &[Candidate], spec: &TargetSpec) -> Vec<(usize, f32)> {
    let label = normalize(&spec.label);
    let near = normalize(&spec.near);
    let mut scored: Vec<(usize, f32)> = candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            let mut score = name_score(&normalize(&candidate.name), &label);
            if candidate.role == spec.role {
                score += 0.15;
            } else if spec.role != Role::Other {
                score -= 0.25;
            }
            if !candidate.enabled {
                score -= 0.3;
            }
            if candidate.offscreen {
                score -= 0.5;
            }
            score -= 0.05 * candidate.window_rank as f32;
            if !near.is_empty()
                && candidates.iter().enumerate().any(|(other, neighbor)| {
                    other != index
                        && labels(neighbor.rect, candidate.rect)
                        && normalize(&neighbor.name).contains(&near)
                })
            {
                score += 0.1;
            }
            (index, score)
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    scored
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planner_labels_keep_controls_not_content() {
        let labels = planner_labels(
            [
                (1, Role::Button, "Close"),
                (0, Role::MenuItem, "&File"),
                (0, Role::MenuItem, "Save\tCtrl+S"),
                (0, Role::TextField, "Dear Sam, the password is"),
                (0, Role::ListItem, "Quarterly report.docx"),
                (0, Role::MenuItem, "file"),
                (0, Role::Button, "   "),
                (0, Role::Button, "A very long label that is really a sentence of someone's document text"),
                (0, Role::Tab, "Home"),
            ],
            10,
        );
        assert_eq!(labels, ["File (menu item)", "Save (menu item)", "Home (tab)", "Close (button)"]);
        assert_eq!(planner_labels([(0, Role::Button, "A"), (0, Role::Button, "B")], 1), ["A (button)"]);
    }

    fn spec(label: &str, role: Role) -> TargetSpec {
        TargetSpec {
            label: label.into(),
            role,
            near: String::new(),
        }
    }

    fn candidate(name: &str, role: Role, rect: Rect) -> Candidate {
        Candidate {
            name: name.into(),
            role,
            rect,
            enabled: true,
            ..Default::default()
        }
    }

    const BOX: Rect = Rect::new(0, 0, 80, 24);

    #[test]
    fn a_candidate_round_trips_through_json() {
        let original = Candidate {
            name: "Bold (Ctrl+B)".into(),
            role: Role::Button,
            rect: Rect::new(10, 20, 30, 40),
            enabled: true,
            window_rank: 1,
            control_type: 50000,
            id: "BoldButton".into(),
            class: "ToggleButton".into(),
            under: UNDER_TAB | UNDER_TITLEBAR,
            toggle: Some(0),
            expand: Some(1),
            selected: Some(false),
            ..Default::default()
        };
        let json = serde_json::to_string(&original).unwrap();
        assert_eq!(serde_json::from_str::<Candidate>(&json).unwrap(), original);
    }

    #[test]
    fn a_minimal_json_candidate_loads_with_defaults() {
        let loaded: Candidate = serde_json::from_str(
            r#"{"name":"Settings","role":"button","rect":{"x":1,"y":2,"w":3,"h":4}}"#,
        )
        .unwrap();
        assert_eq!(loaded.name, "Settings");
        assert_eq!(loaded.role, Role::Button);
        assert_eq!(loaded.rect, Rect::new(1, 2, 3, 4));
        assert_eq!((loaded.control_type, loaded.under, loaded.toggle), (0, 0, None));
        assert!(loaded.id.is_empty() && loaded.expand.is_none() && loaded.selected.is_none());
    }

    #[test]
    fn normalization_strips_accelerators_ellipses_colons_and_shortcuts() {
        assert_eq!(normalize("&File"), "file");
        assert_eq!(normalize("Save &As…"), "save as");
        assert_eq!(normalize("Save as..."), "save as");
        assert_eq!(normalize("Font size:"), "font size");
        assert_eq!(normalize("Save\tCtrl+S"), "save");
        assert_eq!(normalize("  Open   Recent \t Ctrl+O"), "open recent");
    }

    #[test]
    fn exact_names_beat_prefixes_and_substrings() {
        let spec = spec("Save", Role::MenuItem);
        let candidates = [
            candidate("Save All Files", Role::MenuItem, BOX),
            candidate("Save\tCtrl+S", Role::MenuItem, BOX),
            candidate("Autosave settings", Role::MenuItem, BOX),
        ];
        let found = best(&candidates, &spec).unwrap();
        assert_eq!(found.index, 1);
        assert_eq!(found.score, 1.);
        assert!(found.is_confident());
    }

    #[test]
    fn prefix_matches_need_a_close_length_ratio() {
        assert_eq!(name_score("settings", "setting"), 0.85);
        assert_eq!(name_score("save as", "save"), 0.7);
        assert_eq!(name_score("save all files in the project", "save"), 0.7);
        assert_eq!(name_score("copy link", "link copy"), 0.7);
        assert_eq!(name_score("alpha", "omega"), 0.);
    }

    #[test]
    fn a_role_mismatch_is_penalized_unless_the_spec_does_not_care() {
        let candidates = [candidate("Format", Role::Button, BOX)];
        let strict = best(&candidates, &spec("Format", Role::MenuItem)).unwrap();
        assert!((strict.score - 0.75).abs() < 1e-6);
        let loose = best(&candidates, &spec("Format", Role::Other)).unwrap();
        assert_eq!(loose.score, 1.);
        let exact = best(&candidates, &spec("Format", Role::Button)).unwrap();
        assert_eq!(exact.score, 1.);
    }

    #[test]
    fn disabled_offscreen_and_back_window_candidates_lose() {
        let mut disabled = candidate("Next", Role::Button, BOX);
        disabled.enabled = false;
        let mut offscreen = candidate("Next", Role::Button, BOX);
        offscreen.offscreen = true;
        let mut behind = candidate("Next", Role::Button, BOX);
        behind.window_rank = 4;
        let front = candidate("Next", Role::Button, BOX);
        let candidates = [disabled, offscreen, behind, front];
        let found = best(&candidates, &spec("Next", Role::Button)).unwrap();
        assert_eq!(found.index, 3);
        assert!(found.is_confident());
        let without_front = best(&candidates[..3], &spec("Next", Role::Button)).unwrap();
        assert_eq!(without_front.index, 2);
    }

    #[test]
    fn two_identical_candidates_are_ambiguous() {
        let candidates = [
            candidate("OK", Role::Button, Rect::new(0, 0, 80, 24)),
            candidate("OK", Role::Button, Rect::new(0, 200, 80, 24)),
        ];
        let found = best(&candidates, &spec("OK", Role::Button)).unwrap();
        assert_eq!(found.score, 1.);
        assert!(found.margin < ACCEPT_MARGIN);
        assert!(!found.is_confident());
    }

    #[test]
    fn nearby_label_text_breaks_the_tie() {
        let candidates = [
            candidate("Browse", Role::Button, Rect::new(300, 100, 80, 24)),
            candidate("Source folder", Role::Other, Rect::new(300, 70, 120, 20)),
            candidate("Browse", Role::Button, Rect::new(300, 300, 80, 24)),
            candidate("Target folder", Role::Other, Rect::new(300, 270, 120, 20)),
        ];
        let mut wanted = spec("Browse", Role::Button);
        wanted.near = "Target folder".into();
        let found = best(&candidates, &wanted).unwrap();
        assert_eq!(found.index, 2);
        assert!(found.margin > 0.09);
        // A label far to the right does not count as nearby: the tie stays a tie.
        let far = [
            candidate("Browse", Role::Button, Rect::new(0, 0, 80, 24)),
            candidate("Browse", Role::Button, Rect::new(0, 300, 80, 24)),
            candidate("Target folder", Role::Other, Rect::new(900, 0, 120, 20)),
        ];
        assert!(best(&far, &wanted).unwrap().margin.abs() < 1e-6);
    }

    #[test]
    fn nothing_matches_an_empty_candidate_list_or_an_unrelated_name() {
        assert!(best(&[], &spec("File", Role::MenuItem)).is_none());
        let candidates = [candidate("Zoom", Role::Button, BOX)];
        let found = best(&candidates, &spec("File", Role::MenuItem)).unwrap();
        assert!(!found.is_confident());
    }

    #[test]
    fn the_shortlist_keeps_the_best_plausible_candidates_in_order() {
        let candidates = [
            candidate("Zoom", Role::Button, BOX),
            candidate("OK", Role::Button, Rect::new(0, 100, 80, 24)),
            candidate("OK", Role::Button, Rect::new(0, 200, 80, 24)),
            candidate("Okay then", Role::Button, Rect::new(0, 300, 80, 24)),
        ];
        let picked = shortlist(&candidates, &spec("OK", Role::Button), 2, 0.5);
        assert_eq!(picked.len(), 2);
        assert!(picked.contains(&1) && picked.contains(&2));
        let all = shortlist(&candidates, &spec("OK", Role::Button), 8, 0.5);
        assert_eq!(all.len(), 3);
        assert!(!all.contains(&0));
    }

    #[test]
    fn control_types_map_to_roles() {
        assert_eq!(role_from_control_type(50000), Role::Button);
        assert_eq!(role_from_control_type(50031), Role::Button);
        assert_eq!(role_from_control_type(50011), Role::MenuItem);
        assert_eq!(role_from_control_type(50019), Role::Tab);
        assert_eq!(role_from_control_type(50004), Role::TextField);
        assert_eq!(role_from_control_type(50030), Role::TextField);
        assert_eq!(role_from_control_type(50002), Role::Checkbox);
        assert_eq!(role_from_control_type(50013), Role::Radio);
        assert_eq!(role_from_control_type(50005), Role::Link);
        assert_eq!(role_from_control_type(50007), Role::ListItem);
        assert_eq!(role_from_control_type(50029), Role::ListItem);
        assert_eq!(role_from_control_type(50024), Role::TreeItem);
        assert_eq!(role_from_control_type(50003), Role::ComboBox);
        assert_eq!(role_from_control_type(50015), Role::Slider);
        assert_eq!(role_from_control_type(50016), Role::Slider);
        assert_eq!(role_from_control_type(50033), Role::Other);
    }
}
