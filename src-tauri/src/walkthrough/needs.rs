//! Which steps act on selected text, and the "select the text" step that must
//! come first when nothing is selected. Pure.

use super::{Expectation, ExpectedAction, PlannedStep, Role, TargetSpec, matching::normalize};

/// Controls that act on the selection in any app that has them.
const ALWAYS: [&str; 13] = [
    "bold", "italic", "underline", "strikethrough", "subscript", "superscript", "highlight",
    "text highlight color", "clear formatting", "clear all formatting", "copy", "cut", "change case",
];

/// Controls that act on the selection only in word processors and similar apps
/// (in Notepad, "Font" is a setting for the whole app).
const RICH_TEXT_ONLY: [&str; 10] = [
    "font", "font size", "font color", "increase font size", "decrease font size", "bullets",
    "numbering", "align left", "center", "align right",
];

const RICH_TEXT_APPS: [&str; 6] = ["winword.exe", "powerpnt.exe", "outlook.exe", "onenote.exe", "wordpad.exe", "soffice.bin"];

/// Programs where "Copy" and "Cut" act on files or pages, not on text.
const FILE_AND_PAGE_APPS: [&str; 8] =
    ["explorer.exe", "chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe", "arc.exe"];

/// Whether a control acts on selected text, comparing its whole normalized label.
pub fn needs_selection(label: &str, exe: &str) -> bool {
    let exe = exe.to_ascii_lowercase();
    if FILE_AND_PAGE_APPS.contains(&exe.as_str()) {
        return false;
    }
    let label = normalize(label);
    ALWAYS.contains(&label.as_str()) || (RICH_TEXT_APPS.contains(&exe.as_str()) && RICH_TEXT_ONLY.contains(&label.as_str()))
}

/// Words that name a piece of text already in the document.
const TEXT_UNITS: [&str; 14] = [
    "sentence", "sentences", "word", "words", "paragraph", "paragraphs", "line", "lines",
    "text", "title", "heading", "phrase", "letter", "letters",
];

/// Words for changes that apply to selected text.
const TEXT_EDITS: [&str; 28] = [
    "bold", "italic", "italics", "underline", "strikethrough", "highlight", "format",
    "font", "color", "colour", "size", "bigger", "smaller", "larger", "bullet", "bullets",
    "indent", "align", "center", "centre", "copy", "cut", "uppercase", "lowercase",
    "capitalize", "capitalise", "link", "heading",
];

/// Words that can start the name of a piece of text ("the first sentence").
const DETERMINERS: [&str; 9] = ["the", "this", "that", "these", "those", "my", "a", "an", "all"];

/// For a task that changes text already there ("make the first sentence
/// bold"), the text to select first ("the first sentence"); `None` otherwise.
pub fn text_to_select(goal: &str) -> Option<String> {
    let lowered = goal.to_lowercase();
    let words: Vec<&str> = lowered.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).collect();
    let unit = words.iter().position(|word| TEXT_UNITS.contains(word))?;
    let edits = words.iter().enumerate().any(|(index, word)| index != unit && TEXT_EDITS.contains(word));
    if !edits {
        return None;
    }
    let start = (unit.saturating_sub(3)..unit).find(|&index| DETERMINERS.contains(&words[index]));
    Some(match start {
        Some(start) => words[start..=unit].join(" "),
        None => format!("the {}", words[unit]),
    })
}

/// The step that asks the person to select text. `text` names it ("the first sentence").
pub fn select_step(text: Option<&str>) -> PlannedStep {
    PlannedStep {
        instruction: match text {
            Some(text) => format!("Select {text}."),
            None => "Select the text you want to change.".into(),
        },
        target: TargetSpec { label: "document".into(), role: Role::TextField, ..Default::default() },
        action: ExpectedAction::Select,
        expect: Expectation::TextSelected,
        hint: "Drag across the text, or hold Shift and use the arrow keys.".into(),
        needs_selection: false,
    }
}

/// Marks the steps that act on selected text. When none is selected (`Some(false)`)
/// or it can't be told (`None`), adds one select step before the first of them.
pub fn with_selection(mut steps: Vec<PlannedStep>, selected: Option<bool>, goal: &str, exe: &str) -> Vec<PlannedStep> {
    for step in &mut steps {
        step.needs_selection = step.action != ExpectedAction::Select && needs_selection(&step.target.label, exe);
    }
    let Some(first) = steps.iter().position(|step| step.needs_selection) else {
        return steps;
    };
    let already = steps[..first].iter().any(|step| step.action == ExpectedAction::Select);
    if selected != Some(true) && !already {
        let text = text_to_select(goal);
        steps.insert(first, select_step(text.as_deref()));
        steps.truncate(super::MAX_STEPS);
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::walkthrough::routes::planned_step;

    #[test]
    fn bold_needs_a_selection_everywhere_but_font_size_only_in_rich_text() {
        assert!(needs_selection("Bold (Ctrl+B)", "notepad.exe"));
        assert!(needs_selection("Bold", "WINWORD.EXE"));
        assert!(needs_selection("Change case", "notepad.exe"));
        assert!(!needs_selection("Font size", "notepad.exe"));
        assert!(needs_selection("Font size", "WINWORD.EXE"));
        assert!(needs_selection("Align Left", "wordpad.exe"));
        assert!(!needs_selection("Boldly go", "winword.exe"));
        assert!(!needs_selection("Settings", "winword.exe"));
    }

    #[test]
    fn copying_files_needs_no_text_selection() {
        assert!(!needs_selection("Copy", "explorer.exe"));
        assert!(!needs_selection("Cut", "chrome.exe"));
        assert!(needs_selection("Copy", "notepad.exe"));
    }

    fn click(label: &str) -> PlannedStep {
        planned_step(label, Role::Button, false, "")
    }

    #[test]
    fn selected_text_skips_the_select_step() {
        let steps = with_selection(vec![click("Bold")], Some(true), "make a word bold", "notepad.exe");
        assert_eq!(steps.len(), 1);
        assert!(steps[0].needs_selection);
        for selected in [Some(false), None] {
            let steps = with_selection(vec![click("Bold")], selected, "make the first sentence bold", "notepad.exe");
            assert_eq!(steps.len(), 2);
            assert_eq!(steps[0].instruction, "Select the first sentence.");
            assert_eq!(steps[0].action, ExpectedAction::Select);
            assert!(!steps[0].needs_selection && steps[1].needs_selection);
        }
        let steps = with_selection(vec![click("Bold")], Some(false), "turn on bold", "notepad.exe");
        assert_eq!(steps[0].instruction, "Select the text you want to change.");
    }

    #[test]
    fn the_select_step_goes_before_the_first_flagged_step_only_once() {
        let steps = with_selection(vec![click("Settings"), click("Bold"), click("Italic")], None, "x", "notepad.exe");
        let labels: Vec<_> = steps.iter().map(|step| step.target.label.as_str()).collect();
        assert_eq!(labels, ["Settings", "document", "Bold", "Italic"]);
        // A plan that already selects first is left alone, and tasks about no selection are too.
        let again = with_selection(steps.clone(), None, "x", "notepad.exe");
        assert_eq!(again.len(), 4);
        assert_eq!(with_selection(vec![click("Settings")], Some(false), "x", "notepad.exe").len(), 1);
        assert!(with_selection(vec![], None, "x", "notepad.exe").is_empty());
    }

    #[test]
    fn tasks_that_change_existing_text_name_the_text_to_select() {
        assert_eq!(text_to_select("How do I make the first sentence bold?").as_deref(), Some("the first sentence"));
        assert_eq!(text_to_select("italicize this word, make it italic").as_deref(), Some("this word"));
        assert_eq!(text_to_select("underline heading").as_deref(), Some("the heading"));
        assert_eq!(text_to_select("How do I turn on word wrap?"), None);
        assert_eq!(text_to_select("change the font of the app"), None);
        assert_eq!(text_to_select("save the file"), None);
    }
}
