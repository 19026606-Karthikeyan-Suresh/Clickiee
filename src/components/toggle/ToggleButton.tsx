import { getCurrentWindow } from "@tauri-apps/api/window";
import { ChevronDown, Scissors, Settings2 } from "lucide-react";
import { useEffect, useRef, useState, type PointerEvent } from "react";
import { commands } from "../../ipc/commands";
import { useEvent } from "../../ipc/events";
import { errorText, type MenuLayout } from "../../ipc/types";
import { PaperPlane } from "../cursor/PaperPlane";
import { useCursorMode } from "./useCursorMode";
import { useModelStatus } from "./useModelStatus";
import "./toggle.css";

export function ToggleButton() {
  const { on, pending, toggle } = useCursorMode();
  const model = useModelStatus();
  const [layout, setLayout] = useState<MenuLayout | null>(null);
  const [message, setMessage] = useState("");
  const opening = useRef(false);
  const menu = useRef<HTMLButtonElement>(null);
  const snip = useRef<HTMLButtonElement>(null);
  const press = useRef<{ x: number; y: number; dragged: boolean } | null>(null);

  useEvent("toggle-menu-close", () => { opening.current = false; setLayout(null); });
  useEvent("open-launcher-menu", () => {
    if (layout) snip.current?.focus();
    else run(open);
  });
  useEffect(() => { if (layout) snip.current?.focus(); }, [layout]);

  async function close(restore = false) {
    opening.current = false;
    setLayout(null);
    await commands.toggleMenu(false);
    if (restore) menu.current?.focus();
  }

  useEffect(() => {
    if (!layout) return;
    const blur = () => { void close().catch(() => {}); };
    window.addEventListener("blur", blur);
    return () => window.removeEventListener("blur", blur);
  }, [layout]);

  async function open() {
    if (layout) { await close(true); return; }
    if (opening.current) return;
    opening.current = true;
    setMessage("");
    try {
      const next = await commands.toggleMenu(true);
      if (opening.current) setLayout(next);
    } finally {
      opening.current = false;
    }
  }

  function run(action: () => Promise<unknown>) {
    void action().catch(error => setMessage(errorText(error)));
  }

  function move(event: PointerEvent<HTMLButtonElement>) {
    const start = press.current;
    if (!start || start.dragged || !(event.buttons & 1)) return;
    if (Math.hypot(event.screenX - start.x, event.screenY - start.y) <= 4) return;
    start.dragged = true;
    run(async () => {
      if (layout) await close();
      await getCurrentWindow().startDragging();
    });
  }

  return <div className="toggle-root" onKeyDown={event => {
    if (event.key === "Escape" && (layout || opening.current)) {
      event.preventDefault();
      run(() => close(true));
    }
  }}>
    <div className="launcher" style={{ top: layout?.launcher_top ?? 0 }}>
      <button className="launcher-cursor" type="button" role="switch" aria-checked={on}
        aria-busy={pending || model === "loading"} aria-label="Clickiee cursor"
        title="Toggle cursor mode (Alt+Shift+X). Drag to move."
        onPointerDown={event => {
          if (event.button === 0) press.current = { x: event.screenX, y: event.screenY, dragged: false };
        }} onPointerMove={move} onClick={event => {
          const dragged = press.current?.dragged && event.detail !== 0;
          press.current = null;
          if (!dragged) toggle();
        }}>
        <span className="launcher-plane" data-loading={model === "loading"}><PaperPlane size={17} /></span>
        Cursor {on ? "on" : "off"}
      </button>
      <button ref={menu} className="launcher-menu" type="button" aria-expanded={!!layout}
        aria-controls={layout ? "launcher-actions" : undefined} onClick={() => run(open)}
        onKeyDown={event => {
          if (event.key !== "ArrowDown") return;
          event.preventDefault();
          if (layout) snip.current?.focus();
          else run(open);
        }}>
        Menu <ChevronDown size={13} aria-hidden />
      </button>
    </div>
    {layout && <nav id="launcher-actions" className="launcher-actions"
      style={{ top: layout.above ? Math.max(4, layout.launcher_top - 83) : layout.launcher_top + 54 }}
      aria-label="Clickiee actions" onKeyDown={event => {
        if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
        event.preventDefault();
        const actions = [...event.currentTarget.querySelectorAll("button")];
        const next = actions.indexOf(document.activeElement as HTMLButtonElement) + (event.key === "ArrowDown" ? 1 : -1);
        actions[(next + actions.length) % actions.length]?.focus();
      }}>
      <button ref={snip} type="button" onClick={() => run(async () => { await close(); await commands.toggleSnip(); })}>
        <Scissors size={16} /> Snip an area
      </button>
      <button type="button" onClick={() => run(async () => { await close(); await commands.openSettings(); })}>
        <Settings2 size={16} /> Settings
      </button>
    </nav>}
    {message && <span className="launcher-error" role="status">{message}</span>}
  </div>;
}
