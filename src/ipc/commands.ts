// Typed wrappers for every Tauri command. Rust checks which window may call
// each one (see src-tauri/src/app/commands).

import { invoke } from "@tauri-apps/api/core";
import type {
  ActionId, Style, Badge, Booking, CalendarList, Candidate, Capture, Card, Chosen, CoachPayload, TaskChange, TaskMove, TaskReview, Generation, MenuLayout, ModelStatus, Outcome, Overlay, Peek, PromptAnswer,
  DeadlinePreferences, Draft, PageInfo, Placement, PracticePlan, QuickSetting, QuickSettings, Results, Review, Snapshot, WalkCommand, WalkFrame,
} from "./types";

export const commands = {
  // Surface handshake (every surface)
  surfaceReady: (seq: number, width: number, height: number) => invoke<Placement>("surface_ready", { seq, width, height }),
  surfaceExited: (seq: number) => invoke<void>("surface_exited", { seq }),
  surfaceResize: (width: number, height: number) => invoke<void>("surface_resize", { width, height }),
  interactionState: () => invoke<Snapshot>("interaction_state"),

  // Peek
  currentPeek: () => invoke<Peek | null>("current_peek"),
  chooseOffer: (peek: number, action: ActionId | null) => invoke<void>("choose_offer", { peek, action }),
  useHighlight: (peek: number) => invoke<void>("use_highlight", { peek }),

  // Card
  currentCard: () => invoke<Card | null>("current_card"),
  cardChoose: (session: number, action: ActionId, style: Style | null = null) =>
    invoke<void>("card_choose", { session, action, style }),
  expand: (session: number) => invoke<void>("expand", { session }),

  // Walkthrough (coach card and highlight overlays)
  walkControl: (walk: number, command: WalkCommand) => invoke<void>("walk_control", { walk, command }),
  walkPresented: (walk: number, revision: number) => invoke<void>("walk_presented", { walk, revision }),
  currentWalkFrame: () => invoke<WalkFrame | null>("current_walk_frame"),
  currentCoach: () => invoke<CoachPayload | null>("current_coach"),

  // Panel and card
  currentCapture: () => invoke<Capture | null>("current_capture"),
  process: (session: number, request: string, action: ActionId | null, requestId: number, style: Style | null = null,
    answers: PromptAnswer[] | null = null) =>
    invoke<Outcome>("process", { session, request, action, style, requestId, answers }),
  useAnswer: (session: number, replace: boolean) => invoke<void>("use_answer", { session, replace }),
  approveCursor: (session: number, id: string) => invoke<void>("approve_cursor", { session, id }),
  dismiss: (session: number) => invoke<void>("dismiss", { session }),
  calendarBadges: (session: number, badges: Badge[]) => invoke<void>("calendar_badges", { session, badges }),
  runAgent: (session: number, id: string) => invoke<void>("run_agent", { session, id }),
  stopAgent: (session: number) => invoke<void>("stop_agent", { session }),
  stopListening: (session: number) => invoke<void>("stop_listening", { session }),
  openSettings: () => invoke<void>("open_settings"),

  // Calendar review (panel)
  retryScheduleRow: (session: number, index: number) => invoke<Draft>("retry_schedule_row", { session, index }),
  applyPageContext: (session: number, name: string, about: string, remember: boolean) =>
    invoke<[Draft, PageInfo]>("apply_page_context", { session, name, about, remember }),
  planPractice: (session: number, due: Draft) => invoke<PracticePlan>("plan_practice", { session, due }),
  deadlinePreferences: () => invoke<DeadlinePreferences>("deadline_preferences"),
  calendars: () => invoke<CalendarList>("calendars"),
  calendarReview: (session: number, drafts: Candidate[], viewWeek: string | null, refresh: boolean) =>
    invoke<Review>("calendar_review", { session, drafts, viewWeek, refresh }),
  taskReview: (session: number, drafts: Candidate[], extraYears: number[], refresh: boolean) =>
    invoke<TaskReview>("task_review", { session, drafts, extraYears, refresh }),
  moveTask: (session: number, list: string, task: string, change: TaskChange, approvedConnection: number[]) =>
    invoke<TaskMove>("move_task", { session, list, task, change, approvedConnection }),
  taskDrag: (session: number, active: boolean) => invoke<void>("task_drag", { session, active }),
  openExisting: (session: number, link: string) => invoke<void>("open_existing", { session, link }),
  addSelected: (session: number, chosen: Chosen[], approvedConnection: number[]) =>
    invoke<Booking>("add_selected", { session, chosen, approvedConnection }),
  finishBatch: (id: string, undo: boolean) => invoke<Booking>("finish_batch", { id, undo }),
  pendingBatch: () => invoke<Results | null>("pending_batch"),
  openEvent: (id: string, key: string) => invoke<void>("open_event", { id, key }),

  // Cursor mode (floating button, panel and Settings)
  setCursorMode: (on: boolean) => invoke<void>("set_cursor_mode", { on }),
  modelStatus: () => invoke<ModelStatus>("model_status"),

  // Radial menu on the floating button
  toggleMenu: (open: boolean) => invoke<MenuLayout | null>("toggle_menu", { open }),
  toggleSnip: () => invoke<void>("toggle_snip"),

  // Quick settings (radial menu and Settings)
  quickSettings: () => invoke<QuickSettings>("quick_settings"),
  setQuickSetting: (key: QuickSetting, on: boolean) => invoke<void>("set_quick_setting", { key, on }),

  // Status badge beside the pointer
  generation: () => invoke<Generation>("generation"),

  // Alt+Shift+C switch (panel, Settings and the radial menu)
  openHotkey: () => invoke<boolean>("open_hotkey"),
  setOpenHotkey: (on: boolean) => invoke<void>("set_open_hotkey", { on }),

  // Overlay
  currentOverlay: () => invoke<Overlay>("current_overlay"),
};
