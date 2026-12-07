//! Scores UI Automation candidates against a step's [`TargetSpec`].
//!
//! Pure: the UIA worker builds [`Candidate`]s from its cached tree walk and
//! calls [`best`]. Names never leave the worker; callers only see the rect.

use super::{Miss, Role, Seen, TargetSpec};
use crate::platform::{OcrLine, Rect};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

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
/// ...or a document, such as a web page in a browser.
pub const UNDER_PAGE: u8 = 8; // control type 50030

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
    /// Name of the closest named area around it ("YouTube Video Player"), at most 40 characters.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub within: String,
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

/// One control the planner may choose.
#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    pub name: String,
    pub kind: &'static str,
    pub keys: String,
    pub toggle: bool,
    /// In a browser: on the page (or a dialog over it), not the browser's own button.
    pub page: bool,
    /// The area it is in, only when another control has the same name.
    pub within: String,
}

/// Which candidates belong to the page in a browser: everything under a
/// document, and everything in a window that has none, such as a file dialog
/// in front of the page.
fn on_page(candidates: &[Candidate]) -> Vec<bool> {
    let with_page: HashSet<usize> =
        candidates.iter().filter(|c| c.under & UNDER_PAGE != 0).map(|c| c.window_rank).collect();
    candidates
        .iter()
        .map(|c| c.under & UNDER_PAGE != 0 || (!with_page.is_empty() && !with_page.contains(&c.window_rank)))
        .collect()
}

/// Words of a goal that is about the browser itself rather than the website.
const BROWSER_WORDS: [&str; 24] = [
    "browser", "chrome", "edge", "firefox", "brave", "opera", "vivaldi", "tab", "tabs", "bookmark", "bookmarks",
    "extension", "extensions", "history", "incognito", "cookies", "cache", "zoom", "print", "reload", "refresh",
    "popup", "popups", "homepage",
];

fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(str::to_owned).collect()
}

/// Whether `goal` may need the browser's own buttons.
pub fn about_browser(goal: &str) -> bool {
    words(goal).iter().any(|word| BROWSER_WORDS.contains(&word.as_str()))
}

/// How many of `controls` say something about what is being guided. A
/// browser's toolbar is always readable, so on a website only the page counts.
pub fn usable(controls: &[Control], site: bool) -> usize {
    controls.iter().filter(|control| !site || control.page).count()
}

/// Names of controls that usually lead somewhere else.
const OPENERS: [&str; 16] = [
    "menu", "more", "settings", "options", "preferences", "file", "edit", "view", "tools", "share", "account",
    "profile", "help", "search", "create", "new",
];

/// Words that say nothing about which control is meant.
const FILLER: [&str; 22] = [
    "how", "the", "this", "that", "these", "those", "can", "you", "what", "where", "for", "with", "from", "into",
    "and", "out", "get", "make", "things", "thing", "page", "web",
];

/// Most controls the planner is offered.
pub const OFFERED: usize = 80;

/// The controls the planner is offered for `goal`, at most `limit`. On a
/// website that is the page's own, followed by the browser's only when the
/// goal is about the browser. When there are too many, controls that share a
/// word with the goal stay first, then those that open something, then
/// buttons, then links; the order on screen is kept.
pub fn offer(controls: Vec<Control>, goal: &str, site: bool, limit: usize) -> Vec<Control> {
    let mut controls = controls;
    if site {
        if about_browser(goal) {
            controls.sort_by_key(|control| !control.page);
        } else {
            controls.retain(|control| control.page);
        }
    }
    let mut seen = HashSet::new();
    controls.retain(|control| seen.insert(normalize(&control.listed())));
    if controls.len() <= limit {
        return controls;
    }
    let goal: Vec<String> =
        words(goal).into_iter().filter(|word| word.chars().count() >= 3 && !FILLER.contains(&word.as_str())).collect();
    // "downloads" is about "download".
    let alike = |a: &str, b: &str| a == b || (a.len().min(b.len()) >= 4 && (a.starts_with(b) || b.starts_with(a)));
    let tier = |control: &Control| {
        let name = words(&control.name);
        if name.iter().any(|word| goal.iter().any(|wanted| alike(word, wanted))) {
            0
        } else if name.len() <= 4 && name.iter().any(|word| OPENERS.contains(&word.as_str())) {
            1
        } else if control.kind != "link" {
            2
        } else {
            3
        }
    };
    let mut order: Vec<(u8, usize)> = controls.iter().enumerate().map(|(index, control)| (tier(control), index)).collect();
    order.sort_unstable();
    let kept: HashSet<usize> = order.into_iter().take(limit).map(|(_, index)| index).collect();
    let mut index = 0;
    controls.retain(|_| {
        index += 1;
        kept.contains(&(index - 1))
    });
    controls
}

impl Control {
    /// What the planner is shown and answers with: the name, and the area when the name is not enough.
    pub fn listed(&self) -> String {
        if self.within.is_empty() { self.name.clone() } else { format!("{} in {}", self.name, self.within) }
    }

    /// Whether using it opens something rather than changing a setting.
    pub fn expands(&self) -> bool {
        self.kind.starts_with("expander")
    }
}

/// What the app tells planning about its screen: the controls worth offering,
/// and every node with the names of text, text boxes and list items blanked
/// (so only controls' own names and ids leave the UI Automation worker).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ControlList {
    pub controls: Vec<Control>,
    pub nodes: Vec<Candidate>,
}

/// Splits "Bold (Ctrl+B)" or "Save\tCtrl+S" into ("Bold", "Ctrl+B"). Text that
/// is not a shortcut stays part of the name, except after a tab, which is cut.
pub fn split_keys(name: &str) -> (String, String) {
    if let Some((head, tail)) = name.split_once('\t') {
        let keys = if is_keys(tail) { tail.trim() } else { "" };
        return (head.trim().to_owned(), keys.to_owned());
    }
    let trimmed = name.trim_end();
    if let Some(open) = trimmed.rfind('(')
        && trimmed.ends_with(')')
        && is_keys(&trimmed[open + 1..trimmed.len() - 1])
    {
        return (trimmed[..open].trim_end().to_owned(), trimmed[open + 1..trimmed.len() - 1].trim().to_owned());
    }
    (name.trim().to_owned(), String::new())
}

/// Whether `text` reads like a keyboard shortcut ("Ctrl+B", "F5").
fn is_keys(text: &str) -> bool {
    let text = text.trim();
    ["Ctrl+", "Alt+", "Shift+", "Win+"].iter().any(|start| text.starts_with(start))
        || text.strip_prefix('F').is_some_and(|number| matches!(number.parse::<u8>(), Ok(1..=12)))
}

/// What the card can say about a found control: its name as the screen shows
/// it (no accelerator marks or shortcut, at most 60 characters), its shortcut
/// (from the name, or else the control's own accelerator key) and its switch
/// state. A text box or list item holds the person's content, so its name is
/// left out.
pub fn seen(candidate: &Candidate, accelerator: &str) -> Seen {
    let holds_content = matches!(candidate.role, Role::TextField | Role::ListItem) || candidate.control_type == 50020;
    let (head, mut keys) = split_keys(&candidate.name);
    if keys.is_empty() && is_keys(accelerator) {
        keys = accelerator.trim().to_owned();
    }
    Seen {
        name: if holds_content { String::new() } else { without_accelerator(&head).trim().chars().take(60).collect() },
        keys: if holds_content { String::new() } else { keys },
        toggle: candidate.toggle,
        role: candidate.role,
    }
}

/// Drops the `&` that marks a menu accelerator ("&File"), keeping a spoken one ("Sound & video").
fn without_accelerator(name: &str) -> String {
    let mut shown = String::with_capacity(name.len());
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '&' || chars.peek().is_none_or(|next| next.is_whitespace()) {
            shown.push(c);
        }
    }
    shown
}

const NAVIGATION_ITEMS: [&str; 2] = ["NavigationViewItem", "Microsoft.UI.Xaml.Controls.NavigationViewItem"];

/// The kind the planner is told a candidate is, or `None` when it is not a
/// control worth offering (text fields, list items and tree items hold the
/// person's content; the Windows Settings sidebar is the one list worth offering).
fn control_kind(candidate: &Candidate) -> Option<&'static str> {
    Some(match candidate.role {
        Role::Button => match (candidate.expand, candidate.toggle) {
            (Some(1), _) => "expander, open",
            (Some(_), _) => "expander",
            (None, Some(_)) if candidate.class == "ToggleSwitch" => "switch",
            (None, Some(_)) => "toggle button",
            _ => "button",
        },
        Role::MenuItem => "menu item",
        Role::Tab => "tab",
        Role::Checkbox => "checkbox",
        Role::Radio => "radio button",
        Role::ComboBox => "drop-down",
        Role::Slider => "slider",
        Role::Link => "link",
        Role::ListItem if NAVIGATION_ITEMS.contains(&candidate.class.as_str()) => "list item",
        _ => return None,
    })
}

/// The area of a control that is in no named one.
const MAIN_AREA: &str = "main area";

/// The controls worth telling the planner about, in the order given with
/// front windows first, at most `limit`. A control is left out when it is out
/// of view or disabled, is not a control (text, list or tree items), sits in a
/// scroll bar, title bar or tab, is a document's own tab or title button, was
/// already `done`, or has no usable name.
pub fn planner_controls(candidates: &[Candidate], title: &str, done: &[String], limit: usize) -> Vec<Control> {
    let normal_title = normalize(title);
    let document = title.rsplit_once(" - ").map(|(document, _)| normalize(document.trim_start_matches('*')));
    let document = document.filter(|document| document.chars().count() >= 3);
    let done: HashSet<String> = done.iter().map(|name| normalize(name)).collect();
    let mut order: Vec<usize> = (0..candidates.len()).collect();
    order.sort_by_key(|index| candidates[*index].window_rank);
    let pages = on_page(candidates);
    // Names shared by controls in different areas: those are listed with their area.
    let mut areas: HashMap<String, HashSet<&str>> = HashMap::new();
    for candidate in candidates.iter().filter(|c| !c.offscreen && c.enabled && c.role != Role::Link && control_kind(c).is_some()) {
        areas.entry(normalize(&candidate.name)).or_default().insert(&candidate.within);
    }
    let mut seen = HashSet::new();
    let mut controls = Vec::new();
    for index in order {
        let page = pages[index];
        let candidate = &candidates[index];
        if candidate.offscreen || !candidate.enabled {
            continue;
        }
        let Some(kind) = control_kind(candidate) else {
            continue;
        };
        if candidate.under & (UNDER_SCROLLBAR | UNDER_TITLEBAR) != 0
            || (candidate.under & UNDER_TAB != 0 && candidate.role == Role::Button)
        {
            continue;
        }
        if candidate.role == Role::Tab
            && candidates.iter().any(|other| {
                other.role == Role::Button
                    && candidate.rect.contains(other.rect.x, other.rect.y)
                    && candidate.rect.contains(other.rect.right() - 1, other.rect.bottom() - 1)
                    && normalize(&other.name).starts_with("close")
            })
        {
            continue;
        }
        let (name, keys) = split_keys(&candidate.name);
        let shown = without_accelerator(&name).split_whitespace().collect::<Vec<_>>().join(" ");
        let key = normalize(&shown);
        if shown.is_empty() || shown.chars().count() > PLANNER_LABEL {
            continue;
        }
        // A page's title is often the name of a control on it ("Settings").
        if !page && (key == normal_title || document.as_ref().is_some_and(|document| key.starts_with(document.as_str()))) {
            continue;
        }
        if done.contains(&key) && candidate.role != Role::ComboBox {
            continue;
        }
        // More than a few areas is a list of rows ("More actions" on each): one is enough.
        let apart = candidate.role != Role::Link && areas.get(&key).is_some_and(|areas| (2..=3).contains(&areas.len()));
        let within = match (apart, candidate.within.is_empty()) {
            (false, _) => String::new(),
            // Without an area of its own it would read as the obvious choice.
            (true, true) => MAIN_AREA.to_owned(),
            (true, false) => candidate.within.clone(),
        };
        if !seen.insert((page, key, within.clone())) {
            continue;
        }
        controls.push(Control { name: shown, kind, keys, toggle: candidate.toggle.is_some(), page, within });
        if controls.len() == limit {
            break;
        }
    }
    controls
}

/// Lowercases and strips what menus and labels add around a name: `&`
/// accelerators, shortcuts ("Save\tCtrl+S", "Bold (Ctrl+B)"), a trailing
/// ellipsis or colon, and extra whitespace.
pub fn normalize(text: &str) -> String {
    let head = split_keys(text).0;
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

/// Control types that only show or hold things: Text, Image, Group, Pane,
/// Window, ScrollBar and TitleBar. They are scored only when nothing usable is confident.
const PASSIVE: [u32; 7] = [50020, 50006, 50026, 50033, 50032, 50014, 50037];

/// What a search of `candidates` for `spec` settles on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settled {
    /// The confident match, when it can be shown, with its score.
    pub best: Option<(usize, f32)>,
    /// Plausible candidates when no single one is confident, best first.
    pub ambiguous: Vec<usize>,
    /// Why a control that exists is not offered as the best.
    pub miss: Option<Miss>,
}

/// Picks the control for `spec`. A confident match that is disabled is a
/// `Miss::Disabled`, not a target; an exact-name control only out of view
/// (or `scrolled_away`, which the walk saw) is a `Miss::Offscreen`.
pub fn settle(candidates: &[Candidate], spec: &TargetSpec, scrolled_away: bool, limit: usize, floor: f32) -> Settled {
    let label = normalize(&spec.label);
    let mut settled = Settled::default();
    if scrolled_away || candidates.iter().any(|c| c.offscreen && normalize(&c.name) == label) {
        settled.miss = Some(Miss::Offscreen);
    }
    let Some(found) = best(candidates, spec) else {
        return settled;
    };
    if found.is_confident() {
        if candidates[found.index].enabled {
            settled.best = Some((found.index, found.score));
        } else {
            settled.miss = Some(Miss::Disabled);
        }
    } else {
        settled.ambiguous = shortlist(candidates, spec, limit, floor);
    }
    settled
}

/// Scores every candidate and returns the best, with its margin over the runner-up.
pub fn best(candidates: &[Candidate], spec: &TargetSpec) -> Option<Match> {
    let scored = ranked(candidates, spec);
    let (index, top) = *scored.first()?;
    // A twin is the same choice: a link shown twice, or a control and the
    // same-named one it wraps.
    let name = normalize(&candidates[index].name);
    let twin = |other: &Candidate| {
        let this = &candidates[index];
        let wraps = |a: Rect, b: Rect| b.w > 0 && a.contains(b.x, b.y) && a.contains(b.right() - 1, b.bottom() - 1);
        normalize(&other.name) == name
            && ((this.role == Role::Link && other.role == Role::Link) || wraps(this.rect, other.rect) || wraps(other.rect, this.rect))
    };
    let second = scored.iter().skip(1).find(|(other, _)| !twin(&candidates[*other])).map_or(0., |entry| entry.1);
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
    let pages = if spec.page { on_page(candidates) } else { Vec::new() };
    let mut scored: Vec<(usize, f32)> = candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            let mut score = name_score(&normalize(&candidate.name), &label);
            if !spec.id.is_empty() && candidate.id == spec.id {
                score += 0.5;
            }
            if candidate.role == spec.role {
                score += 0.10;
            } else if spec.role != Role::Other {
                score -= 0.05;
            }
            if !candidate.enabled {
                score -= 0.3;
            }
            if candidate.offscreen {
                score -= 0.5;
            }
            score -= 0.05 * candidate.window_rank as f32;
            // The browser's own "Search" or "Share" is not the website's.
            if spec.page && !pages[index] {
                score -= 0.2;
            }
            let area = if candidate.within.is_empty() { MAIN_AREA.to_owned() } else { normalize(&candidate.within) };
            if !near.is_empty() && area == near {
                score += 0.15;
            } else if !near.is_empty()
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
    // Text, images and containers only count when no real control is confident.
    let passive = |index: usize| PASSIVE.contains(&candidates[index].control_type);
    if scored.iter().any(|(index, score)| !passive(*index) && *score >= ACCEPT_SCORE) {
        scored.retain(|(index, _)| !passive(*index));
    }
    scored
}

/// What UI Automation finds at the centre of a control's visible part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Under {
    /// The control itself, or something inside it.
    Same,
    /// A container of it: some apps report nothing finer there.
    Coarse,
    /// One of Clickiee's own windows, such as the card, which will move.
    Ours,
    /// Anything else: another window, or a pop-up, is in the way.
    Other,
}

/// Relates the element at a control's centre to the control. `in_roots`: the
/// top-level window at that point is one of the guided app's.
pub fn classify_hit(is_target: bool, is_descendant: bool, is_ancestor: bool, ours: bool, in_roots: bool) -> Under {
    if ours {
        Under::Ours
    } else if !in_roots {
        Under::Other
    } else if is_target || is_descendant {
        Under::Same
    } else if is_ancestor {
        Under::Coarse
    } else {
        Under::Other
    }
}

/// A name this good counts as the label (the same bar a text hit must clear).
pub const LABEL_FIT: f32 = 0.7;

/// How well a control's name or a line of text fits a step's label, 0..1.
pub fn label_fit(name: &str, label: &str) -> f32 {
    name_score(&normalize(name), &normalize(label))
}

/// The one line of text on screen that reads exactly as `label`, outside
/// `exclude` (the document, where a word is not a control). Two or more such
/// lines say nothing about which is meant, so they give `None`.
pub fn text_match(lines: &[OcrLine], label: &str, exclude: Option<Rect>) -> Option<Rect> {
    let wanted = normalize(label);
    if wanted.is_empty() {
        return None;
    }
    let mut hits = lines.iter().filter(|line| {
        normalize(&line.text) == wanted && exclude.is_none_or(|area| !area.contains(line.rect.center().0, line.rect.center().1))
    });
    let first = hits.next()?;
    hits.next().is_none().then_some(first.rect)
}

/// Whether a line of text inside `area`, grown a little, fits `label`: an
/// unnamed box from a picture model is trusted only when this holds.
pub fn text_in(lines: &[OcrLine], label: &str, area: Rect) -> bool {
    let grown = Rect::new(area.x - 8, area.y - 8, area.w + 16, area.h + 16);
    lines.iter().any(|line| grown.intersection(line.rect).is_some() && label_fit(&line.text, label) >= LABEL_FIT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, x: i32, y: i32) -> OcrLine {
        OcrLine { text: text.into(), rect: Rect::new(x, y, 60, 16) }
    }

    #[test]
    fn a_document_word_is_not_a_control() {
        let document = Rect::new(0, 100, 800, 500);
        let lines = [line("Settings", 20, 300), line("Home", 20, 20)];
        assert_eq!(text_match(&lines, "Settings", Some(document)), None);
        assert_eq!(text_match(&lines, "Settings", None), Some(Rect::new(20, 300, 60, 16)));
        assert_eq!(text_match(&lines, "home", Some(document)), Some(Rect::new(20, 20, 60, 16)));
    }

    #[test]
    fn two_matching_lines_are_not_a_match() {
        let lines = [line("Save", 20, 20), line("Save", 400, 20), line("Save as", 200, 20)];
        assert_eq!(text_match(&lines, "Save", None), None);
        assert_eq!(text_match(&lines, "Save as", None), Some(Rect::new(200, 20, 60, 16)));
        assert_eq!(text_match(&lines, "", None), None);
    }

    #[test]
    fn an_unnamed_box_is_not_trusted() {
        let area = Rect::new(100, 100, 80, 24);
        // Text under the box that is not the label does not confirm it...
        assert!(!text_in(&[line("Cancel", 104, 104)], "Settings", area));
        // ...text of the label does, even a little outside the box...
        assert!(text_in(&[line("Settings", 104, 104)], "Settings", area));
        assert!(text_in(&[line("Settings", 100, 110)], "settings\u{2026}", area));
        // ...and text far from it does not.
        assert!(!text_in(&[line("Settings", 400, 400)], "Settings", area));
        assert!(label_fit("Bold (Ctrl+B)", "Bold") >= LABEL_FIT);
        assert!(label_fit("Cancel", "Settings") < LABEL_FIT);
    }

    fn control(name: &str, role: Role, rank: usize) -> Candidate {
        Candidate { name: name.into(), role, enabled: true, window_rank: rank, ..Default::default() }
    }

    fn names(controls: &[Control]) -> Vec<String> {
        controls.iter().map(|control| format!("{} ({})", control.name, control.kind)).collect()
    }

    #[test]
    fn planner_controls_keep_controls_not_content() {
        let found = planner_controls(
            &[
                control("Close", Role::Button, 1),
                control("&File", Role::MenuItem, 0),
                control("Save\tCtrl+S", Role::MenuItem, 0),
                control("Dear Sam, the password is", Role::TextField, 0),
                control("Quarterly report.docx", Role::ListItem, 0),
                control("file", Role::MenuItem, 0),
                control("   ", Role::Button, 0),
                control("A very long label that is really a sentence of someone's document text", Role::Button, 0),
                control("Home", Role::Tab, 0),
            ],
            "",
            &[],
            10,
        );
        assert_eq!(names(&found), ["File (menu item)", "Save (menu item)", "Home (tab)", "Close (button)"]);
        assert_eq!(found[1].keys, "Ctrl+S");
        let one = planner_controls(&[control("A", Role::Button, 0), control("B", Role::Button, 0)], "", &[], 1);
        assert_eq!(names(&one), ["A (button)"]);
    }

    /// A browser window: two toolbar buttons, then a page with a button, a link and a "Search" of its own.
    fn browser() -> Vec<Candidate> {
        let mut found = vec![
            control("Search", Role::Button, 0),
            control("Bookmark this tab", Role::Button, 0),
            control("Share", Role::Button, 0),
            control("Log in", Role::Link, 0),
            control("Search", Role::Button, 0),
        ];
        for (index, node) in found.iter_mut().enumerate() {
            node.control_type = if node.role == Role::Link { 50005 } else { 50000 };
            node.under = if index >= 2 { UNDER_PAGE } else { 0 };
        }
        found
    }

    #[test]
    fn a_website_offers_its_own_controls_and_links() {
        let all = planner_controls(&browser(), "Share - Google Chrome", &[], 60);
        assert_eq!((usable(&all, true), usable(&all, false)), (3, 5));
        let page = offer(all.clone(), "how do I download these", true, 60);
        assert_eq!(names(&page), ["Share (button)", "Log in (link)", "Search (button)"]);
        // A goal about the browser gets its buttons too, after the page's.
        let both = offer(all.clone(), "how do I bookmark this", true, 60);
        assert_eq!(names(&both).last().unwrap(), "Bookmark this tab (button)");
        // A program is not a website: nothing is left out but the repeated name.
        assert_eq!(offer(all, "download", false, 60).len(), 4);
    }

    #[test]
    fn buttons_that_share_a_name_are_told_apart_by_their_area() {
        let settings = |within: &str, x: i32| Candidate {
            within: within.into(),
            rect: Rect::new(x, 0, 40, 40),
            control_type: 50000,
            ..control("Settings", Role::Button, 0)
        };
        let nodes = vec![settings("", 900), settings("Video Player", 100), control("Share", Role::Button, 0)];
        let offered = offer(planner_controls(&nodes, "", &[], 60), "slow it down", false, 60);
        let listed: Vec<String> = offered.iter().map(Control::listed).collect();
        assert_eq!(listed, ["Settings in main area", "Settings in Video Player", "Share"]);
        let mut wanted = spec("Settings", Role::Button);
        assert!(!best(&nodes, &wanted).unwrap().is_confident());
        wanted.near = "Video Player".into();
        let found = best(&nodes, &wanted).unwrap();
        assert!(found.is_confident() && found.index == 1);
        wanted.near = MAIN_AREA.into();
        let found = best(&nodes, &wanted).unwrap();
        assert!(found.is_confident() && found.index == 0);
    }

    #[test]
    fn a_link_shown_twice_is_one_choice_but_two_buttons_are_not() {
        let twice = |role, control_type| {
            [20, 800].map(|y| Candidate { rect: Rect::new(0, y, 60, 20), control_type, ..control("Help", role, 0) })
        };
        assert!(best(&twice(Role::Link, 50005), &spec("Help", Role::Link)).unwrap().is_confident());
        assert!(!best(&twice(Role::Button, 50000), &spec("Help", Role::Button)).unwrap().is_confident());
    }

    #[test]
    fn a_dialog_over_a_page_counts_as_the_page() {
        let mut windows = browser();
        windows.push(control("Save", Role::Button, 1));
        let offered = offer(planner_controls(&windows, "", &[], 60), "download this", true, 60);
        assert!(names(&offered).contains(&"Save (button)".to_owned()));
    }

    #[test]
    fn a_crowded_page_keeps_what_the_goal_names_then_what_opens_things() {
        let mut crowd: Vec<Candidate> = (0..20).map(|n| control(&format!("Story {n}"), Role::Link, 0)).collect();
        crowd.push(control("Like", Role::Button, 0));
        crowd.push(control("More actions", Role::Button, 0));
        crowd.push(control("Downloads", Role::Link, 0));
        let all = planner_controls(&crowd, "", &[], 60);
        let kept = |limit| names(&offer(all.clone(), "How do I download this?", false, limit));
        assert_eq!(kept(1), ["Downloads (link)"]);
        assert_eq!(kept(2), ["More actions (button)", "Downloads (link)"]);
        assert_eq!(kept(4), ["Story 0 (link)", "Like (button)", "More actions (button)", "Downloads (link)"]);
    }

    #[test]
    fn the_browsers_button_does_not_tie_with_the_websites() {
        let nodes = browser();
        let mut wanted = spec("Search", Role::Button);
        assert!(!best(&nodes, &wanted).unwrap().is_confident());
        wanted.page = true;
        let found = best(&nodes, &wanted).unwrap();
        assert!(found.is_confident() && found.index == 4);
    }

    #[test]
    fn a_control_is_read_the_way_the_screen_names_it() {
        let mut bold = control("Bold (Ctrl+B)", Role::Button, 0);
        bold.toggle = Some(1);
        let bold = seen(&bold, "");
        assert_eq!((bold.name.as_str(), bold.keys.as_str(), bold.toggle), ("Bold", "Ctrl+B", Some(1)));
        // A shortcut the name does not carry comes from the control itself.
        let save = seen_of("&Save", "Ctrl+S");
        assert_eq!((save.name.as_str(), save.keys.as_str()), ("Save", "Ctrl+S"));
        assert_eq!(seen_of("Help", "Hello").keys, "");
        // The person's own text is never read out.
        let mut text = control("Dear Sam, the password is", Role::TextField, 0);
        text.control_type = 50004;
        assert_eq!(seen(&text, "").name, "");
    }

    fn seen_of(name: &str, accelerator: &str) -> Seen {
        seen(&control(name, Role::MenuItem, 0), accelerator)
    }

    #[test]
    fn shortcuts_are_split_from_names() {
        assert_eq!(split_keys("Bold (Ctrl+B)"), ("Bold".into(), "Ctrl+B".into()));
        assert_eq!(split_keys("Strikethrough (Ctrl+Shift+X)"), ("Strikethrough".into(), "Ctrl+Shift+X".into()));
        assert_eq!(split_keys("Save\tCtrl+S"), ("Save".into(), "Ctrl+S".into()));
        assert_eq!(split_keys("Help (F1)"), ("Help".into(), "F1".into()));
        assert_eq!(split_keys("Alt+F4 key"), ("Alt+F4 key".into(), String::new()));
        assert_eq!(split_keys("Paste (special)"), ("Paste (special)".into(), String::new()));
        assert_eq!(split_keys("Page (F13)"), ("Page (F13)".into(), String::new()));
        assert_eq!(normalize("Bold (Ctrl+B)"), "bold");
    }

    fn notepad() -> Vec<Candidate> {
        let mut tab = control("Untitled. Unmodified.", Role::Tab, 0);
        tab.rect = Rect::new(100, 40, 200, 30);
        tab.selected = Some(true);
        let mut close = control("Close Tab", Role::Button, 0);
        close.rect = Rect::new(270, 45, 20, 20);
        close.under = UNDER_TAB;
        let mut vertical = control("Vertical", Role::Button, 0);
        vertical.under = UNDER_SCROLLBAR;
        let mut minimize = control("Minimize", Role::Button, 0);
        minimize.under = UNDER_TITLEBAR;
        let mut bold = control("Bold (Ctrl+B)", Role::Button, 0);
        bold.toggle = Some(0);
        let mut writing = control("Writing tools", Role::Button, 0);
        writing.expand = Some(0);
        vec![
            control("File", Role::MenuItem, 0),
            control("View", Role::MenuItem, 0),
            tab,
            close,
            vertical,
            minimize,
            bold,
            writing,
            control("Settings", Role::Button, 0),
            control("Text editor", Role::TextField, 0),
        ]
    }

    #[test]
    fn document_tabs_scrollbars_and_window_buttons_are_not_offered() {
        let found = names(&planner_controls(&notepad(), "Untitled - Notepad", &[], 60));
        assert_eq!(
            found,
            ["File (menu item)", "View (menu item)", "Bold (toggle button)", "Writing tools (expander)", "Settings (button)"]
        );
        // Without the document-tab rule by title, the tab is still dropped for its close button.
        assert!(!names(&planner_controls(&notepad(), "", &[], 60)).iter().any(|name| name.starts_with("Untitled")));
    }

    #[test]
    fn words_title_button_is_not_offered() {
        let mut title = control("Document1 - Word", Role::Button, 0);
        title.under = 0;
        let candidates = [title, control("Document1", Role::Button, 0), control("Review", Role::Tab, 0)];
        let found = names(&planner_controls(&candidates, "Document1 - Word", &[], 60));
        assert_eq!(found, ["Review (tab)"]);
        // A document part under three characters drops only a name equal to the whole title.
        let short = [control("Ab", Role::Button, 0), control("Ab - App", Role::Button, 0), control("Abc", Role::Button, 0)];
        assert_eq!(names(&planner_controls(&short, "Ab - App", &[], 60)), ["Ab (button)", "Abc (button)"]);
    }

    #[test]
    fn done_controls_are_not_offered_again_except_combo_boxes() {
        let candidates = [
            control("Settings", Role::Button, 0),
            control("Size", Role::ComboBox, 0),
            control("View", Role::MenuItem, 0),
        ];
        let found = names(&planner_controls(&candidates, "", &["settings".into(), "Size".into()], 60));
        assert_eq!(found, ["Size (drop-down)", "View (menu item)"]);
    }

    #[test]
    fn switches_expanders_and_sidebar_items_get_their_own_kind() {
        let mut switch = control("Word wrap", Role::Button, 0);
        switch.toggle = Some(1);
        switch.class = "ToggleSwitch".into();
        let mut open = control("Font", Role::Button, 0);
        open.expand = Some(1);
        let mut sidebar = control("Bluetooth & devices", Role::ListItem, 0);
        sidebar.class = "NavigationViewItem".into();
        let found = planner_controls(&[switch, open, sidebar, control("Photos", Role::ListItem, 0)], "", &[], 60);
        assert_eq!(names(&found), ["Word wrap (switch)", "Font (expander, open)", "Bluetooth & devices (list item)"]);
        assert!(found[0].toggle && !found[1].toggle && found[1].expands());
    }

    fn spec(label: &str, role: Role) -> TargetSpec {
        TargetSpec {
            label: label.into(),
            role,
            near: String::new(),
            ..Default::default()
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
        assert!((strict.score - 0.95).abs() < 1e-6);
        let loose = best(&candidates, &spec("Format", Role::Other)).unwrap();
        assert_eq!(loose.score, 1.);
        let exact = best(&candidates, &spec("Format", Role::Button)).unwrap();
        assert_eq!(exact.score, 1.);
    }

    #[test]
    fn a_button_beats_its_own_text_label() {
        let mut label = candidate("Font", Role::Other, BOX);
        label.control_type = 50020;
        let mut button = candidate("Font", Role::Button, Rect::new(0, 100, 80, 24));
        button.control_type = 50000;
        let candidates = [label, button];
        let found = best(&candidates, &spec("Font", Role::ListItem)).unwrap();
        assert_eq!(found.index, 1);
        assert!(found.is_confident(), "{found:?}");
        // With no real control, the text label can still be the answer.
        let only = best(&candidates[..1], &spec("Font", Role::Other)).unwrap();
        assert_eq!(only.index, 0);
        assert!(only.is_confident());
    }

    #[test]
    fn an_id_breaks_a_name_tie_but_never_matches_alone() {
        let expander = |name: &str, id: &str, y: i32| {
            let mut found = candidate(name, Role::Button, Rect::new(0, y, 80, 24));
            found.id = id.into();
            found
        };
        let candidates = [
            expander("Font", "InternalExpander", 0),
            expander("Font", "OtherExpander", 100),
        ];
        let mut wanted = spec("Font", Role::Button);
        assert!(!best(&candidates, &wanted).unwrap().is_confident());
        wanted.id = "OtherExpander".into();
        let found = best(&candidates, &wanted).unwrap();
        assert_eq!(found.index, 1);
        assert!(found.is_confident());
        // Three controls share one id; the name still decides.
        let same = [
            expander("Appearance", "InternalExpander", 0),
            expander("Font", "InternalExpander", 100),
            expander("Layout", "InternalExpander", 200),
        ];
        wanted.id = "InternalExpander".into();
        assert_eq!(best(&same, &wanted).unwrap().index, 1);
        // An id alone, with a name that matches nothing, is not a match.
        wanted.label = "Something else".into();
        assert!(!best(&same, &wanted).unwrap().is_confident());
    }

    #[test]
    fn what_is_under_a_control_decides_whether_it_is_covered() {
        // (is_target, is_descendant, is_ancestor, ours, in_roots)
        assert_eq!(classify_hit(true, false, false, false, true), Under::Same);
        assert_eq!(classify_hit(false, true, false, false, true), Under::Same);
        assert_eq!(classify_hit(false, false, true, false, true), Under::Coarse);
        assert_eq!(classify_hit(false, false, false, false, true), Under::Other);
        // Another app's window on top, even when the element there looks like the target.
        assert_eq!(classify_hit(true, false, false, false, false), Under::Other);
        // Clickiee's own card or ring is never what covers a control.
        assert_eq!(classify_hit(false, false, false, true, false), Under::Ours);
        assert_eq!(classify_hit(false, false, false, true, true), Under::Ours);
    }

    #[test]
    fn a_disabled_match_is_reported_not_shown() {
        let mut disabled = candidate("Apply", Role::Button, BOX);
        disabled.enabled = false;
        let settled = settle(&[disabled], &spec("Apply", Role::Button), false, 8, 0.5);
        assert_eq!(settled.best, None);
        assert_eq!(settled.miss, Some(Miss::Disabled));
        let offscreen = Candidate { offscreen: true, ..candidate("Apply", Role::Button, BOX) };
        let settled = settle(&[offscreen], &spec("Apply", Role::Button), false, 8, 0.5);
        assert_eq!((settled.best, settled.miss), (None, Some(Miss::Offscreen)));
        let shown = settle(&[candidate("Apply", Role::Button, BOX)], &spec("Apply", Role::Button), false, 8, 0.5);
        assert_eq!(shown.best.map(|(index, _)| index), Some(0));
        assert_eq!(shown.miss, None);
        assert_eq!(settle(&[], &spec("Apply", Role::Button), true, 8, 0.5).miss, Some(Miss::Offscreen));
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
