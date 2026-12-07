//! Commands behind the walkthrough's coach card and highlight overlays.
//!
//! The coach card is clickable but never takes focus (it is a no-activate
//! window), and these commands must not change focus either: the guided
//! app has to stay in the foreground.

use crate::{
    app::{
        allow, walkthrough,
        state::AppState,
        surfaces::{COACH, PANEL, WALK_PREFIX},
    },
    walkthrough::{CoachPayload, WalkCommand, WalkFrame},
};
use tauri::{AppHandle, Manager, WebviewWindow};

fn overlay(window: &WebviewWindow) -> Result<(), String> {
    if window.label().starts_with(WALK_PREFIX) {
        Ok(())
    } else {
        Err("This window cannot perform that action.".into())
    }
}

/// The person pressed a button on the coach card. A command for a walkthrough
/// that already ended is ignored.
#[tauri::command]
pub fn walk_control(
    app: AppHandle,
    window: WebviewWindow,
    walk: u64,
    command: WalkCommand,
) -> Result<(), String> {
    allow(&window, &[COACH, PANEL])?;
    walkthrough::command(&app, walk, command);
    Ok(())
}

/// An overlay painted the highlight for `revision`.
#[tauri::command]
pub fn walk_presented(
    app: AppHandle,
    window: WebviewWindow,
    walk: u64,
    revision: u32,
) -> Result<(), String> {
    overlay(&window)?;
    walkthrough::presented(&app, walk, revision);
    Ok(())
}

/// The latest frame for the calling overlay's monitor.
#[tauri::command]
pub fn current_walk_frame(app: AppHandle, window: WebviewWindow) -> Result<Option<WalkFrame>, String> {
    overlay(&window)?;
    Ok(app.state::<AppState>().surfaces.walk_frame(window.label()))
}

/// What the coach card should show now.
#[tauri::command]
pub fn current_coach(app: AppHandle, window: WebviewWindow) -> Result<Option<CoachPayload>, String> {
    allow(&window, &[COACH])?;
    Ok(app.state::<AppState>().surfaces.coach())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        platform::Rect,
        walkthrough::{
            Beacon, CoachState, WalkHighlight, WalkPhase,
            machine::{PauseReason, Recovery},
        },
    };
    use serde_json::json;

    #[test]
    fn commands_arrive_from_the_webview_in_snake_case() {
        let commands: Vec<WalkCommand> = serde_json::from_value(json!([
            "next", "back", "skip", "pause", "resume", "retry", "replay", "stop", "continue"
        ]))
        .unwrap();
        assert_eq!(commands.len(), 9);
        assert_eq!(commands[0], WalkCommand::Next);
        assert_eq!(commands[7], WalkCommand::Stop);
        assert_eq!(commands[8], WalkCommand::Continue);
        assert!(serde_json::from_value::<WalkCommand>(json!("Next")).is_err());
    }

    #[test]
    fn frames_reach_the_overlay_with_local_pixels_and_optional_parts() {
        let frame = WalkFrame {
            walk: 3,
            revision: 2,
            frame: 5,
            monitor: Rect::new(-1920, 0, 1920, 1080),
            visible: true,
            highlight: Some(WalkHighlight { rect: Rect::new(10, 20, 30, 40), index: 1, pulse: false }),
            beacon: Some(Beacon { from: (1, 2), to: (3, 4) }),
        };
        let value = serde_json::to_value(frame).unwrap();
        assert_eq!(value["walk"], 3);
        assert_eq!(value["monitor"]["x"], -1920);
        assert_eq!(value["highlight"]["rect"]["w"], 30);
        assert_eq!(value["highlight"]["pulse"], false);
        assert_eq!(value["beacon"]["from"], json!([1, 2]));
        let empty = WalkFrame { highlight: None, beacon: None, visible: false, ..frame };
        let value = serde_json::to_value(empty).unwrap();
        assert!(value["highlight"].is_null() && value["beacon"].is_null());
    }

    #[test]
    fn the_coach_state_reaches_the_card_in_snake_case() {
        let payload = CoachPayload {
            walk: 1,
            session: 9,
            state: CoachState {
                phase: WalkPhase::WaitingForUserAction,
                index: 0,
                count: 4,
                instruction: "Click File".into(),
                hint: Some("It is in the menu bar".into()),
                status: Some("Looking for it".into()),
                pause: Some(PauseReason::ForegroundLost),
                recovery: Some(Recovery::Failed { message: "No".into() }),
                can_back: false,
                can_next: true,
                can_retry: false,
                can_replay: false,
                proven: false,
                can_continue: false,
                label: String::new(),
                detail: "It's at the top left.".into(),
                unsure: false,
            },
        };
        let value = serde_json::to_value(&payload).unwrap();
        assert_eq!(value["state"]["phase"], "waiting_for_user_action");
        assert_eq!(value["state"]["pause"], "foreground_lost");
        assert_eq!(value["state"]["recovery"], json!({ "kind": "failed", "message": "No" }));
        assert_eq!(value["state"]["status"], "Looking for it");
        assert_eq!(value["state"]["detail"], "It's at the top left.");
        assert_eq!(value["state"]["unsure"], false);
        assert_eq!(value["state"]["can_next"], true);
        assert_eq!(
            serde_json::to_value(Recovery::NotFound { miss: None }).unwrap(),
            json!({ "kind": "not_found", "miss": null })
        );
    }
}
