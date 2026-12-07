//! What a control's own state says about whether a step worked. Pure.
//!
//! The actor reads a [`ControlState`] when a control is found and again after
//! the person acts; [`judge`] compares the two. Text is never kept here: a
//! value is only a hash, so two readings can be compared and no more.

use super::Role;

/// The few states of a control that tell a step worked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControlState {
    /// 0 off, 1 on, 2 mixed.
    pub toggle: Option<i32>,
    /// 0 collapsed, 1 expanded.
    pub expand: Option<i32>,
    pub selected: Option<bool>,
    /// A hash of the value (a combo box's choice, a slider's position), never the text.
    pub value: Option<u64>,
}

impl ControlState {
    /// Whether the control reports any state a click would change.
    fn has_state(&self) -> bool {
        self.toggle.is_some() || self.expand.is_some() || self.selected.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    Toggled,
    Valued,
    Selected,
    TextSelected,
    Opened,
    NextVisible,
    Gone,
    Clicked,
    Nothing,
}

impl Evidence {
    /// The control itself shows that the step worked.
    pub fn proven(self) -> bool {
        matches!(self, Self::Toggled | Self::Valued | Self::Selected | Self::TextSelected)
    }
}

/// What the states before and after say. `now` is `None` when the control is
/// gone; `clicked` is whether the person's mouse landed on it.
pub fn judge(role: Role, before: ControlState, now: Option<ControlState>, clicked: bool, next_visible: bool) -> Evidence {
    if matches!(role, Role::ComboBox | Role::Slider) {
        return if now.is_some_and(|now| now.value.is_some() && now.value != before.value) {
            Evidence::Valued
        } else if next_visible {
            Evidence::NextVisible
        } else if before.value.is_none() && clicked {
            Evidence::Clicked
        } else {
            Evidence::Nothing
        };
    }
    if let Some(now) = now {
        if before.toggle.is_some() && now.toggle.is_some() && now.toggle != before.toggle {
            return Evidence::Toggled;
        }
        if before.selected == Some(false) && now.selected == Some(true) {
            return Evidence::Selected;
        }
        if before.expand == Some(0) && now.expand == Some(1) {
            return Evidence::Opened;
        }
    }
    if next_visible {
        Evidence::NextVisible
    } else if now.is_none() && clicked {
        Evidence::Gone
    } else if clicked && !before.has_state() {
        Evidence::Clicked
    } else {
        Evidence::Nothing
    }
}

/// Polls in a row a new value must hold before it counts: scrolling through a
/// list changes it on every poll.
pub const VALUE_POLLS: u8 = 4;
/// Polls in a row a selection must hold: a drag in progress is not finished.
pub const SELECTION_POLLS: u8 = 3;

/// Decides when a change seen while the person is still acting has settled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Steady {
    seen: Option<(Evidence, Option<u64>)>,
    count: u8,
}

impl Steady {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Feeds one poll (`value` is the control's value hash now). Returns the
    /// evidence once it is steady enough to advance on.
    pub fn poll(&mut self, evidence: Evidence, value: Option<u64>) -> Option<Evidence> {
        let needed = match evidence {
            Evidence::Toggled | Evidence::Selected | Evidence::Opened => return Some(evidence),
            Evidence::Valued => VALUE_POLLS,
            Evidence::TextSelected => SELECTION_POLLS,
            _ => {
                self.reset();
                return None;
            }
        };
        let seen = (evidence, value);
        self.count = if self.seen == Some(seen) { self.count.saturating_add(1) } else { 1 };
        self.seen = Some(seen);
        (self.count >= needed).then_some(evidence)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: ControlState = ControlState { toggle: None, expand: None, selected: None, value: None };

    fn valued(hash: u64) -> ControlState {
        ControlState { value: Some(hash), ..NONE }
    }

    fn toggle(state: i32) -> ControlState {
        ControlState { toggle: Some(state), ..NONE }
    }

    #[test]
    fn row_1_a_changed_value_on_a_combo_box_or_slider_is_valued() {
        assert_eq!(judge(Role::ComboBox, valued(1), Some(valued(2)), false, false), Evidence::Valued);
        assert_eq!(judge(Role::Slider, valued(1), Some(valued(2)), true, true), Evidence::Valued);
        assert_eq!(judge(Role::ComboBox, NONE, Some(valued(2)), false, false), Evidence::Valued);
    }

    #[test]
    fn row_2_the_next_control_showing_counts_for_a_combo_box() {
        assert_eq!(judge(Role::ComboBox, valued(1), Some(valued(1)), true, true), Evidence::NextVisible);
        assert_eq!(judge(Role::Slider, NONE, Some(NONE), false, true), Evidence::NextVisible);
    }

    #[test]
    fn row_3_a_click_on_a_combo_box_that_reports_no_value_is_all_there_is() {
        assert_eq!(judge(Role::ComboBox, NONE, Some(NONE), true, false), Evidence::Clicked);
    }

    #[test]
    fn row_4_a_combo_box_that_reports_a_value_and_did_not_change_proves_nothing() {
        assert_eq!(judge(Role::ComboBox, valued(1), Some(valued(1)), true, false), Evidence::Nothing);
        assert_eq!(judge(Role::ComboBox, NONE, Some(NONE), false, false), Evidence::Nothing);
        // A combo box that vanished says nothing either, however it was clicked.
        assert_eq!(judge(Role::ComboBox, valued(1), None, true, false), Evidence::Nothing);
    }

    #[test]
    fn row_5_a_flipped_toggle_is_toggled() {
        assert_eq!(judge(Role::Button, toggle(0), Some(toggle(1)), false, false), Evidence::Toggled);
        assert_eq!(judge(Role::Checkbox, toggle(1), Some(toggle(0)), true, true), Evidence::Toggled);
        assert_eq!(judge(Role::Button, toggle(1), Some(toggle(1)), false, false), Evidence::Nothing);
    }

    #[test]
    fn row_6_an_item_becoming_selected_is_selected() {
        let off = ControlState { selected: Some(false), ..NONE };
        let on = ControlState { selected: Some(true), ..NONE };
        assert_eq!(judge(Role::Tab, off, Some(on), false, false), Evidence::Selected);
        assert_eq!(judge(Role::Tab, on, Some(off), false, false), Evidence::Nothing);
    }

    #[test]
    fn row_7_a_menu_that_opened_is_opened() {
        let closed = ControlState { expand: Some(0), ..NONE };
        let open = ControlState { expand: Some(1), ..NONE };
        assert_eq!(judge(Role::MenuItem, closed, Some(open), false, false), Evidence::Opened);
        assert_eq!(judge(Role::MenuItem, open, Some(closed), true, false), Evidence::Nothing);
    }

    #[test]
    fn row_8_the_next_control_showing_counts_when_the_state_did_not_change() {
        assert_eq!(judge(Role::Button, NONE, Some(NONE), false, true), Evidence::NextVisible);
        assert_eq!(judge(Role::MenuItem, NONE, None, true, true), Evidence::NextVisible);
    }

    #[test]
    fn row_9_a_control_that_went_away_after_a_click_is_gone() {
        assert_eq!(judge(Role::Button, NONE, None, true, false), Evidence::Gone);
        assert_eq!(judge(Role::Button, toggle(0), None, true, false), Evidence::Gone);
    }

    #[test]
    fn row_10_a_click_on_a_control_with_no_state_to_read_is_clicked() {
        assert_eq!(judge(Role::Button, NONE, Some(NONE), true, false), Evidence::Clicked);
        // One that reports state and showed no change is not.
        assert_eq!(judge(Role::Button, toggle(1), Some(toggle(1)), true, false), Evidence::Nothing);
    }

    #[test]
    fn row_11_anything_else_is_nothing() {
        assert_eq!(judge(Role::Button, NONE, Some(NONE), false, false), Evidence::Nothing);
        assert_eq!(judge(Role::Button, NONE, None, false, false), Evidence::Nothing);
    }

    #[test]
    fn a_value_must_settle_before_advancing() {
        let mut steady = Steady::default();
        // Scrolling through a list: a new value on each poll never settles.
        for hash in 1..=10 {
            assert_eq!(steady.poll(Evidence::Valued, Some(hash)), None);
        }
        // The same new value on four polls in a row does.
        let mut steady = Steady::default();
        for _ in 0..3 {
            assert_eq!(steady.poll(Evidence::Valued, Some(7)), None);
        }
        assert_eq!(steady.poll(Evidence::Valued, Some(7)), Some(Evidence::Valued));
        // Losing it in between starts the count again.
        let mut steady = Steady::default();
        steady.poll(Evidence::Valued, Some(7));
        steady.poll(Evidence::Valued, Some(7));
        steady.poll(Evidence::Nothing, None);
        assert_eq!(steady.poll(Evidence::Valued, Some(7)), None);
    }

    #[test]
    fn a_selection_must_hold_for_three_polls_and_a_toggle_counts_at_once() {
        let mut steady = Steady::default();
        assert_eq!(steady.poll(Evidence::TextSelected, None), None);
        assert_eq!(steady.poll(Evidence::TextSelected, None), None);
        assert_eq!(steady.poll(Evidence::TextSelected, None), Some(Evidence::TextSelected));
        for evidence in [Evidence::Toggled, Evidence::Selected, Evidence::Opened] {
            assert_eq!(Steady::default().poll(evidence, None), Some(evidence));
        }
        assert_eq!(Steady::default().poll(Evidence::Clicked, None), None);
    }

    #[test]
    fn only_a_change_in_the_control_itself_is_proof() {
        assert!(Evidence::Toggled.proven() && Evidence::Valued.proven());
        assert!(Evidence::Selected.proven() && Evidence::TextSelected.proven());
        assert!(!Evidence::Opened.proven() && !Evidence::NextVisible.proven());
        assert!(!Evidence::Gone.proven() && !Evidence::Clicked.proven() && !Evidence::Nothing.proven());
    }
}
