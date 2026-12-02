// Payload types shared with the Rust side (src-tauri/src). Field names match
// the serde output exactly; keep both sides in step when changing either.

export type Rect = { x: number; y: number; w: number; h: number };
export type Mode = "selection" | "snip" | "guide" | "palette" | "cursor";
export type ActionId = "calendar" | "explain" | "rewrite" | "translate" | "guide" | "agent" | "press";
export type Suggestion = "rewrite" | "highlight" | "review_event" | "activate" | "read";

export type Offer = { action: ActionId; label: string; detail: string; rank: number };
export type Activation = { id: string; action: "Invoke" | "Toggle"; control: string; app: string; state: "On" | "Off" | "Indeterminate" | null };

export type Draft = {
  title: string; start: string; end: string; all_day: boolean;
  time_zone: string; location: string; notes: string;
};
export type Step = { instruction: string; rect: Rect };
export type Line = { text: string; rect: Rect };
export type Availability = "Free" | "Busy" | "Unknown";
export type Badge = { rect: Rect; label: Availability };

// Calendar review (src-tauri/src/services/calendar.rs, booking.rs).
export type Calendar = { id: string; name: string; writable: boolean; primary: boolean };
export type CalendarList = { calendars: Calendar[]; connection: number[] };
/** A problem with one proposed event. Times are local wall times. */
export type Issue =
  | { kind: "conflict"; with: string; busy_only: boolean; start: string; end: string }
  | { kind: "overlap"; with: number; start: string; end: string }
  | { kind: "duplicate"; with: string }
  | { kind: "past" }
  | { kind: "invalid"; message: string };
/** Something already on the calendars; times are local wall times ("YYYY-MM-DDTHH:MM", or dates when all-day). */
export type Existing = { calendar_id: string; title: string; start: string; end: string; all_day: boolean; busy: boolean; event: boolean };
export type Checked = { start: string; end: string; availability: Availability; issues: Issue[] };
export type Review = { weeks: string[]; existing: Existing[]; drafts: Checked[]; complete: boolean; notice: string | null; now: string };
export type Candidate = { event: Draft; selected: boolean };
export type Chosen = { key: string; event: Draft; calendar_id: string; availability: Availability };
export type SaveStatus = "pending" | "added" | "retry" | "failed" | "undone" | "undo_failed";
export type SaveRow = { key: string; title: string; status: SaveStatus; message: string; link?: string };
export type Results = { kind: "results"; id: string; rows: SaveRow[]; undo_ms: number };
export type Booking = Results | { kind: "review"; changed: string[] };
export type Call = { server: string; tool: string; arguments: Record<string, unknown> };

export type Outcome =
  | { kind: "calendar"; drafts: Draft[]; preferred_calendar: string; lines: Line[] }
  | { kind: "answer"; text: string; replace: boolean }
  | { kind: "guide"; steps: Step[] }
  | { kind: "agent"; id: string; plan: { steps: Call[] } }
  | { kind: "press"; preview: Activation };

/** What the panel shows about the active session. */
export type Capture = {
  session: number; mode: Mode; redactions: number; selection: boolean; ready: boolean;
  message: string; time_zone: string;
  suggestion: Suggestion | null;
  activation: Activation | null;
  offers: Offer[];
  chosen: ActionId | null;
  outcome: Outcome | null;
};

export type CardStatus = "working" | "ready" | "failed";
export type Card = {
  session: number; status: CardStatus; offer: Offer | null; others: Offer[];
  outcome: Outcome | null; message: string; app: string; redactions: number;
};

/** `copy`: the highlight couldn't be read directly; offer to copy it instead. */
export type Peek = { id: number; phrase: string; app: string; offers: Offer[]; copy: boolean };

export type Phase = "idle" | "hover-peek" | "snap-selecting" | "analyzing" | "decision-pending";
export type Snapshot = { phase: Phase; surface: "card" | "panel"; running: boolean; session: number; cursor_mode: boolean };

/** The local model's load state. `ready` is sent once, when a load finishes. */
export type ModelStatus = "idle" | "loading" | "ready";

/** What the status badge beside the pointer shows (src-tauri/src/app/status.rs). */
export type GenStage = "idle" | "thinking" | "generating";
export type Generation = { stage: GenStage; action: ActionId | null };

/** How the floating button's radial menu is laid out (src-tauri/src/app/toggle.rs). */
export type MenuLayout = { center: [number, number]; size: number; full: boolean; facing: number };
export type QuickSetting = "peek_enabled" | "highlight_peek" | "snap_on_double_click";
export type QuickSettings = Record<QuickSetting, boolean>;

export type OverlayKind = "none" | "guide" | "badges" | "notice";
export type Overlay = {
  session: number; kind: OverlayKind; bounds: Rect | null; step: Step | null;
  cursor: [number, number] | null; index: number; count: number; badges: Badge[]; message: string;
};

export type Placement = { rect: Rect; origin: string; scale: number };
export type SurfaceSignal = { seq: number; state: "enter" | "exit" };
export type SnapSignal = { state: "enter" | "exit"; bounds: Rect; scale: number };
export type Delta = { session: number; request_id: number | null; offset: number; text: string };
export type Progress = { session: number; index: number; state: "running" | "done" | "failed" | "cancelled"; message: string };

export function errorText(error: unknown) {
  return typeof error === "string" ? error : "Clickiee could not complete this action.";
}
