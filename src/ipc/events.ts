// Typed subscriptions for events Rust sends to the webviews.

import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef } from "react";
import type {
  Capture, Card, CoachPayload, Delta, Generation, ModelStatus, Overlay, Peek, Progress, QuickSettings, Rect, SiteProfile, Snapshot, SnapSignal, SurfaceSignal, VoiceModelProgress, VoicePayload, WalkFrame,
} from "./types";

export type Events = {
  surface: SurfaceSignal;
  interaction: Snapshot;
  peek: Peek;
  card: Card;
  capture: Capture;
  overlay: Overlay;
  walk: WalkFrame;
  coach: CoachPayload;
  snap: SnapSignal;
  "snap-rect": Rect;
  "answer-stream": Delta;
  "agent-progress": Progress;
  "model-status": ModelStatus;
  "open-hotkey": boolean;
  status: Generation;
  "quick-settings": QuickSettings;
  "site-remembered": SiteProfile;
  "toggle-menu-close": null;
  "open-launcher-menu": null;
  "task-drag-cancelled": number;
  voice: VoicePayload;
  "voice-model": VoiceModelProgress;
};

/**
 * Subscribes to `event` for the component's lifetime. The handler may change
 * between renders without resubscribing. `ready` runs once the listener is
 * live, which is the moment to fetch current state without missing updates.
 */
export function useEvent<K extends keyof Events>(event: K, handler: (payload: Events[K]) => void, ready?: () => void) {
  const latest = useRef(handler);
  latest.current = handler;
  const onReady = useRef(ready);
  onReady.current = ready;
  useEffect(() => {
    let live = true;
    const off = listen<Events[K]>(event, ({ payload }) => { if (live) latest.current(payload); });
    void off.then(() => { if (live) onReady.current?.(); });
    return () => { live = false; void off.then(unlisten => unlisten()); };
  }, [event]);
}
