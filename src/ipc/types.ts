// Payload types shared with the Rust side (src-tauri/src). Field names match
// the serde output exactly; keep both sides in step when changing either.

export type Rect = { x: number; y: number; w: number; h: number };
export type Mode = "selection" | "snip" | "guide" | "palette" | "cursor" | "voice";
export type ActionId = "calendar" | "explain" | "summarize" | "rewrite" | "translate" | "guide" | "agent" | "press";
/** A variant of a text action (src-tauri/src/analysis/registry.rs). `ipc/styles.ts` lists the chips. */
export type Style = "key-points" | "brief" | "simple"
  | "paraphrase" | "message" | "email" | "formal" | "friendly" | "shorter" | "proofread" | "prompt";
export type Suggestion = "rewrite" | "highlight" | "review_event" | "activate" | "read" | "draft";
/** A question a prompt rewrite asks first (`services::ai::PromptQuestion`); `detail` names what it asks about. */
export type PromptQuestion = { question: string; options: string[]; detail: string };
/** The answer to a `PromptQuestion`; empty when skipped, which leaves a `[detail]` placeholder. */
export type PromptAnswer = { question: string; answer: string; detail: string };

export type Offer = { action: ActionId; label: string; detail: string; rank: number; style?: Style };
export type Activation = { id: string; action: "Invoke" | "Toggle"; control: string; app: string; state: "On" | "Off" | "Indeterminate" | null };

export type Draft = {
  title: string; start: string; end: string; all_day: boolean;
  time_zone: string; location: string; notes: string;
  assignment_reminder?: boolean;
  assumptions?: { assumed_end: boolean; ambiguous_date: string; alternative_venues: string[] };
};
export type StepSummary = { instruction: string };
export type Line = { text: string; rect: Rect };
export type Availability = "Free" | "Busy" | "Unknown";
export type Badge = { rect: Rect; label: Availability };

// Calendar review (src-tauri/src/services/calendar.rs, booking.rs).
export type Calendar = { id: string; name: string; writable: boolean; primary: boolean; grants?: string[] | null };
export type CalendarList = { calendars: Calendar[]; connection: number[] };
/** A problem with one proposed event. Times are local wall times. */
export type EditorField = "title" | "start" | "end" | "location";
export type Issue =
  | { kind: "conflict"; with: string; calendar: string; block: string; start: string; end: string; minutes: number }
  | { kind: "overlap"; with: number; start: string; end: string; minutes: number }
  | { kind: "duplicate"; with: string; calendar: string; block: string; day: string; link: string | null }
  | { kind: "transition"; with: string; calendar: string; block: string; day: string; minutes: number; before: boolean; from: string; to: string }
  | { kind: "workload"; start: string; end: string; count: number; weekly: boolean }
  | { kind: "past" }
  | { kind: "invalid" | "assumption"; field: EditorField; message: string };
export type Existing = {
  key: string; calendar_id: string; calendar_name: string; title: string; location: string; start: string; end: string;
  all_day: boolean; busy: boolean; event: boolean;
};
export type Checked = { start: string; end: string; availability: Availability; availability_key: string; issues: Issue[] };
export type Review = { weeks: string[]; existing: Existing[]; drafts: Checked[]; complete: boolean; unavailable: string[]; notice: string | null; now: string };
export type Candidate = { event: Draft; selected: boolean };
export type Chosen = { key: string; event: Draft; calendar_id: string; availability: Availability; availability_key: string };
export type Task = {
  id: string; list_id: string; list_name: string; title: string; planned_date: string | null; version: string;
  completed: boolean; assigned: boolean; writable: boolean;
};
export type TaskReview = {
  connection: number[] | null; tasks: Task[]; unavailable: string[]; today: string;
  workload: { draft: number; start: string; end: string; count: number; weekly: boolean }[];
  days: Record<string, number>; weeks: Record<string, number>;
};
export type TaskChange = { operation_id: string; version: string; planned_date: string };
export type TaskMove = { status: "applied" | "conflict" | "failed"; task: Task | null; message: string; retryable: boolean };
export type SaveStatus = "pending" | "added" | "retry" | "reminder_retry" | "cancel_retry" | "failed" | "undone" | "undo_failed";
export type SaveRow = { key: string; title: string; status: SaveStatus; message: string; link?: string };
export type Results = { kind: "results"; id: string; rows: SaveRow[]; undo_ms: number };
export type Booking = Results | { kind: "review"; changed: string[] };
/** The page an assignment deadline was read from (src-tauri/src/services/page.rs). */
export type PageInfo = { site: string; name: string; about: string; remembered: boolean };
export type SiteProfile = { site: string; name: string; about: string; calendar_id: string };
export type PracticePlan = { drafts: Draft[]; notice: string | null };
export type DeadlinePreferences = {
  reminders: number[];
  practice: { enabled: boolean; sessions: number; minutes: number; day_start: string; day_end: string; buffer_hours: number };
};
export type Term = { term: string; meaning: string };
export type Digest = { gist: string; points: string[]; terms: Term[]; actions: string[] };
export type Call = { server: string; tool: string; arguments: Record<string, unknown> };

export type Outcome =
  | { kind: "calendar"; drafts: Draft[]; preferred_calendar: string; lines: Line[]; page?: PageInfo }
  | { kind: "answer"; text: string; replace: boolean; original: string | null; style?: Style }
  | { kind: "questions"; questions: PromptQuestion[]; original: string }
  | { kind: "summary"; digest: Digest; style: Style; text: string }
  | { kind: "guide"; steps: StepSummary[] }
  | { kind: "agent"; id: string; plan: { steps: Call[] } }
  | { kind: "press"; preview: Activation };

/** What the panel shows about the active session. */
export type Capture = {
  session: number; mode: Mode; redactions: number; selection: boolean; ready: boolean;
  message: string; time_zone: string; calendar_pending: boolean; automatic_calendar: boolean;
  scan_warnings: string[];
  suggestion: Suggestion | null;
  activation: Activation | null;
  offers: Offer[];
  chosen: ActionId | null;
  outcome: Outcome | null;
  style: Style | null;
};

export type CardStatus = "working" | "ready" | "failed";
export type Card = {
  session: number; status: CardStatus; offer: Offer | null; others: Offer[];
  outcome: Outcome | null; message: string; app: string; redactions: number; style: Style | null;
};

/** `copy`: the highlight couldn't be read directly; offer to copy it instead.
 *  `draft`: offered after a pause in typing in an AI chat box (the draft itself isn't sent). */
export type Peek = { id: number; phrase: string; app: string; offers: Offer[]; copy: boolean; draft: boolean };

export type Phase = "idle" | "hover-peek" | "snap-selecting" | "analyzing" | "decision-pending";
export type Snapshot = { phase: Phase; surface: "card" | "panel"; running: boolean; session: number; cursor_mode: boolean };

/** The local model's load state. `ready` is sent once, when a load finishes. */
export type ModelStatus = "idle" | "loading" | "ready";

/** What the status badge beside the pointer shows (src-tauri/src/app/status.rs). */
export type GenStage = "idle" | "thinking" | "generating" | "listening" | "transcribing";
export type Generation = { stage: GenStage; action: ActionId | null };

/** How the floating launcher menu is laid out (src-tauri/src/app/toggle.rs). */
export type MenuLayout = { above: boolean; launcher_top: number };
export type QuickSetting = "peek_enabled" | "highlight_peek" | "snap_on_double_click";
export type QuickSettings = Record<QuickSetting, boolean>;

export type OverlayKind = "none" | "badges" | "notice";
export type Overlay = {
  session: number; kind: OverlayKind; bounds: Rect | null;
  cursor: [number, number] | null; index: number; count: number; badges: Badge[]; message: string;
};

// Walkthroughs: the coach card and the per-monitor highlight overlays.
export type WalkPhase = "idle" | "capturing_or_analyzing" | "step_active" | "waiting_for_user_action"
  | "advancing" | "paused" | "completed" | "error_recovery";
export type PauseReason = "user" | "escape" | "foreground_lost" | "minimized" | "blocked" | "idle";
export type Miss = "disabled" | "offscreen" | "covered";
export type Recovery = { kind: "not_found"; miss: Miss | null } | { kind: "budget" } | { kind: "no_text" } | { kind: "failed"; message: string };
export type CoachState = {
  phase: WalkPhase; index: number; count: number; instruction: string; hint: string | null; status: string | null;
  pause: PauseReason | null; recovery: Recovery | null;
  can_back: boolean; can_next: boolean; can_retry: boolean; can_replay: boolean;
  proven: boolean; can_continue: boolean; label: string;
  detail: string; unsure: boolean;
};
export type CoachPayload = { walk: number; session: number; state: CoachState };
/** `rect` is in the monitor's own physical pixels. */
export type WalkHighlight = { rect: Rect; index: number; pulse: boolean };
export type WalkFrame = {
  walk: number; revision: number; frame: number; monitor: Rect; visible: boolean;
  highlight: WalkHighlight | null; beacon: { from: [number, number]; to: [number, number] } | null;
};
export type WalkCommand = "next" | "back" | "skip" | "pause" | "resume" | "retry" | "replay" | "stop" | "continue";

/** Where a model Ollama has loaded runs. */
export type Processor = { kind: "not_loaded" } | { kind: "gpu" } | { kind: "partial"; gpu_percent: number } | { kind: "cpu" };
export type LocalAiStatus = {
  text_model: string; text: Processor; vision_model: string; vision: Processor; suggestion: string | null;
};

export type Placement = { rect: Rect; origin: string; scale: number };
export type SurfaceSignal = { seq: number; state: "enter" | "exit"; work_size: [number, number] | null };
export type SnapSignal = { state: "enter" | "exit"; bounds: Rect; scale: number };
export type Delta = { session: number; request_id: number | null; offset: number; text: string };
/** A voice question in the panel. `text` (scrubbed) comes only with `heard`. */
export type VoiceState = "idle" | "listening" | "transcribing" | "heard";
export type VoicePayload = { session: number; state: VoiceState; text?: string };
export type VoiceModelProgress = { model: string; received: number; total: number };
export type VoiceStatus = { installed: boolean; size: number; active: boolean; downloading: boolean };
export type VoiceInfo = { id: string; name: string; language: string };
export type Progress = { session: number; index: number; state: "running" | "done" | "failed" | "cancelled"; message: string };

export function errorText(error: unknown) {
  return typeof error === "string" ? error : "Clickiee could not complete this action.";
}
