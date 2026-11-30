use crate::{
    capture::{self, Context, Rect, Source},
    privacy,
};
use regex::Regex;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::sync::{
    LazyLock,
    atomic::{AtomicBool, Ordering},
    mpsc,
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

fn changed(reason: &str) -> String {
    format!("{reason} Reopen the panel at the target.")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Suggestion {
    Rewrite,
    ReviewEvent,
    Activate,
}

impl Suggestion {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rewrite => "Rewrite",
            Self::ReviewEvent => "Review event",
            Self::Activate => "Activate",
        }
    }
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

pub struct Observation {
    pub source: Source,
    pub bounds: Rect,
    pub kind: Suggestion,
    pub context: Context,
    pub fingerprint: Option<[u8; 32]>,
    pub preview: Option<Preview>,
    pub same_target: bool,
    pub generation: u64,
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
    Reset,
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
            for request in receiver {
                let uia = automation.as_ref().map(|automation| &automation.0);
                match request {
                    Request::Inspect {
                        generation,
                        point,
                        blocklist,
                    } => {
                        let observation = uia.and_then(|uia| {
                            inspect(uia, point, &blocklist, generation, &mut target)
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
                                let hit = checked_hit(uia, &target.source, &blocklist)?;
                                if !same(uia, &hit[0], &target.element) {
                                    return None;
                                }
                                let selected = selection(uia, &hit)?;
                                (Some(digest(&selected)) == target.fingerprint).then_some(())
                            })
                            .ok_or_else(|| {
                                "The selection changed. Reopen the panel at the target.".to_owned()
                            });
                        let _ = reply.send(result);
                    }
                    Request::Reset => target = None,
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
    source.guard_point(uia, blocklist).ok()?;
    let (x, y) = source.cursor;
    unsafe {
        let root = uia.ElementFromHandle(HWND(source.hwnd())).ok()?;
        let walker = uia.RawViewWalker().ok()?;
        let mut current = uia.ElementFromPoint(POINT { x, y }).ok()?;
        if current.CurrentIsOffscreen().ok()?.as_bool()
            || !rect(current.CurrentBoundingRectangle().ok()?)?.contains(x, y)
        {
            return None;
        }
        let mut hit = Vec::new();
        for _ in 0..32 {
            if protected(&current)? {
                return None;
            }
            if same(uia, &current, &root) {
                return (!hit.is_empty() && source.still_at_point()).then_some(hit);
            }
            let parent = walker.GetParentElement(&current).ok()?;
            hit.push(current);
            current = parent;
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

fn selection(uia: &IUIAutomation, hit: &[IUIAutomationElement]) -> Option<String> {
    let (owner, pattern) = text_pattern(hit)?;
    unsafe {
        let focus = uia.GetFocusedElement().ok()?;
        if protected(&focus)? {
            return None;
        }
        let walker = uia.RawViewWalker().ok()?;
        let mut current = focus;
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
        Some(selected)
    }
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

fn snippet(hit: &[IUIAutomationElement], (x, y): (i32, i32)) -> Option<String> {
    unsafe {
        let (_, pattern) = text_pattern(hit)?;
        let range = pattern.RangeFromPoint(POINT { x, y }).ok()?;
        range.ExpandToEnclosingUnit(TextUnit_Line).ok()?;
        Some(range.GetText(TEXT_LIMIT).ok()?.to_string())
    }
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

fn suggestion(text: &str, selection: bool, actionable: bool) -> Option<Suggestion> {
    static EVENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(lets meet|let['’]s meet|meet(?:ing)?|appointment|schedule|reschedule|book|interview|calendar invite|call|lunch|dinner|sync)\b").unwrap()
    });
    static WHEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?ix)\b(today|tomorrow|(?:mon|tues|wednes|thurs|fri|satur|sun)day|\d{4}-\d{2}-\d{2}|\d{1,2}/\d{1,2}(?:/\d{2,4})?|(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?\s+\d{1,2}|\d{1,2}:\d{2}(?:\s*[ap]\.?m\.?)?|\d{1,2}\s*[ap]\.?m\.?|noon|midnight)\b").unwrap()
    });
    if EVENT.is_match(text) && WHEN.is_match(text) {
        Some(Suggestion::ReviewEvent)
    } else if selection {
        Some(Suggestion::Rewrite)
    } else if actionable {
        Some(Suggestion::Activate)
    } else {
        None
    }
}

fn inspect(
    uia: &IUIAutomation,
    point: (i32, i32),
    blocklist: &[String],
    generation: u64,
    previous: &mut Option<Target>,
) -> Option<Observation> {
    let source = Source::at_point(point).ok()?;
    let hit = checked_hit(uia, &source, blocklist)?;
    let element = &hit[0];
    let raw_label = label(element)?;
    let label_hash = digest(&raw_label);
    let (label, redactions) = privacy::scrub(&raw_label);
    let selected = selection(uia, &hit);
    let fingerprint = selected.as_deref().map(digest);
    let raw_text = selected
        .or_else(|| snippet(&hit, point))
        .unwrap_or_default();
    let (text, text_redactions) = privacy::scrub(&raw_text);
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
    let kind = suggestion(
        &format!("{label}\n{text}"),
        fingerprint.is_some(),
        action.is_some(),
    )?;
    let bounds = rect(unsafe { element.CurrentBoundingRectangle().ok()? })?;
    if !source.still_at_point() || !bounds.contains(point.0, point.1) {
        return None;
    }
    let mut context = capture::describe(&source);
    context.redactions += redactions + text_redactions;
    context.text = if text.trim().is_empty() {
        label.clone()
    } else {
        text
    };
    context.paragraph = label.clone();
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
        fingerprint,
        preview,
        same_target,
        generation,
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommends_only_concrete_events_ahead_of_rewrites() {
        assert_eq!(
            suggestion("Meeting agenda", true, true),
            Some(Suggestion::Rewrite)
        );
        assert_eq!(
            suggestion("Let's meet Tuesday at 3 PM", true, true),
            Some(Suggestion::ReviewEvent)
        );
        assert_eq!(suggestion("Invoice dated 2026-11-30", false, false), None);
        assert_eq!(suggestion("Open", false, true), Some(Suggestion::Activate));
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
