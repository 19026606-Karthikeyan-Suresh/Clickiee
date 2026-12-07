//! What the card says about a step, from what the control is actually called
//! and where it is. Pure: strings in, strings out.

use super::Role;
use crate::platform::Rect;

/// "at the top right", "on the left", "in the middle" of the window: the
/// window is split in thirds each way and the target's centre decides.
pub fn place(target: Rect, window: Rect) -> &'static str {
    let (x, y) = target.center();
    let third = |at: i32, start: i32, extent: i32| {
        let extent = i64::from(extent.max(1));
        let offset = i64::from(at - start).clamp(0, extent - 1);
        (offset * 3 / extent) as usize
    };
    let (column, row) = (third(x, window.x, window.w), third(y, window.y, window.h));
    [
        ["at the top left", "at the top", "at the top right"],
        ["on the left", "in the middle", "on the right"],
        ["at the bottom left", "at the bottom", "at the bottom right"],
    ][row][column]
}

/// The step's instruction, naming the control the way the screen does.
pub fn instruction(name: &str, role: Role) -> String {
    match role {
        Role::ComboBox | Role::Slider => format!("Choose a value in \u{201c}{name}\u{201d}."),
        Role::TextField => format!("Type in \u{201c}{name}\u{201d}, then press Enter."),
        Role::Tab => format!("Open the \u{201c}{name}\u{201d} tab."),
        _ => format!("Click \u{201c}{name}\u{201d}."),
    }
}

/// The extra line under the instruction: where the control is, what comes
/// next, a shortcut, and what a switch that is on now will do.
pub fn detail(place: &str, next: Option<&str>, keys: &str, toggle: Option<i32>) -> String {
    let mut parts = Vec::new();
    if !place.is_empty() {
        parts.push(format!("It's {place}."));
    }
    if let Some(next) = next.filter(|next| !next.is_empty()) {
        parts.push(format!("Next: \u{201c}{next}\u{201d}."));
    }
    if !keys.is_empty() {
        parts.push(format!("Or press {keys}."));
    }
    if toggle == Some(1) {
        parts.push("It's on now, so this turns it off.".to_owned());
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_one_of_nine() {
        let window = Rect::new(100, 100, 900, 600);
        let at = |x: i32, y: i32| place(Rect::new(x - 5, y - 5, 10, 10), window);
        assert_eq!(at(150, 150), "at the top left");
        assert_eq!(at(550, 150), "at the top");
        assert_eq!(at(950, 150), "at the top right");
        assert_eq!(at(150, 400), "on the left");
        assert_eq!(at(550, 400), "in the middle");
        assert_eq!(at(950, 400), "on the right");
        assert_eq!(at(150, 650), "at the bottom left");
        assert_eq!(at(550, 650), "at the bottom");
        assert_eq!(at(950, 650), "at the bottom right");
        // A target at the very edge, or past it, stays in the corner.
        assert_eq!(place(Rect::new(995, 95, 20, 10), window), "at the top right");
    }

    #[test]
    fn each_role_has_its_own_instruction() {
        assert_eq!(instruction("Settings", Role::Button), "Click \u{201c}Settings\u{201d}.");
        assert_eq!(instruction("View", Role::MenuItem), "Click \u{201c}View\u{201d}.");
        assert_eq!(instruction("Size", Role::ComboBox), "Choose a value in \u{201c}Size\u{201d}.");
        assert_eq!(instruction("Zoom", Role::Slider), "Choose a value in \u{201c}Zoom\u{201d}.");
        assert_eq!(instruction("Find", Role::TextField), "Type in \u{201c}Find\u{201d}, then press Enter.");
        assert_eq!(instruction("Layout", Role::Tab), "Open the \u{201c}Layout\u{201d} tab.");
    }

    #[test]
    fn the_detail_keeps_only_the_parts_that_apply() {
        let full = detail("at the top right", Some("Font"), "Ctrl+B", Some(1));
        assert_eq!(
            full,
            "It's at the top right. Next: \u{201c}Font\u{201d}. Or press Ctrl+B. It's on now, so this turns it off."
        );
        assert_eq!(detail("at the top right", Some("Font"), "", None), "It's at the top right. Next: \u{201c}Font\u{201d}.");
        assert_eq!(detail("on the left", None, "Ctrl+B", Some(0)), "It's on the left. Or press Ctrl+B.");
        assert_eq!(detail("on the left", Some(""), "", Some(2)), "It's on the left.");
        assert_eq!(detail("", None, "", None), "");
    }
}
