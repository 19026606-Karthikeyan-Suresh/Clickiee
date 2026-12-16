//! UI Automation worker. One MTA thread owns the UIA client and the element
//! last inspected under the pointer, so approvals and selection checks can be
//! re-verified against exactly what the user saw.

use super::window::{Source, describe};
use crate::{
    platform::{BLOCKED, Context, Point, Rect},
    services::{privacy, signals},
    walkthrough::{
        Miss, Role, Seen, TargetSpec, UIA_FIND_BUDGET, UIA_MAX_NODES,
        evidence::ControlState,
        matching::{self, Candidate},
    },
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Instant,
};
use uuid::Uuid;
use windows::{
    Win32::{
        Foundation::{HWND, POINT, RECT},
        System::{Com::*, Ole::*},
        UI::Accessibility::*,
    },
    core::Interface,
};

pub const STALE: &str = "The control changed. Reopen the panel at the target.";
const TEXT_LIMIT: i32 = 2048;
const LABEL_LIMIT: usize = 256;
/// The longest draft prompt read from a chat box, in UTF-16 units.
const DRAFT_LIMIT: i32 = 8000;
/// The fewest words a draft needs before improving it is offered.
const DRAFT_WORDS: usize = 8;

fn changed(reason: &str) -> String {
    format!("{reason} Reopen the panel at the target.")
}

/// What the pointer is resting on, as far as UI Automation can tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Suggestion {
    /// Selected text in an editable field the user could rewrite.
    Rewrite,
    /// Text the user highlighted to learn about (or read-only selected text).
    Highlight,
    /// Text that mentions a concrete meeting or appointment.
    ReviewEvent,
    /// A button or toggle Clickiee could press after approval.
    Activate,
    /// Readable text (a word or short phrase) under the pointer.
    Read,
    /// What the user is typing in the message box of an AI chat app or site,
    /// read after they paused.
    Draft,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Invoke,
    Toggle(i32),
}

#[derive(Clone, Serialize)]
pub struct Preview {
    pub id: Uuid,
    pub action: &'static str,
    pub control: String,
    pub app: String,
    pub state: Option<&'static str>,
}

#[derive(Clone)]
pub struct Observation {
    pub source: Source,
    pub bounds: Rect,
    pub kind: Suggestion,
    /// Scrubbed context. `text` is the selection, else the phrase under the
    /// pointer, else the control name; `paragraph` is the surrounding line.
    pub context: Context,
    /// The scrubbed word-to-phrase span under the pointer, if any.
    pub phrase: String,
    /// Set only for an editable selection, which Clickiee may replace.
    pub fingerprint: Option<[u8; 32]>,
    pub selection_digest: Option<[u8; 32]>,
    pub preview: Option<Preview>,
    pub same_target: bool,
    pub generation: u64,
    /// A highlight UI Automation couldn't read: offer to copy it instead.
    pub copy: bool,
}

struct Target {
    element: IUIAutomationElement,
    source: Source,
    kind: Suggestion,
    generation: u64,
    label_hash: [u8; 32],
    fingerprint: Option<[u8; 32]>,
    action: Option<(Uuid, ActionTarget)>,
}

struct ActionTarget {
    element: IUIAutomationElement,
    label_hash: [u8; 32],
    action: Action,
}

pub enum Request {
    Inspect {
        generation: u64,
        point: (i32, i32),
        blocklist: Vec<String>,
        /// Where the highlighting drag started, when this is a highlight.
        highlight: Option<Point>,
        text_pointer_down: bool,
    },
    Approve {
        generation: u64,
        id: Uuid,
        blocklist: Vec<String>,
        cancelled: std::sync::Arc<AtomicBool>,
        reply: tokio::sync::oneshot::Sender<Result<(), String>>,
    },
    VerifySelection {
        generation: u64,
        blocklist: Vec<String>,
        reply: mpsc::SyncSender<Result<(), String>>,
    },
    /// The text box with keyboard focus, read only when the foreground window
    /// passes the privacy guard and is an AI chat app or site (built in or in
    /// `chats`), the box is editable and not protected. Answered through the
    /// same callback as [`Request::Inspect`], with a [`Suggestion::Draft`].
    InspectFocus {
        generation: u64,
        blocklist: Vec<String>,
        chats: Vec<String>,
    },
    /// Is the point on empty, non-interactive space (no text, no controls)?
    HitTest {
        point: Point,
        reply: Box<dyn FnOnce(bool) + Send>,
    },
    Reset,
    /// Finds the control a walkthrough step names inside the app's windows and
    /// remembers it under `token` (the walkthrough revision) when confident.
    WalkFind {
        token: u64,
        pid: u32,
        /// Window handles of the app's visible top-level windows, front to back.
        roots: Vec<isize>,
        spec: TargetSpec,
        blocklist: Vec<String>,
        reply: tokio::sync::oneshot::Sender<Result<FindResult, String>>,
    },
    /// The labels of the app's visible menus, buttons, tabs and similar
    /// controls, for planning a walkthrough. Scrubbed; document text, list
    /// items and password fields are never included.
    Controls {
        pid: u32,
        /// Window handles of the app's visible top-level windows, front to back.
        roots: Vec<isize>,
        blocklist: Vec<String>,
        reply: tokio::sync::oneshot::Sender<Result<matching::ControlList, String>>,
    },
    /// Where the remembered control is now.
    WalkBounds {
        token: u64,
        reply: tokio::sync::oneshot::Sender<TargetState>,
    },
    /// The control under a point (after a picture result) and how well its
    /// name fits `label`. It is remembered as the target only when the fit is
    /// good, so a control that merely sits there is never tracked.
    WalkElementAt {
        token: u64,
        /// Window handles of the app's visible top-level windows.
        roots: Vec<isize>,
        point: Point,
        label: String,
        reply: tokio::sync::oneshot::Sender<Option<(Rect, f32)>>,
    },
    /// The document or text box a select step would point at, remembering
    /// nothing. Words inside it are not controls.
    WalkTextAreaRect {
        pid: u32,
        roots: Vec<isize>,
        blocklist: Vec<String>,
        reply: tokio::sync::oneshot::Sender<Option<Rect>>,
    },
    /// Whether keyboard focus is on the remembered control.
    WalkFocusIs {
        token: u64,
        reply: tokio::sync::oneshot::Sender<bool>,
    },
    /// Whether a control matching `spec` is confidently found on screen. It
    /// keeps nothing, so the remembered target is not disturbed.
    WalkVisible {
        pid: u32,
        roots: Vec<isize>,
        spec: TargetSpec,
        blocklist: Vec<String>,
        reply: tokio::sync::oneshot::Sender<bool>,
    },
    /// The remembered control's state when it was found and now (`None` now
    /// when it is gone). `None` when nothing is remembered under that token.
    WalkProbe {
        token: u64,
        reply: tokio::sync::oneshot::Sender<Option<(ControlState, Option<ControlState>)>>,
    },
    /// The largest visible document or text box in the front window of the
    /// app, remembered as the target of a select step. `None` when there is none.
    WalkTextArea {
        token: u64,
        pid: u32,
        roots: Vec<isize>,
        blocklist: Vec<String>,
        reply: tokio::sync::oneshot::Sender<Result<Option<Rect>, String>>,
    },
    /// Whether text is selected in the largest document or text box of the
    /// app's front window. `None` when there is none or it can't say. Reads
    /// the selection only (never the text) and keeps no element.
    WalkSelection {
        pid: u32,
        roots: Vec<isize>,
        blocklist: Vec<String>,
        reply: tokio::sync::oneshot::Sender<Option<bool>>,
    },
    /// Whether text is highlighted in the remembered control. Never reads
    /// the selected text beyond telling it apart from whitespace.
    WalkHasSelection {
        token: u64,
        reply: tokio::sync::oneshot::Sender<bool>,
    },
    WalkRelease,
}

/// A confident match: where it is, its 0..1 score and what the card may say
/// about it (its name, scrubbed, and shortcut). Planning asks for the other
/// labels separately, through [`Request::Controls`].
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub rect: Rect,
    pub score: f32,
    pub look: Seen,
}

/// The outcome of a walkthrough search.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FindResult {
    /// The control, only when the match is confident.
    pub best: Option<Found>,
    /// Up to eight plausible controls (desktop pixels) when no single one is
    /// confident, for snapping a vision box to a real control.
    pub ambiguous: Vec<Rect>,
    /// Why a control that exists is not shown: disabled, or scrolled out of view.
    pub miss: Option<Miss>,
}

/// Where a remembered walkthrough control is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetState {
    Present(Rect),
    Offscreen,
    Gone,
    /// Nothing is remembered under that token.
    Stale,
}

pub fn start(
    publish: impl Fn(u64, Option<Observation>) + Send + 'static,
) -> std::io::Result<mpsc::Sender<Request>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::Builder::new()
        .name("clickiee-uia".into())
        .spawn(move || {
            let automation = Automation::new();
            let mut target: Option<Target> = None;
            // The walkthrough control, kept apart from the hover target so
            // inspection traffic never disturbs it. The third field is its
            // state when found, so what the person did can be verified.
            let mut walk: Option<(u64, IUIAutomationElement, ControlState)> = None;
            for request in receiver {
                let uia = automation.as_ref().map(|automation| &automation.0);
                match request {
                    Request::Inspect {
                        generation,
                        point,
                        blocklist,
                        highlight,
                        text_pointer_down,
                    } => {
                        let observation = uia.and_then(|uia| {
                            inspect(uia, point, &blocklist, generation, highlight, text_pointer_down, &mut target)
                        });
                        if observation.is_none() {
                            target = None;
                        }
                        publish(generation, observation);
                    }
                    Request::InspectFocus {
                        generation,
                        blocklist,
                        chats,
                    } => {
                        let observation = uia.and_then(|uia| {
                            inspect_focus(uia, &blocklist, &chats, generation, &mut target)
                        });
                        if observation.is_none() {
                            target = None;
                        }
                        publish(generation, observation);
                    }
                    Request::Approve {
                        generation,
                        id,
                        blocklist,
                        cancelled,
                        reply,
                    } => {
                        let result = uia
                            .zip(target.as_mut())
                            .filter(|(_, target)| target.generation == generation)
                            .ok_or_else(|| STALE.to_owned())
                            .and_then(|(uia, target)| {
                                approve(uia, target, id, &blocklist, &cancelled)
                            });
                        let _ = reply.send(result);
                    }
                    Request::VerifySelection {
                        generation,
                        blocklist,
                        reply,
                    } => {
                        let result = uia
                            .zip(target.as_ref())
                            .filter(|(_, target)| target.generation == generation)
                            .and_then(|(uia, target)| {
                                // A draft has no selection: select all of it
                                // once it is confirmed unchanged.
                                if target.kind == Suggestion::Draft {
                                    return select_draft(uia, target, &blocklist);
                                }
                                let hit = checked_hit(uia, &target.source, &blocklist)?;
                                if !same(uia, &hit[0], &target.element) {
                                    return None;
                                }
                                let selected = selected_range(uia, &hit)?;
                                (selected.editable && Some(digest(&selected.text)) == target.fingerprint).then_some(())
                            })
                            .ok_or_else(|| {
                                "The selection changed. Reopen the panel at the target.".to_owned()
                            });
                        let _ = reply.send(result);
                    }
                    Request::HitTest { point, reply } => {
                        reply(uia.is_some_and(|uia| empty_at(uia, point)));
                    }
                    Request::Reset => target = None,
                    Request::WalkFind {
                        token,
                        pid,
                        roots,
                        spec,
                        blocklist,
                        reply,
                    } => {
                        walk = None;
                        let result = uia
                            .ok_or_else(|| "UI Automation is unavailable.".to_owned())
                            .and_then(|uia| find(uia, &roots, pid, &spec, &blocklist))
                            .map(|(found, element)| {
                                walk = element.map(|element| {
                                    let state = control_state(&element);
                                    (token, element, state)
                                });
                                found
                            });
                        let _ = reply.send(result);
                    }
                    Request::Controls { pid, roots, blocklist, reply } => {
                        let result = uia
                            .ok_or_else(|| "UI Automation is unavailable.".to_owned())
                            .and_then(|uia| controls(uia, &roots, pid, &blocklist));
                        let _ = reply.send(result);
                    }
                    Request::WalkBounds { token, reply } => {
                        let state = match &walk {
                            Some((held, element, _)) if *held == token => bounds_state(element),
                            _ => TargetState::Stale,
                        };
                        let _ = reply.send(state);
                    }
                    Request::WalkElementAt {
                        token,
                        roots,
                        point,
                        label,
                        reply,
                    } => {
                        walk = None;
                        let found = uia.and_then(|uia| element_at(uia, &roots, point));
                        let answer = found.map(|(element, bounds)| {
                            let name = unsafe { element.CurrentName() }.map(|name| name.to_string()).unwrap_or_default();
                            let fit = matching::label_fit(&name, &label);
                            if fit >= matching::LABEL_FIT {
                                let state = control_state(&element);
                                walk = Some((token, element, state));
                            }
                            (bounds, fit)
                        });
                        let _ = reply.send(answer);
                    }
                    Request::WalkTextAreaRect { pid, roots, blocklist, reply } => {
                        let area = uia
                            .and_then(|uia| text_area(uia, &roots, pid, &blocklist).ok().flatten())
                            .map(|(rect, _)| rect);
                        let _ = reply.send(area);
                    }
                    Request::WalkFocusIs { token, reply } => {
                        let focused = uia
                            .zip(walk.as_ref().filter(|(held, ..)| *held == token))
                            .is_some_and(|(uia, (_, element, _))| unsafe {
                                uia.GetFocusedElement().ok().is_some_and(|focus| {
                                    protected(&focus) == Some(false) && same(uia, &focus, element)
                                })
                            });
                        let _ = reply.send(focused);
                    }
                    Request::WalkVisible { pid, roots, spec, blocklist, reply } => {
                        let visible = uia
                            .and_then(|uia| find(uia, &roots, pid, &spec, &blocklist).ok())
                            .is_some_and(|(found, _)| found.best.is_some());
                        let _ = reply.send(visible);
                    }
                    Request::WalkProbe { token, reply } => {
                        let probe = match &walk {
                            Some((held, element, before)) if *held == token => {
                                let now = match bounds_state(element) {
                                    TargetState::Gone => None,
                                    _ => Some(control_state(element)),
                                };
                                Some((*before, now))
                            }
                            _ => None,
                        };
                        let _ = reply.send(probe);
                    }
                    Request::WalkTextArea { token, pid, roots, blocklist, reply } => {
                        walk = None;
                        let result = uia
                            .ok_or_else(|| "UI Automation is unavailable.".to_owned())
                            .and_then(|uia| text_area(uia, &roots, pid, &blocklist))
                            .map(|found| {
                                found.map(|(rect, element)| {
                                    walk = Some((token, element, ControlState::default()));
                                    rect
                                })
                            });
                        let _ = reply.send(result);
                    }
                    Request::WalkSelection { pid, roots, blocklist, reply } => {
                        let selected = uia
                            .and_then(|uia| text_area(uia, &roots, pid, &blocklist).ok().flatten())
                            .and_then(|(_, element)| has_selection(&element));
                        let _ = reply.send(selected);
                    }
                    Request::WalkHasSelection { token, reply } => {
                        let selected = matches!(&walk, Some((held, element, _)) if *held == token && has_selection(element) == Some(true));
                        let _ = reply.send(selected);
                    }
                    Request::WalkRelease => walk = None,
                }
            }
        })?;
    Ok(sender)
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct Automation(IUIAutomation, Apartment);

impl Automation {
    fn new() -> Option<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
            let apartment = Apartment;
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
            let timeouts = automation.cast::<IUIAutomation2>().ok()?;
            timeouts.SetConnectionTimeout(500).ok()?;
            timeouts.SetTransactionTimeout(750).ok()?;
            Some(Self(automation, apartment))
        }
    }
}

fn rect(rect: RECT) -> Option<Rect> {
    let w = rect.right.checked_sub(rect.left)?;
    let h = rect.bottom.checked_sub(rect.top)?;
    (w > 0 && h > 0).then_some(Rect {
        x: rect.left,
        y: rect.top,
        w,
        h,
    })
}

fn same(uia: &IUIAutomation, a: &IUIAutomationElement, b: &IUIAutomationElement) -> bool {
    unsafe { uia.CompareElements(a, b).is_ok_and(|equal| equal.as_bool()) }
}

fn protected(element: &IUIAutomationElement) -> Option<bool> {
    unsafe {
        // MSAA's protected state also covers providers that expose it via LegacyIAccessible.
        Some(
            element.CurrentIsPassword().ok()?.as_bool()
                || element
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                        UIA_LegacyIAccessiblePatternId,
                    )
                    .is_ok_and(|legacy| {
                        legacy
                            .CurrentState()
                            .map_or(true, |state| state & 0x2000_0000 != 0)
                    }),
        )
    }
}

fn checked_hit(
    uia: &IUIAutomation,
    source: &Source,
    blocklist: &[String],
) -> Option<Vec<IUIAutomationElement>> {
    probe_hit(uia, source, blocklist).ok().flatten()
}

// A provider may miss the point entirely. A failed privacy or identity check
// must stop inspection even when another point has readable text.
fn probe_hit(
    uia: &IUIAutomation,
    source: &Source,
    blocklist: &[String],
) -> Result<Option<Vec<IUIAutomationElement>>, ()> {
    source.guard_point(uia, blocklist).map_err(|_| ())?;
    let (x, y) = source.cursor;
    unsafe {
        let root = uia.ElementFromHandle(HWND(source.hwnd())).map_err(|_| ())?;
        let walker = uia.RawViewWalker().map_err(|_| ())?;
        let Ok(mut current) = uia.ElementFromPoint(POINT { x, y }) else { return Ok(None) };
        let at_point = current.CurrentIsOffscreen().is_ok_and(|off| !off.as_bool())
            && current.CurrentBoundingRectangle().ok().and_then(rect).is_some_and(|r| r.contains(x, y));
        let mut hit = Vec::new();
        for _ in 0..32 {
            if protected(&current) != Some(false) {
                return Err(());
            }
            if same(uia, &current, &root) {
                if !source.still_at_point() { return Err(()); }
                return Ok((at_point && !hit.is_empty()).then_some(hit));
            }
            let parent = walker.GetParentElement(&current).map_err(|_| ())?;
            hit.push(current);
            current = parent;
        }
        Err(())
    }
}

/// The focused text element of the window under the pointer, for highlights
/// where hit-testing fails. Same guards: privacy check, same process, no
/// password or protected fields.
fn focused_text(
    uia: &IUIAutomation,
    source: &Source,
    blocklist: &[String],
) -> Option<Vec<IUIAutomationElement>> {
    source.guard_point(uia, blocklist).ok()?;
    unsafe {
        let focus = uia.GetFocusedElement().ok()?;
        if focus.CurrentProcessId().ok()? as u32 != source.pid() {
            return None;
        }
        let root = uia.ElementFromHandle(HWND(source.hwnd())).ok()?;
        let walker = uia.RawViewWalker().ok()?;
        let mut ancestor = focus.clone();
        for _ in 0..64 {
            if protected(&ancestor)? {
                return None;
            }
            if same(uia, &ancestor, &root) {
                focus.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId).ok()?;
                return source.still_at_point().then(|| vec![focus]);
            }
            ancestor = walker.GetParentElement(&ancestor).ok()?;
        }
        None
    }
}

fn text_pattern(
    hit: &[IUIAutomationElement],
) -> Option<(&IUIAutomationElement, IUIAutomationTextPattern)> {
    hit.iter().find_map(|element| unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .ok()
            .map(|pattern| (element, pattern))
    })
}

struct Selected {
    text: String,
    range: IUIAutomationTextRange,
    editable: bool,
}

/// Whether the focused element holding a selection accepts typing: its
/// ValuePattern says so, or else the text itself isn't marked read-only.
pub(super) fn editable(focus: &IUIAutomationElement, range: &IUIAutomationTextRange) -> bool {
    unsafe {
        if let Ok(value) =
            focus.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
        {
            return value
                .CurrentIsReadOnly()
                .is_ok_and(|read_only| !read_only.as_bool());
        }
        if let Ok(attribute) = range.GetAttributeValue(UIA_IsReadOnlyAttributeId)
            && let Ok(read_only) = bool::try_from(&attribute)
        {
            return !read_only;
        }
        focus
            .CurrentControlType()
            .is_ok_and(|kind| kind == UIA_EditControlTypeId)
    }
}

/// The focused text's single selection, if it covers the element under the pointer.
fn selected_range(uia: &IUIAutomation, hit: &[IUIAutomationElement]) -> Option<Selected> {
    let (owner, pattern) = text_pattern(hit)?;
    unsafe {
        let focus = uia.GetFocusedElement().ok()?;
        if protected(&focus)? {
            return None;
        }
        let walker = uia.RawViewWalker().ok()?;
        let mut current = focus.clone();
        let mut focused = false;
        for _ in 0..16 {
            if same(uia, &current, owner) {
                focused = true;
                break;
            }
            if protected(&current)? {
                return None;
            }
            current = walker.GetParentElement(&current).ok()?;
        }
        if !focused {
            return None;
        }
        let ranges = pattern.GetSelection().ok()?;
        if ranges.Length().ok()? != 1 {
            return None;
        }
        let range = ranges.GetElement(0).ok()?;
        let selected = range.GetText(TEXT_LIMIT + 1).ok()?.to_string();
        if selected.trim().is_empty() || selected.encode_utf16().count() > TEXT_LIMIT as usize {
            return None;
        }
        if !same(uia, &hit[0], owner) {
            let bounds = rect(hit[0].CurrentBoundingRectangle().ok()?)?;
            if !selection_intersects(&range, bounds)? {
                return None;
            }
        }
        let editable = editable(&focus, &range);
        Some(Selected {
            text: selected,
            range,
            editable,
        })
    }
}

/// The paragraph around a highlighted range and nearby text for context
/// (two paragraphs before through one after), cut like hover text.
fn around(range: &IUIAutomationTextRange) -> (String, String) {
    unsafe {
        let paragraph = range
            .Clone()
            .ok()
            .and_then(|paragraph| {
                paragraph.ExpandToEnclosingUnit(TextUnit_Paragraph).ok()?;
                paragraph.GetText(4000).ok().map(|text| text.to_string())
            })
            .unwrap_or_default();
        let nearby = (|| {
            let before = range.Clone().ok()?;
            before
                .MoveEndpointByRange(
                    TextPatternRangeEndpoint_End,
                    range,
                    TextPatternRangeEndpoint_Start,
                )
                .ok()?;
            before
                .MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Paragraph, -2)
                .ok()?;
            let after = range.Clone().ok()?;
            after
                .MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Paragraph, 1)
                .ok()?;
            let before = before.GetText(-1).ok()?.to_string();
            let after = after.GetText((NEARBY_AFTER * 8) as i32).ok()?.to_string();
            Some(join_nearby(&before, &after))
        })()
        .unwrap_or_default();
        (paragraph, nearby)
    }
}

/// Text-like elements where a drag probably selected text, even when UI
/// Automation can't read the selection.
fn text_like(hit: &[IUIAutomationElement], from: Point) -> bool {
    hit.iter().take(4).any(|element| unsafe {
        let kind = element.CurrentControlType().unwrap_or_default();
        let textual = [
            UIA_DocumentControlTypeId,
            UIA_EditControlTypeId,
            UIA_TextControlTypeId,
        ]
        .contains(&kind)
            || element.GetCurrentPattern(UIA_TextPatternId).is_ok();
        textual
            && element
                .CurrentBoundingRectangle()
                .ok()
                .and_then(rect)
                .is_some_and(|bounds| bounds.contains(from.0, from.1))
    })
}

fn selection_intersects(range: &IUIAutomationTextRange, bounds: Rect) -> Option<bool> {
    unsafe {
        let array = range.GetBoundingRectangles().ok()?;
        if array.is_null() {
            return None;
        }
        struct Rectangles(*mut SAFEARRAY);
        impl Drop for Rectangles {
            fn drop(&mut self) {
                let _ = unsafe { SafeArrayDestroy(self.0) };
            }
        }
        let array = Rectangles(array);
        let low = SafeArrayGetLBound(array.0, 1).ok()?;
        let high = SafeArrayGetUBound(array.0, 1).ok()?;
        for index in (low..=high.saturating_sub(3)).step_by(4).take(64) {
            let mut values = [0.0_f64; 4];
            for (offset, value) in values.iter_mut().enumerate() {
                let i = index + offset as i32;
                SafeArrayGetElement(array.0, &i, (value as *mut f64).cast()).ok()?;
            }
            let [x, y, w, h] = values;
            if w > 0.0
                && h > 0.0
                && x < f64::from(bounds.x + bounds.w)
                && x + w > f64::from(bounds.x)
                && y < f64::from(bounds.y + bounds.h)
                && y + h > f64::from(bounds.y)
            {
                return Some(true);
            }
        }
        Some(false)
    }
}

/// Hover text under the pointer: the line, a short phrase around the word
/// (up to three words before and four after, never crossing the line), and
/// nearby text for context (the two paragraphs before the word's paragraph
/// through the one after it, cut to [`NEARBY_BEFORE`] + [`NEARBY_AFTER`]
/// characters around the word).
struct Surroundings {
    line: String,
    phrase: String,
    nearby: String,
}

const NEARBY_BEFORE: usize = 800;
const NEARBY_AFTER: usize = 400;

fn surroundings(hit: &[IUIAutomationElement], (x, y): Point) -> Option<Surroundings> {
    unsafe {
        let (_, pattern) = text_pattern(hit)?;
        let word = pattern.RangeFromPoint(POINT { x, y }).ok()?;
        word.ExpandToEnclosingUnit(TextUnit_Word).ok()?;
        let line = word.Clone().ok()?;
        line.ExpandToEnclosingUnit(TextUnit_Line).ok()?;
        let line_text = line.GetText(TEXT_LIMIT).ok()?.to_string();
        let phrase = word.Clone().ok()?;
        phrase
            .MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Word, -3)
            .ok()?;
        phrase
            .MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Word, 4)
            .ok()?;
        if phrase
            .CompareEndpoints(
                TextPatternRangeEndpoint_Start,
                &line,
                TextPatternRangeEndpoint_Start,
            )
            .ok()?
            < 0
        {
            phrase
                .MoveEndpointByRange(
                    TextPatternRangeEndpoint_Start,
                    &line,
                    TextPatternRangeEndpoint_Start,
                )
                .ok()?;
        }
        if phrase
            .CompareEndpoints(
                TextPatternRangeEndpoint_End,
                &line,
                TextPatternRangeEndpoint_End,
            )
            .ok()?
            > 0
        {
            phrase
                .MoveEndpointByRange(
                    TextPatternRangeEndpoint_End,
                    &line,
                    TextPatternRangeEndpoint_End,
                )
                .ok()?;
        }
        let phrase_text = phrase.GetText(240).ok()?.to_string();
        // Nearby text is best effort: providers without paragraph support
        // still give the line and phrase.
        let nearby = (|| {
            let before = word.Clone().ok()?;
            before
                .MoveEndpointByRange(
                    TextPatternRangeEndpoint_End,
                    &word,
                    TextPatternRangeEndpoint_Start,
                )
                .ok()?;
            before
                .MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Paragraph, -3)
                .ok()?;
            let after = word.Clone().ok()?;
            after
                .MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Paragraph, 2)
                .ok()?;
            let before = before.GetText(-1).ok()?.to_string();
            let after = after.GetText((NEARBY_AFTER * 4) as i32).ok()?.to_string();
            Some(join_nearby(&before, &after))
        })()
        .unwrap_or_default();
        Some(Surroundings {
            line: line_text,
            phrase: trim_phrase(&phrase_text),
            nearby,
        })
    }
}

/// The tail of `before` and the head of `after` (which starts with the word),
/// cut on whitespace, one trimmed line per row with blank lines dropped.
fn join_nearby(before: &str, after: &str) -> String {
    let skip = before.chars().count().saturating_sub(NEARBY_BEFORE);
    let mut head: String = before.chars().skip(skip).collect();
    if skip > 0
        && let Some(space) = head.find(char::is_whitespace)
    {
        head.drain(..=space);
    }
    let mut tail: String = after.chars().take(NEARBY_AFTER).collect();
    if after.chars().count() > NEARBY_AFTER
        && let Some(space) = tail.rfind(char::is_whitespace)
    {
        tail.truncate(space);
    }
    format!("{head}{tail}")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(
            "
",
        )
}

/// Keeps a hover phrase short: one clause, at most eight words.
fn trim_phrase(text: &str) -> String {
    let clause = text
        .split(['\n', '\r'])
        .find(|part| !part.trim().is_empty())
        .unwrap_or("");
    clause
        .split_whitespace()
        .take(8)
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches(|ch: char| matches!(ch, ',' | ';' | ':'))
        .to_owned()
}

/// Empty space is an element with no text, value, or way to act on it. The
/// test is conservative: anything interactive or textual counts as occupied.
fn empty_at(uia: &IUIAutomation, (x, y): Point) -> bool {
    let occupied = || -> Option<bool> {
        let source = Source::at_point((x, y)).ok()?;
        unsafe {
            let element = uia.ElementFromPoint(POINT { x, y }).ok()?;
            let kind = element.CurrentControlType().ok()?;
            let structural = [
                UIA_PaneControlTypeId,
                UIA_WindowControlTypeId,
                UIA_GroupControlTypeId,
                UIA_CustomControlTypeId,
                UIA_ListControlTypeId,
                UIA_TreeControlTypeId,
                UIA_TableControlTypeId,
                UIA_ToolBarControlTypeId,
                UIA_StatusBarControlTypeId,
                UIA_TitleBarControlTypeId,
            ];
            if !structural.contains(&kind) {
                return Some(true);
            }
            for pattern in [
                UIA_InvokePatternId,
                UIA_TogglePatternId,
                UIA_SelectionItemPatternId,
                UIA_ExpandCollapsePatternId,
                UIA_ValuePatternId,
                UIA_RangeValuePatternId,
                UIA_TextPatternId,
                UIA_TextPattern2Id,
            ] {
                if element.GetCurrentPattern(pattern).is_ok() {
                    return Some(true);
                }
            }
            Some(!source.still_at_point())
        }
    };
    occupied() == Some(false)
}

fn label(element: &IUIAutomationElement) -> Option<String> {
    let text = unsafe { element.CurrentName().ok()?.to_string() };
    Some(text.chars().take(LABEL_LIMIT).collect())
}

fn digest(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

fn action(element: &IUIAutomationElement) -> Option<Action> {
    unsafe {
        if !element.CurrentIsEnabled().ok()?.as_bool()
            || element.CurrentIsOffscreen().ok()?.as_bool()
        {
            return None;
        }
        if let Ok(toggle) =
            element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
        {
            return Some(Action::Toggle(toggle.CurrentToggleState().ok()?.0));
        }
        element
            .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            .ok()
            .map(|_| Action::Invoke)
    }
}

pub(crate) fn suggestion(
    text: &str,
    selection: bool,
    editable: bool,
    actionable: bool,
    readable: bool,
) -> Option<Suggestion> {
    if signals::mentions_event(text) {
        Some(Suggestion::ReviewEvent)
    } else if selection && editable {
        Some(Suggestion::Rewrite)
    } else if selection {
        Some(Suggestion::Highlight)
    } else if actionable {
        Some(Suggestion::Activate)
    } else if readable {
        Some(Suggestion::Read)
    } else {
        None
    }
}

fn inspect(
    uia: &IUIAutomation,
    point: (i32, i32),
    blocklist: &[String],
    generation: u64,
    highlight: Option<Point>,
    text_pointer_down: bool,
    previous: &mut Option<Target>,
) -> Option<Observation> {
    let source = Source::at_point(point).ok()?;
    let mut hit = probe_hit(uia, &source, blocklist).ok()?;
    let mut found = hit.as_ref().and_then(|hit| selected_range(uia, hit));
    let mut indirect = false;
    let mut copy = false;
    if let Some(from) = highlight {
        let start = Source::at_point(from).ok()?;
        if start.hwnd() != source.hwnd() || !source.current() {
            return None;
        }
        if found.is_none() {
            copy = text_pointer_down || hit.as_ref().is_some_and(|hit| text_like(hit, from));
            if from != point && let Some(start_hit) = probe_hit(uia, &start, blocklist).ok()? {
                copy |= text_like(&start_hit, from);
                found = selected_range(uia, &start_hit);
                if found.is_some() || hit.is_none() {
                    hit = Some(start_hit);
                    indirect = true;
                }
            }
            if found.is_none() && let Some(focus) = focused_text(uia, &source, blocklist) {
                // When hit-testing works, tie a focused selection to the drag.
                // Providers with broken screen bounds can only report focus.
                let selected = selected_range(uia, &focus).filter(|s| hit.is_none() ||
                    [from, point].iter().any(|&(x, y)| {
                        selection_intersects(&s.range, Rect::new(x - 2, y - 2, 5, 5)) == Some(true)
                    }));
                if selected.is_some() || hit.is_none() {
                    copy |= text_like(&focus, from);
                    hit = Some(focus);
                    found = selected;
                    indirect = true;
                }
            }
        }
        copy &= found.is_none();
        if found.is_none() && !copy { return None; }
        if hit.is_none() && copy {
            // Custom-drawn editors sometimes expose only their window. The
            // I-beam is enough to offer a user-initiated clipboard read.
            let root = unsafe { uia.ElementFromHandle(HWND(source.hwnd())).ok()? };
            if protected(&root)? || source.password_focused() { return None; }
            hit = Some(vec![root]);
            indirect = true;
        }
    }
    let hit = hit?;
    let element = &hit[0];
    let raw_label = if highlight.is_some() { label(element).unwrap_or_default() } else { label(element)? };
    let label_hash = digest(&raw_label);
    let (label, redactions) = privacy::scrub(&raw_label);
    let editable = !indirect && found.as_ref().is_some_and(|found| found.editable);
    let selected = found.as_ref().map(|found| found.text.clone());
    let fingerprint = selected.as_deref().map(digest);
    // A highlight reads the paragraph around the selection; hovering reads
    // the line and phrase under the pointer.
    let (line, raw_phrase, raw_nearby) = match (&highlight, &found) {
        (Some(_), None) => Default::default(),
        (Some(_), Some(found)) => {
            let (paragraph, nearby) = around(&found.range);
            (paragraph, trim_phrase(&found.text), nearby)
        }
        _ => surroundings(&hit, point)
            .map(|found| (found.line, found.phrase, found.nearby))
            .unwrap_or_default(),
    };
    let raw_text = selected.unwrap_or_else(|| raw_phrase.clone());
    let (text, text_redactions) = privacy::scrub(&raw_text);
    let (phrase, phrase_redactions) = privacy::scrub(&raw_phrase);
    let (line, line_redactions) = privacy::scrub(&line);
    let (nearby, nearby_redactions) = privacy::scrub(&raw_nearby);
    let action = hit.iter().take(8).find_map(|candidate| {
        let selected_action = action(candidate)?;
        let (x, y) = point;
        if !rect(unsafe { candidate.CurrentBoundingRectangle().ok()? })?.contains(x, y) {
            return None;
        }
        let raw_name = if same(uia, candidate, element) {
            raw_label.clone()
        } else {
            self::label(candidate)?
        };
        let (name, redactions) = privacy::scrub(&raw_name);
        if name.trim().is_empty() {
            return None;
        }
        Some((
            name,
            redactions,
            ActionTarget {
                element: candidate.clone(),
                label_hash: digest(&raw_name),
                action: selected_action,
            },
        ))
    });
    let kind = if highlight.is_some() {
        Suggestion::Highlight
    } else {
        suggestion(
            &format!("{label}\n{text}\n{line}"),
            fingerprint.is_some(),
            editable,
            action.is_some(),
            !phrase.trim().is_empty(),
        )?
    };
    let bounds = if indirect {
        source.bounds
    } else {
        rect(unsafe { element.CurrentBoundingRectangle().ok()? })?
    };
    if !source.still_at_point() || !bounds.contains(point.0, point.1) {
        return None;
    }
    let mut context = describe(&source);
    context.redactions +=
        redactions + text_redactions + phrase_redactions + line_redactions + nearby_redactions;
    context.nearby = nearby;
    context.text = if copy {
        String::new()
    } else if text.trim().is_empty() {
        label.clone()
    } else {
        text
    };
    context.paragraph = if line.trim().is_empty() {
        label.clone()
    } else {
        line
    };
    let action = action.filter(|_| kind == Suggestion::Activate);
    let (preview, action) = action.map_or((None, None), |(name, redactions, target)| {
        let id = Uuid::new_v4();
        context.redactions += redactions;
        let preview = Preview {
            id,
            action: if matches!(target.action, Action::Invoke) {
                "Invoke"
            } else {
                "Toggle"
            },
            control: name,
            app: context.exe.clone(),
            state: match target.action {
                Action::Invoke => None,
                Action::Toggle(0) => Some("Off"),
                Action::Toggle(1) => Some("On"),
                Action::Toggle(_) => Some("Indeterminate"),
            },
        };
        (Some(preview), Some((id, target)))
    });
    let same_target = previous.as_ref().is_some_and(|prior| {
        prior.source.hwnd() == source.hwnd()
            && prior.kind == kind
            && prior.label_hash == label_hash
            && prior.fingerprint == fingerprint
            && same(uia, &prior.element, element)
    });
    *previous = Some(Target {
        element: element.clone(),
        source: source.clone(),
        kind,
        generation,
        label_hash,
        fingerprint,
        action,
    });
    Some(Observation {
        source,
        bounds,
        kind,
        context,
        phrase,
        fingerprint: fingerprint.filter(|_| editable),
        // Hovering an old selection can offer actions, but must never open a review.
        selection_digest: fingerprint.filter(|_| highlight.is_some()),
        preview,
        same_target,
        generation,
        copy,
    })
}

/// The focused element of `source` when it is inside its window, with no
/// protected (password) element on the way up, and its text pattern.
fn focused_box(
    uia: &IUIAutomation,
    source: &Source,
) -> Option<(IUIAutomationElement, IUIAutomationTextPattern)> {
    unsafe {
        let focus = uia.GetFocusedElement().ok()?;
        if focus.CurrentProcessId().ok()? as u32 != source.pid() {
            return None;
        }
        let root = uia.ElementFromHandle(HWND(source.hwnd())).ok()?;
        let walker = uia.RawViewWalker().ok()?;
        let mut ancestor = focus.clone();
        for _ in 0..64 {
            if protected(&ancestor)? {
                return None;
            }
            if same(uia, &ancestor, &root) {
                let pattern = focus.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId).ok()?;
                return Some((focus, pattern));
            }
            ancestor = walker.GetParentElement(&ancestor).ok()?;
        }
        None
    }
}

/// What the user is typing in the focused text box of an AI chat app or
/// site, once they paused. The foreground window passes the privacy guard
/// first, and the box is read only in a chat place, only when it is
/// editable and not protected, and only when the draft is long enough.
/// Nothing around the box is read.
fn inspect_focus(
    uia: &IUIAutomation,
    blocklist: &[String],
    chats: &[String],
    generation: u64,
    previous: &mut Option<Target>,
) -> Option<Observation> {
    let mut source = Source::foreground().ok()?;
    source.guard_focus(uia, blocklist).ok()?;
    let mut context = describe(&source);
    if !signals::ai_chat(&context.exe, &context.site, chats) {
        return None;
    }
    let (element, pattern) = focused_box(uia, &source)?;
    let (raw, bounds) = unsafe {
        let range = pattern.DocumentRange().ok()?;
        if !editable(&element, &range) {
            return None;
        }
        let raw = range.GetText(DRAFT_LIMIT + 1).ok()?.to_string();
        (raw, rect(element.CurrentBoundingRectangle().ok()?)?)
    };
    if raw.encode_utf16().count() > DRAFT_LIMIT as usize
        || raw.split_whitespace().count() < DRAFT_WORDS
        || !source.context_unchanged()
    {
        return None;
    }
    let fingerprint = digest(&raw);
    let (text, redactions) = privacy::scrub(&raw);
    context.text = text;
    context.redactions += redactions;
    // Surfaces for this draft are placed by its box, not by the pointer.
    source.cursor = (bounds.x + 1, bounds.y + 1);
    *previous = Some(Target {
        element,
        source: source.clone(),
        kind: Suggestion::Draft,
        generation,
        label_hash: [0; 32],
        fingerprint: Some(fingerprint),
        action: None,
    });
    Some(Observation {
        source,
        bounds,
        kind: Suggestion::Draft,
        context,
        phrase: String::new(),
        fingerprint: Some(fingerprint),
        selection_digest: None,
        preview: None,
        same_target: false,
        generation,
        copy: false,
    })
}

/// Selects the whole draft a pause offered to improve, after checking that
/// its box still has focus, passes the privacy guard and holds exactly the
/// text that was read, so pasting replaces that text and nothing else.
fn select_draft(uia: &IUIAutomation, target: &Target, blocklist: &[String]) -> Option<()> {
    target.source.guard_focus(uia, blocklist).ok()?;
    let (element, pattern) = focused_box(uia, &target.source)?;
    if !same(uia, &element, &target.element) {
        return None;
    }
    unsafe {
        let range = pattern.DocumentRange().ok()?;
        let text = range.GetText(DRAFT_LIMIT + 1).ok()?.to_string();
        if Some(digest(&text)) != target.fingerprint || !editable(&element, &range) {
            return None;
        }
        range.Select().ok()?;
        let selection = pattern.GetSelection().ok()?;
        if selection.Length().ok()? != 1 {
            return None;
        }
        let selected = selection.GetElement(0).ok()?.GetText(DRAFT_LIMIT + 1).ok()?.to_string();
        (selected.trim() == text.trim() && target.source.context_unchanged()).then_some(())
    }
}

fn consume<T>(pending: &mut Option<(Uuid, T)>, id: Uuid) -> Option<T> {
    if pending.as_ref()?.0 == id {
        return pending.take().map(|(_, value)| value);
    }
    None
}

fn approve(
    uia: &IUIAutomation,
    target: &mut Target,
    id: Uuid,
    blocklist: &[String],
    cancelled: &AtomicBool,
) -> Result<(), String> {
    let expected = consume(&mut target.action, id)
        .ok_or_else(|| changed("This approval has already expired."))?;
    if !target.source.still_at_point() {
        return Err(changed(
            "The original app no longer occupies the target point.",
        ));
    }
    let hit = checked_hit(uia, &target.source, blocklist)
        .ok_or_else(|| changed("Windows could no longer verify the target."))?;
    let element = hit
        .iter()
        .find(|element| same(uia, element, &expected.element))
        .ok_or(STALE)?;
    let (x, y) = target.source.cursor;
    if label(element).is_none_or(|label| digest(&label) != expected.label_hash)
        || unsafe { element.CurrentBoundingRectangle().ok() }
            .and_then(rect)
            .is_none_or(|bounds| !bounds.contains(x, y))
        || action(element) != Some(expected.action)
        || !target.source.still_at_point()
    {
        return Err(STALE.into());
    }
    if cancelled.load(Ordering::Acquire) {
        return Err("The approval was cancelled.".into());
    }
    let result = unsafe {
        match expected.action {
            Action::Invoke => element
                .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                .and_then(|invoke| invoke.Invoke()),
            Action::Toggle(_) => element
                .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                .and_then(|toggle| toggle.Toggle()),
        }
    };
    result.map_err(|_| "Windows could not complete the approved action. Check the original app before trying again.".into())
}

/// How deep the control tree is walked.
const WALK_DEPTH: usize = 40;
/// Plausible-but-not-confident controls handed back for snapping.
const AMBIGUOUS_LIMIT: usize = 8;
const AMBIGUOUS_FLOOR: f32 = 0.5;

/// The properties a search reads, fetched in one cross-process call per element.
fn walk_cache(uia: &IUIAutomation) -> Option<IUIAutomationCacheRequest> {
    unsafe {
        let cache = uia.CreateCacheRequest().ok()?;
        for property in [
            UIA_NamePropertyId,
            UIA_ControlTypePropertyId,
            UIA_BoundingRectanglePropertyId,
            UIA_IsOffscreenPropertyId,
            UIA_IsEnabledPropertyId,
            UIA_IsPasswordPropertyId,
            UIA_AutomationIdPropertyId,
            UIA_ClassNamePropertyId,
            UIA_ToggleToggleStatePropertyId,
            UIA_ExpandCollapseExpandCollapseStatePropertyId,
            UIA_SelectionItemIsSelectedPropertyId,
        ] {
            cache.AddProperty(property).ok()?;
        }
        // Read-only: these only let the cached state be read, never changed.
        for pattern in [UIA_TogglePatternId, UIA_ExpandCollapsePatternId, UIA_SelectionItemPatternId] {
            cache.AddPattern(pattern).ok()?;
        }
        Some(cache)
    }
}

/// What a search found while walking: candidates and their elements, side by
/// side, plus whether an exact-name control was seen out of view.
#[derive(Default)]
struct Walked {
    candidates: Vec<Candidate>,
    elements: Vec<IUIAutomationElement>,
    nodes: usize,
    scrolled_away: bool,
}

/// How many parents up the tree to look when relating two elements.
const ANCESTOR_LIMIT: usize = 12;

/// What UI Automation finds at the centre of the visible part of a control that
/// has been found, as a hint of whether the person can really see and use it.
fn under(
    uia: &IUIAutomation,
    target: &IUIAutomationElement,
    rect: Rect,
    root: Option<isize>,
    roots: &[isize],
) -> matching::Under {
    // A weak provider must not hide good targets: any failed call is `Coarse`.
    let frame = root
        .and_then(|raw| Source::from_window(raw as *mut std::ffi::c_void, (0, 0)).ok())
        .and_then(|window| window.frame());
    let visible = frame.and_then(|frame| rect.intersection(frame)).unwrap_or(rect);
    let point = visible.center();
    let coarse = matching::Under::Coarse;
    let Ok(hit) = (unsafe { uia.ElementFromPoint(POINT { x: point.0, y: point.1 }) }) else {
        return coarse;
    };
    let Ok(pid) = (unsafe { hit.CurrentProcessId() }) else {
        return coarse;
    };
    let ours = pid as u32 == std::process::id();
    let in_roots = roots.contains(&(Source::window_at(point) as isize));
    let is_target = same(uia, &hit, target);
    let Ok(walker) = (unsafe { uia.ControlViewWalker() }) else {
        return coarse;
    };
    // Whether `above` is among the first few ancestors of `below`; `None` when the tree can't be read.
    let among_ancestors = |below: &IUIAutomationElement, above: &IUIAutomationElement| -> Option<bool> {
        let mut current = below.clone();
        for _ in 0..ANCESTOR_LIMIT {
            match unsafe { walker.GetParentElement(&current) } {
                Ok(parent) => {
                    if same(uia, &parent, above) {
                        return Some(true);
                    }
                    current = parent;
                }
                // The root has no parent: that is an answer, not a failure.
                Err(_) => return Some(false),
            }
        }
        Some(false)
    };
    let (Some(is_descendant), Some(is_ancestor)) =
        (among_ancestors(&hit, target), among_ancestors(target, &hit))
    else {
        return coarse;
    };
    matching::classify_hit(is_target, is_descendant, is_ancestor, ours, in_roots)
}

/// Searches the app's windows for the control a step names. Each window is
/// privacy-checked first; password fields (and everything under them) are
/// never read. The walk is breadth-first and bounded by node count, depth and
/// time, using cached properties so no element costs more than one call.
fn find(
    uia: &IUIAutomation,
    roots: &[isize],
    pid: u32,
    spec: &TargetSpec,
    blocklist: &[String],
) -> Result<(FindResult, Option<IUIAutomationElement>), String> {
    let label = matching::normalize(&spec.label);
    let mut walked = walk_windows(uia, roots, pid, blocklist, &label)?;
    let settled = matching::settle(&walked.candidates, spec, walked.scrolled_away, AMBIGUOUS_LIMIT, AMBIGUOUS_FLOOR);
    let mut found = FindResult { miss: settled.miss, ..FindResult::default() };
    let mut element = None;
    if let Some((index, score)) = settled.best {
        let (rect, rank) = (walked.candidates[index].rect, walked.candidates[index].window_rank);
        let target = walked.elements.swap_remove(index);
        // Something else on top of it (another window, a pop-up) means it can't be used.
        if under(uia, &target, rect, roots.get(rank).copied(), roots) == matching::Under::Other {
            found.miss = Some(Miss::Covered);
        } else {
            let accelerator = unsafe { target.CurrentAcceleratorKey() }.map(|keys| keys.to_string()).unwrap_or_default();
            let mut look = matching::seen(&walked.candidates[index], &accelerator);
            look.name = privacy::scrub(&look.name).0;
            found.best = Some(Found { rect, score, look });
            element = Some(target);
        }
    } else {
        found.ambiguous = settled.ambiguous.into_iter().map(|index| walked.candidates[index].rect).collect();
    }
    Ok((found, element))
}

/// Most controls read for planning; `matching::offer` picks the ones the planner sees.
const CONTROLS_LIMIT: usize = 300;

/// The visible menu, button, tab and similar labels in the app's windows,
/// scrubbed, de-duplicated and capped, front window first.
fn controls(uia: &IUIAutomation, roots: &[isize], pid: u32, blocklist: &[String]) -> Result<matching::ControlList, String> {
    let walked = walk_windows(uia, roots, pid, blocklist, "")?;
    // The title only decides which controls are the document's own; it is not sent anywhere.
    let title = roots.first().map(|handle| super::window::window_title(*handle as _)).unwrap_or_default();
    let controls = matching::planner_controls(&walked.candidates, &title, &[], CONTROLS_LIMIT);
    // Text, text boxes and list items hold the person's content: only their place is kept.
    let nodes = walked
        .candidates
        .into_iter()
        .map(|mut node| {
            node.within.clear();
            if matches!(node.role, Role::TextField | Role::ListItem) || node.control_type == 50020 {
                node.name.clear();
            }
            node
        })
        .collect();
    Ok(matching::ControlList { controls, nodes })
}

/// Walks the app's windows (each privacy-checked first) and collects every
/// named control, remembering whether `label` was seen out of view.
fn walk_windows(
    uia: &IUIAutomation,
    roots: &[isize],
    pid: u32,
    blocklist: &[String],
    label: &str,
) -> Result<Walked, String> {
    let cache = walk_cache(uia).ok_or("UI Automation could not prepare a search.")?;
    let walker = unsafe { uia.ControlViewWalker() }
        .map_err(|_| "UI Automation could not prepare a search.".to_owned())?;
    let started = Instant::now();
    let mut walked = Walked::default();
    let (mut readable, mut blocked) = (0, false);
    for (rank, raw) in roots.iter().enumerate() {
        let Ok(window) = Source::from_window(*raw as *mut std::ffi::c_void, (0, 0)) else {
            continue;
        };
        if window.pid() != pid {
            continue;
        }
        if let Err(message) = window.guard_visible(uia, blocklist) {
            blocked |= message == BLOCKED;
            continue;
        }
        let Some(frame) = window.frame() else {
            continue;
        };
        let root = unsafe {
            uia.ElementFromHandleBuildCache(HWND(window.hwnd()), &cache)
                .ok()
        };
        let Some(root) = root else {
            continue;
        };
        readable += 1;
        collect(&walker, &cache, root, frame, rank, label, started, &mut walked);
    }
    if readable == 0 && blocked {
        return Err(BLOCKED.into());
    }
    Ok(walked)
}

/// Longest automation id or class name kept on a candidate.
const IDENT_LIMIT: usize = 80;

fn cached_text(text: Option<windows::core::BSTR>) -> String {
    text.map(|text| text.to_string().chars().take(IDENT_LIMIT).collect()).unwrap_or_default()
}

/// Control types that group others under a name: menu bar, tool bar, custom, group, window and pane.
const AREAS: [u32; 6] = [50010, 50021, 50025, 50026, 50032, 50033];

/// The `UNDER_*` bit a container of this control type adds to its descendants.
fn under_bit(control_type: u32) -> u8 {
    match control_type {
        50014 => matching::UNDER_SCROLLBAR,
        50037 => matching::UNDER_TITLEBAR,
        50019 => matching::UNDER_TAB,
        50030 => matching::UNDER_PAGE,
        _ => 0,
    }
}

#[allow(clippy::too_many_arguments)]
fn collect(
    walker: &IUIAutomationTreeWalker,
    cache: &IUIAutomationCacheRequest,
    root: IUIAutomationElement,
    frame: Rect,
    rank: usize,
    label: &str,
    started: Instant,
    walked: &mut Walked,
) {
    let spent = |walked: &Walked, queued: usize| {
        walked.nodes + queued >= UIA_MAX_NODES || started.elapsed() > UIA_FIND_BUDGET
    };
    let mut queue = VecDeque::from([(root, 0usize, 0u8, Rc::<str>::from(""))]);
    while let Some((element, depth, under, within)) = queue.pop_front() {
        if spent(walked, 0) {
            return;
        }
        walked.nodes += 1;
        unsafe {
            // Password fields and everything under them are never read.
            if element.CachedIsPassword().is_ok_and(|password| password.as_bool()) {
                continue;
            }
            let bounds = element.CachedBoundingRectangle().ok().and_then(rect);
            let name = element
                .CachedName()
                .map(|name| name.to_string())
                .unwrap_or_default();
            let control_type = element.CachedControlType().map_or(0, |kind| kind.0 as u32);
            if let Some(bounds) = bounds {
                if bounds.intersection(frame).is_none() {
                    // Outside the window: prune the subtree, but remember an
                    // exact match so the coach can say "scroll to find it".
                    walked.scrolled_away |=
                        !label.is_empty() && matching::normalize(&name) == label;
                    continue;
                }
                if !name.trim().is_empty() {
                    walked.candidates.push(Candidate {
                        name: name.chars().take(LABEL_LIMIT).collect(),
                        role: matching::role_from_control_type(control_type),
                        rect: bounds,
                        enabled: element.CachedIsEnabled().is_ok_and(|on| on.as_bool()),
                        offscreen: element.CachedIsOffscreen().is_ok_and(|off| off.as_bool()),
                        window_rank: rank,
                        control_type,
                        id: cached_text(element.CachedAutomationId().ok()),
                        class: cached_text(element.CachedClassName().ok()),
                        under,
                        toggle: element
                            .GetCachedPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                            .and_then(|pattern| pattern.CachedToggleState())
                            .ok()
                            .map(|state| state.0),
                        expand: element
                            .GetCachedPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                            .and_then(|pattern| pattern.CachedExpandCollapseState())
                            .ok()
                            .map(|state| state.0)
                            .filter(|state| *state != 3),
                        selected: element
                            .GetCachedPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                            .and_then(|pattern| pattern.CachedIsSelected())
                            .ok()
                            .map(|selected| selected.as_bool()),
                        within: within.to_string(),
                    });
                    walked.elements.push(element.clone());
                }
            }
            if depth >= WALK_DEPTH {
                continue;
            }
            let below = under | under_bit(control_type);
            let area = match name.trim() {
                name if AREAS.contains(&control_type) && (2..=40).contains(&name.chars().count()) => Rc::from(name),
                _ => within,
            };
            // A provider that throws simply has no (more) children.
            let mut child = walker.GetFirstChildElementBuildCache(&element, cache).ok();
            while let Some(next) = child {
                if spent(walked, queue.len()) {
                    break;
                }
                child = walker.GetNextSiblingElementBuildCache(&next, cache).ok();
                queue.push_back((next, depth + 1, below, Rc::clone(&area)));
            }
        }
    }
}

/// The on/off state of a control with a toggle pattern (0 off, 1 on, 2 mixed).
fn toggle_state(element: &IUIAutomationElement) -> Option<i32> {
    unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
            .ok()?
            .CurrentToggleState()
            .ok()
            .map(|state| state.0)
    }
}

/// The states of a control that show a step worked. Reads patterns only; a
/// value is hashed so the text itself is never kept, and a protected field
/// gives none.
fn control_state(element: &IUIAutomationElement) -> ControlState {
    use std::hash::{Hash, Hasher};
    fn hashed(value: impl Hash) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        value.hash(&mut hasher);
        hasher.finish()
    }
    let value = (protected(element) == Some(false))
        .then(|| unsafe {
            if let Ok(pattern) = element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                && let Ok(text) = pattern.CurrentValue()
            {
                return Some(hashed(text.to_string()));
            }
            if let Ok(pattern) = element.GetCurrentPatternAs::<IUIAutomationSelectionPattern>(UIA_SelectionPatternId)
                && let Ok(chosen) = pattern.GetCurrentSelection()
                && let Ok(item) = chosen.GetElement(0)
            {
                return Some(hashed(item.CurrentName().map(|name| name.to_string()).unwrap_or_default()));
            }
            element
                .GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId)
                .ok()
                .and_then(|pattern| pattern.CurrentValue().ok())
                .map(|number| hashed(number.to_bits()))
        })
        .flatten();
    unsafe {
        ControlState {
            toggle: toggle_state(element),
            expand: element
                .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                .ok()
                .and_then(|pattern| pattern.CurrentExpandCollapseState().ok())
                .map(|state| state.0),
            selected: element
                .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                .ok()
                .and_then(|pattern| pattern.CurrentIsSelected().ok())
                .map(|selected| selected.as_bool()),
            value,
        }
    }
}

/// The largest visible, enabled document or text box in the frontmost of the
/// app's windows, for a step that asks the person to select text in it.
fn text_area(
    uia: &IUIAutomation,
    roots: &[isize],
    pid: u32,
    blocklist: &[String],
) -> Result<Option<(Rect, IUIAutomationElement)>, String> {
    let mut walked = walk_windows(uia, roots, pid, blocklist, "")?;
    let best = walked
        .candidates
        .iter()
        .enumerate()
        .filter(|(_, candidate)| {
            candidate.role == Role::TextField && candidate.enabled && !candidate.offscreen
        })
        .min_by_key(|(_, candidate)| (candidate.window_rank, std::cmp::Reverse(candidate.rect.area())))
        .map(|(index, candidate)| (index, candidate.rect));
    Ok(best.map(|(index, rect)| (rect, walked.elements.swap_remove(index))))
}

/// Whether a non-protected text control has a non-blank selection; `None`
/// when it is protected or has no Text pattern.
fn has_selection(element: &IUIAutomationElement) -> Option<bool> {
    /// Enough characters to tell a real selection from stray whitespace.
    const PEEK: i32 = 64;
    if protected(element) != Some(false) {
        return None;
    }
    unsafe {
        let pattern = element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId).ok()?;
        let ranges = pattern.GetSelection().ok()?;
        let count = ranges.Length().unwrap_or(0);
        Some((0..count).any(|index| {
            ranges
                .GetElement(index)
                .and_then(|range| range.GetText(PEEK))
                .is_ok_and(|text| !text.to_string().trim().is_empty())
        }))
    }
}

/// Where a remembered control is now, read live (not from the cache).
fn bounds_state(element: &IUIAutomationElement) -> TargetState {
    unsafe {
        match element.CurrentIsOffscreen() {
            Ok(offscreen) if offscreen.as_bool() => TargetState::Offscreen,
            Ok(_) => element
                .CurrentBoundingRectangle()
                .ok()
                .and_then(rect)
                .map_or(TargetState::Gone, TargetState::Present),
            Err(_) => TargetState::Gone,
        }
    }
}

/// The control under `point` when its window is one of the guided app's, it
/// is visible and is not a protected field.
fn element_at(uia: &IUIAutomation, roots: &[isize], (x, y): Point) -> Option<(IUIAutomationElement, Rect)> {
    unsafe {
        let element = uia.ElementFromPoint(POINT { x, y }).ok()?;
        if !roots.contains(&(Source::window_at((x, y)) as isize))
            || protected(&element)?
            || element.CurrentIsOffscreen().ok()?.as_bool()
        {
            return None;
        }
        let bounds = rect(element.CurrentBoundingRectangle().ok()?)?;
        Some((element, bounds))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        platform::win::{
            display,
            window::{Layer, layers},
        },
        services::{ai, settings::Settings},
        walkthrough::{AppInfo, Role},
    };

    /// Finds a control the way a walkthrough step does and prints what it got:
    /// `CLICKIEE_WALK_FIND="notepad.exe|File|menu_item" cargo test walk_find_live
    /// -- --ignored --nocapture`. Try Notepad "File" (menu_item) and Settings
    /// "Bluetooth & devices" (list_item).
    #[test]
    #[ignore = "inspects the live desktop"]
    fn walk_find_live() {
        let Ok(request) = std::env::var("CLICKIEE_WALK_FIND") else {
            return;
        };
        let mut parts = request.split('|');
        let (exe, label) = (parts.next().unwrap(), parts.next().unwrap());
        let role = parts.next().unwrap_or("other");
        let role: Role = serde_json::from_value(role.into()).unwrap();
        let automation = Automation::new().unwrap();
        // The window in front is the one a walkthrough would guide.
        let source = Source::foreground()
            .ok()
            .filter(|source| source.exe.eq_ignore_ascii_case(exe))
            .or_else(|| {
                layers(display::virtual_bounds(), 64).into_iter().find_map(|layer| match layer {
                    Layer::App(source) if source.exe.eq_ignore_ascii_case(exe) => Some(source),
                    _ => None,
                })
            })
            .expect("no visible window of that app");
        let (guided, others) = source.guided_windows();
        println!("guided window(s) {}, other main window(s) {}", guided.len(), others.len());
        println!("{}", source.app_info().describe());
        let roots: Vec<isize> = guided.iter().map(Source::hwnd_isize).collect();
        let spec = TargetSpec {
            label: label.into(),
            role,
            near: String::new(),
            ..Default::default()
        };
        let started = Instant::now();
        let (found, element) = find(&automation.0, &roots, source.pid(), &spec, &[]).unwrap();
        println!(
            "{found:?} remembered {} in {:?} over {} window(s)",
            element.is_some(),
            started.elapsed(),
            roots.len()
        );
    }

    /// The website in `source`, read on a thread of its own: this one is already set up for another kind of COM.
    fn place(source: &Source) -> String {
        std::thread::scope(|scope| scope.spawn(|| source.web_place()).join().unwrap())
    }

    /// The visible window named by `exe|part of the title`.
    fn window_named(request: &str) -> Source {
        let (exe, title) = request.split_once('|').expect("exe|title");
        layers(display::virtual_bounds(), 64)
            .into_iter()
            .find_map(|layer| match layer {
                Layer::App(source) if source.exe.eq_ignore_ascii_case(exe) && source.title().contains(title) => Some(source),
                _ => None,
            })
            .expect("no visible window with that title")
    }

    /// Lists what the planner is offered for one window, read only, twice in a
    /// row (a browser builds its page's tree only once something asks for it):
    /// `CLICKIEE_WALK_CONTROLS="chrome.exe|part of the title" cargo test
    /// walk_controls_live -- --ignored --nocapture`. With `CLICKIEE_WALK_GOAL`
    /// it also plans that goal with local Ollama and looks for the first step.
    #[test]
    #[ignore = "inspects the live desktop"]
    fn walk_controls_live() {
        let Ok(request) = std::env::var("CLICKIEE_WALK_CONTROLS") else {
            return;
        };
        let automation = Automation::new().unwrap();
        let source = window_named(&request);
        let roots: Vec<isize> = source.guided_windows().0.iter().map(Source::hwnd_isize).collect();
        println!("site {:?}", place(&source));
        for _ in 0..2 {
            let started = Instant::now();
            let list = controls(&automation.0, &roots, source.pid(), &[]).unwrap();
            println!("{} nodes, {} controls in {:?}", list.nodes.len(), list.controls.len(), started.elapsed());
            for control in &list.controls {
                println!("  {} ({}){}", control.name, control.kind, if control.page { " page" } else { "" });
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        let Ok(goal) = std::env::var("CLICKIEE_WALK_GOAL") else {
            return;
        };
        let goal = crate::analysis::actions::guide::question(&goal);
        let app = AppInfo { site: place(&source), ..source.app_info() };
        let list = controls(&automation.0, &roots, source.pid(), &[]).unwrap();
        let offered = matching::offer(list.controls, &goal, app.is_site(), matching::OFFERED);
        let input = ai::PlanInput { goal: &goal, app: &app, controls: &offered, done: &[] };
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let steps = runtime.block_on(ai::route(&Settings::default(), &input)).unwrap();
        println!("{goal} [{}]", app.describe());
        for step in &steps {
            println!("  {}", step.instruction);
        }
        match steps.first() {
            Some(first) => println!("first step: {:?}", find(&automation.0, &roots, source.pid(), &first.target, &[]).unwrap().0),
            None => println!("{}", runtime.block_on(ai::how_to(&Settings::default(), &input, |_| {})).unwrap()),
        }
    }

    /// Records the app you bring to the front as one screen of a walkthrough
    /// fixture. Reads only: no pattern that changes anything is called.
    ///
    /// `CLICKIEE_RECORD="paint-resize|0|resize the picture" cargo test
    /// walk_record_live -- --ignored --nocapture`, then bring the app to the
    /// front (and open the menu you want) within five seconds. The value is
    /// `fixture id|screen number|goal`.
    ///
    /// `CLICKIEE_RECORD_WINDOW="chrome.exe|part of the title"` records that
    /// window at once instead, wherever it is, without a picture.
    #[test]
    #[ignore = "records the live desktop"]
    fn walk_record_live() {
        use crate::{
            platform::{Native, ScreenCapture, TextRecognition},
            walkthrough::{
                VISION_MAX_EDGE,
                fixture::{Fixture, FixtureApp, FixtureMonitor, Screen},
            },
        };
        let Ok(request) = std::env::var("CLICKIEE_RECORD") else {
            return;
        };
        let mut parts = request.splitn(3, '|');
        let id = parts.next().unwrap().trim().to_owned();
        let number: usize = parts.next().expect("screen number").trim().parse().expect("screen number");
        let goal = parts.next().unwrap_or("").trim().to_owned();
        let named = std::env::var("CLICKIEE_RECORD_WINDOW").ok();
        let automation = Automation::new().unwrap();
        let source = match &named {
            Some(window) => window_named(window),
            None => {
                println!("Bring the app to the front and open the menu you want. Recording in 5 seconds...");
                std::thread::sleep(std::time::Duration::from_secs(5));
                Source::foreground().unwrap()
            }
        };
        let guarded = if named.is_some() { source.guard_visible(&automation.0, &[]) } else { source.guard(&[]) };
        if let Err(message) = guarded {
            println!("Not recording: {message}");
            return;
        }
        // A browser builds its page's tree only once something asks for it.
        let roots: Vec<isize> = source.guided_windows().0.iter().map(Source::hwnd_isize).collect();
        if !place(&source).is_empty() {
            let _ = walk_windows(&automation.0, &roots, source.pid(), &[], "");
            std::thread::sleep(std::time::Duration::from_millis(1500));
        }
        let started = Instant::now();
        let walked = walk_windows(&automation.0, &roots, source.pid(), &[], "").unwrap();
        println!("walked {} nodes in {:?}", walked.nodes, started.elapsed());
        let mut nodes = walked.candidates;
        for node in &mut nodes {
            if node.role == Role::TextField {
                // The person's own text: never recorded.
                node.name.clear();
            } else {
                node.name = privacy::scrub(&node.name).0;
            }
        }
        let selection = text_area(&automation.0, &roots, source.pid(), &[])
            .ok()
            .flatten()
            .and_then(|(_, element)| has_selection(&element));

        let dir = Fixture::path(&id).parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let picture = || if named.is_some() { Err("a named window is not pictured".to_owned()) } else { Ok(()) };
        let image = match picture().and_then(|()| Native::capture_app(&source, &[])).and_then(|frame| Native::mask_scaled(frame, VISION_MAX_EDGE)) {
            Ok(masked) => {
                let name = format!("screen-{number}.png");
                std::fs::write(dir.join(&name), &masked.png).unwrap();
                Some(name)
            }
            Err(message) => {
                println!("No picture saved: {message}");
                None
            }
        };

        let exe = source.exe.clone();
        let stem = exe.strip_suffix(".exe").unwrap_or(&exe).to_owned();
        let mut fixture = Fixture::load(&Fixture::path(&id)).unwrap_or_else(|_| Fixture {
            version: 1,
            id: id.clone(),
            goal: goal.clone(),
            app: FixtureApp { exe: exe.clone(), name: stem, version: String::new(), store: false, site: place(&source) },
            monitors: vec![],
            screens: vec![],
            routes: vec![],
        });
        if !goal.is_empty() {
            fixture.goal = goal;
        }
        fixture.monitors = display::monitors()
            .into_iter()
            .map(|monitor| FixtureMonitor { bounds: monitor.bounds, work: monitor.work, scale: monitor.scale })
            .collect();
        let frames = source.app_windows().iter().filter_map(Source::frame).collect();
        let count = nodes.len();
        let title = privacy::scrub(source.title()).0;
        println!("Window title recorded: {title:?} (a document's own text can show up here)");
        fixture
            .put_screen(
                number,
                Screen {
                    title,
                    window: source.frame().unwrap_or(source.bounds),
                    frames,
                    selection,
                    nodes,
                    image,
                },
            )
            .unwrap();
        let path = fixture.save().unwrap();
        println!("Recorded {count} controls of {} into {}", source.exe, path.display());
        println!("Use blank documents, and read the files before committing them: names were scrubbed and text boxes blanked, but nothing else was checked.");
    }

    /// Prints what a highlight at a screen point reads:
    /// `CLICKIEE_POINT=612,461 cargo test inspect_highlight -- --ignored --nocapture`.
    #[test]
    #[ignore = "inspects the live desktop"]
    fn inspect_highlight() {
        let Ok(point) = std::env::var("CLICKIEE_POINT") else {
            return;
        };
        let mut parts = point.split(',').map(|n| n.trim().parse::<i32>().unwrap());
        let point = (parts.next().unwrap(), parts.next().unwrap());
        let automation = Automation::new().unwrap();
        let uia = &automation.0;
        let source = Source::at_point(point).unwrap();
        println!(
            "window {} pid {} still {}",
            source.exe,
            source.pid(),
            source.still_at_point()
        );
        println!("checked_hit {}", checked_hit(uia, &source, &[]).is_some());
        unsafe {
            let focus = uia.GetFocusedElement().unwrap();
            println!(
                "focus pid {:?} type {:?} protected {:?} text {}",
                focus.CurrentProcessId(),
                focus.CurrentControlType(),
                protected(&focus),
                focus
                    .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                    .is_ok()
            );
        }
        let found = focused_text(uia, &source, &[]);
        println!("focused_text {}", found.is_some());
        if let Some(hit) = found {
            let selected = selected_range(uia, &hit);
            println!(
                "selection {:?} editable {:?}",
                selected.as_ref().map(|s| s.text.clone()),
                selected.as_ref().map(|s| s.editable)
            );
        }
        let observation = inspect(uia, point, &[], 1, Some(point), false, &mut None);
        println!(
            "observation {:?}",
            observation.map(|o| (
                o.kind,
                o.copy,
                o.context.text,
                o.context.paragraph,
                o.fingerprint.is_some()
            ))
        );
    }

    #[test]
    fn recommends_only_concrete_events_ahead_of_rewrites() {
        assert_eq!(
            suggestion("Meeting agenda", true, true, true, true),
            Some(Suggestion::Rewrite)
        );
        // Read-only selections (web pages, documents) are for learning about.
        assert_eq!(
            suggestion("Meeting agenda", true, false, true, true),
            Some(Suggestion::Highlight)
        );
        assert_eq!(
            suggestion("Let's meet Tuesday at 3 PM", true, true, true, true),
            Some(Suggestion::ReviewEvent)
        );
        assert_eq!(
            suggestion("Invoice dated 2026-11-30", false, false, false, false),
            None
        );
        assert_eq!(
            suggestion("Invoice dated 2026-11-30", false, false, false, true),
            Some(Suggestion::Read)
        );
        assert_eq!(
            suggestion("Open", false, false, true, true),
            Some(Suggestion::Activate)
        );
    }

    #[test]
    fn nearby_text_is_cut_around_the_word() {
        let before = format!(
            "{} Classes


Primal warriors.
",
            "x ".repeat(600)
        );
        let nearby = join_nearby(
            &before,
            "Barbarian
A fierce warrior who can enter a battle rage.",
        );
        assert!(nearby.starts_with('x') || nearby.starts_with("Classes"));
        assert!(nearby.ends_with(
            "Primal warriors.
Barbarian
A fierce warrior who can enter a battle rage."
        ));
        assert!(nearby.chars().count() <= NEARBY_BEFORE + NEARBY_AFTER);
        assert!(!nearby.contains(
            "

"
        ));
    }

    #[test]
    fn hover_phrases_stay_short_and_on_one_clause() {
        assert_eq!(
            trim_phrase("  the quick brown fox jumps over the lazy dog today "),
            "the quick brown fox jumps over the lazy"
        );
        assert_eq!(
            trim_phrase("\nFriday, 3pm works\nnext line"),
            "Friday, 3pm works"
        );
        assert_eq!(trim_phrase("tea,"), "tea");
    }

    #[test]
    fn approval_is_consumed_before_validation_and_cannot_be_replayed() {
        let id = Uuid::new_v4();
        let mut approval = Some((id, Action::Toggle(0)));
        assert!(consume(&mut approval, Uuid::new_v4()).is_none());
        assert!(consume(&mut approval, id) == Some(Action::Toggle(0)));
        assert!(consume(&mut approval, id).is_none());
    }
}
