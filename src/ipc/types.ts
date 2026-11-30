// Payload types shared with the Rust side (src-tauri/src). Field names match
// the serde output exactly; keep both sides in step when changing either.

export type Rect = { x: number; y: number; w: number; h: number };
export type Mode = "selection" | "snip" | "guide" | "palette" | "cursor";
export type ActionId = "calendar" | "explain" | "rewrite" | "translate" | "guide" | "agent" | "press";
export type Suggestion = "rewrite" | "review_event" | "activate" | "read";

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

export type Peek = { id: number; phrase: string; app: string; offers: Offer[] };

export type Phase = "idle" | "hover-peek" | "snap-selecting" | "analyzing" | "decision-pending";
export type Snapshot = { phase: Phase; surface: "card" | "panel"; running: boolean; session: number; cursor_mode: boolean };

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
