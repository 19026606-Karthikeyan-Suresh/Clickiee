export type Rect = { x: number; y: number; w: number; h: number };
export type Mode = "selection" | "snip" | "guide" | "palette" | "cursor";
export type Intent = "calendar" | "answer" | "guide" | "agent";
export type Activation = { id: string; action: "Invoke" | "Toggle"; control: string; app: string; state: string | null };
export type Capture = {
  session: number; mode: Mode; redactions: number; selection: boolean; ready: boolean;
  message: string; time_zone: string;
  suggestion: "rewrite" | "review_event" | "activate" | null;
  activation: Activation | null;
};
export type Draft = {
  title: string; start: string; end: string; all_day: boolean;
  time_zone: string; location: string; notes: string;
};
export type Step = { instruction: string; rect: Rect };
export type Line = { text: string; rect: Rect };
export type Badge = { rect: Rect; label: Availability };
export type Availability = "Free" | "Busy" | "Unknown";
export type Call = { server: string; tool: string; arguments: Record<string, unknown> };
export type Response =
  | { kind: "calendar"; drafts: Draft[]; preferred_calendar: string; lines: Line[] }
  | { kind: "answer"; text: string; replace: boolean }
  | { kind: "guide"; steps: Step[] }
  | { kind: "agent"; id: string; plan: { steps: Call[] } };
export type Progress = { session: number; index: number; state: string; message: string };

export function errorText(error: unknown) {
  return typeof error === "string" ? error : "Clickiee could not complete this action.";
}
