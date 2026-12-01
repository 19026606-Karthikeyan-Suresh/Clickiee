// The floating cursor-mode button. A click turns cursor mode on or off; a drag
// (more than a few pixels) moves the window, and Rust saves where it lands.
// While the local model loads, an arc spins around it; when the model is
// ready the arc closes into a full ring and the ring settles with a pulse.

import { getCurrentWindow } from "@tauri-apps/api/window";
import { useRef, type PointerEvent } from "react";
import { PaperPlane } from "../cursor/PaperPlane";
import { useCursorMode } from "./useCursorMode";
import { useModelStatus } from "./useModelStatus";
import "./toggle.css";

const DRAG_THRESHOLD = 4;

export function ToggleButton() {
  const { on, pending, toggle } = useCursorMode();
  const model = useModelStatus();
  const loading = model === "loading";
  const press = useRef<{ x: number; y: number; dragged: boolean } | null>(null);

  function down(event: PointerEvent<HTMLButtonElement>) {
    if (event.button !== 0) return;
    press.current = { x: event.screenX, y: event.screenY, dragged: false };
  }

  function move(event: PointerEvent<HTMLButtonElement>) {
    const start = press.current;
    if (!start || start.dragged || !(event.buttons & 1)) return;
    if (Math.hypot(event.screenX - start.x, event.screenY - start.y) > DRAG_THRESHOLD) {
      start.dragged = true;
      void getCurrentWindow().startDragging().catch(() => {});
    }
  }

  function click() {
    const dragged = press.current?.dragged;
    press.current = null;
    if (!dragged) toggle();
  }

  return <button type="button" className="toggle-button" data-on={on} data-pending={pending} data-model={model}
    role="switch" aria-checked={on} aria-busy={pending || loading}
    aria-label="Clickiee cursor"
    title={`Clickiee cursor: ${on ? "on" : "off"}${loading ? " · loading model…" : ""} · Alt+Shift+X · drag to move`}
    onPointerDown={down} onPointerMove={move} onClick={click}>
    <span className="glow" aria-hidden="true" />
    <svg className="arc" viewBox="0 0 52 52" aria-hidden="true"><circle cx="26" cy="26" r="24" pathLength={1} /></svg>
    <span className="plane"><PaperPlane size={22} /></span>
  </button>;
}
