// The floating cursor-mode button. A click turns cursor mode on or off; a drag
// (more than a few pixels) moves the window, and Rust saves where it lands.
// While the local model loads, an arc spins around it; when the model is
// ready the arc closes into a full ring and the ring settles with a pulse.
// Resting the pointer on it opens the radial menu around it.

import { getCurrentWindow } from "@tauri-apps/api/window";
import { useRef, type CSSProperties, type PointerEvent } from "react";
import { PaperPlane } from "../cursor/PaperPlane";
import { MENU_ITEMS, RadialMenu } from "./RadialMenu";
import { useCursorMode } from "./useCursorMode";
import { useModelStatus } from "./useModelStatus";
import { useRadialMenu } from "./useRadialMenu";
import "./toggle.css";

const DRAG_THRESHOLD = 4;

export function ToggleButton() {
  const { on, pending, toggle } = useCursorMode();
  const model = useModelStatus();
  const menu = useRadialMenu(MENU_ITEMS);
  const loading = model === "loading";
  const press = useRef<{ x: number; y: number; dragged: boolean } | null>(null);

  function down(event: PointerEvent<HTMLButtonElement>) {
    if (event.button !== 0) return;
    press.current = { x: event.screenX, y: event.screenY, dragged: false };
    // A press is a click or a drag, not a rest: drop the pending hover intent.
    menu.leave();
  }

  function move(event: PointerEvent<HTMLButtonElement>) {
    const start = press.current;
    if (!start || start.dragged || !(event.buttons & 1)) return;
    if (Math.hypot(event.screenX - start.x, event.screenY - start.y) > DRAG_THRESHOLD) {
      start.dragged = true;
      // Shrink back to the button first, so the saved position is the button's.
      void menu.closeNow().then(() => getCurrentWindow().startDragging()).catch(() => {});
    }
  }

  function click() {
    const dragged = press.current?.dragged;
    press.current = null;
    if (!dragged) toggle();
  }

  // The button sits at the window center unless the open menu was pulled onto
  // the work area; then Rust says where the button's center is.
  const at = menu.arrangement;
  const style = at ? { "--cx": `${at.cx}px`, "--cy": `${at.cy}px` } as CSSProperties : undefined;

  return <div className="toggle-root" data-menu={menu.state} style={style}>
    <RadialMenu state={menu.state} arrangement={at} onSnip={menu.snip} />
    <button type="button" className="toggle-button" data-on={on} data-pending={pending} data-model={model}
      role="switch" aria-checked={on} aria-busy={pending || loading} aria-haspopup="menu"
      aria-expanded={menu.state === "open"}
      aria-label="Clickiee cursor"
      title={`Clickiee cursor: ${on ? "on" : "off"}${loading ? " · loading model…" : ""} · Alt+Shift+X · drag to move · rest here for the menu`}
      onPointerDown={down} onPointerMove={move} onClick={click}
      onPointerEnter={menu.enter} onPointerLeave={menu.leave}>
      <span className="glow" aria-hidden="true" />
      <svg className="arc" viewBox="0 0 52 52" aria-hidden="true"><circle cx="26" cy="26" r="24" pathLength={1} /></svg>
      <span className="plane"><PaperPlane size={22} /></span>
    </button>
  </div>;
}
