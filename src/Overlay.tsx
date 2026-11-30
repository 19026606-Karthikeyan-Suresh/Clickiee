import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState, type PointerEvent } from "react";
import { type Badge, type Rect, type Step } from "./types";

type Overlay = {
  session: number; kind: string; bounds?: Rect; frame?: Rect; step?: Step;
  cursor?: [number, number];
  index: number; count: number; badges: Badge[]; message: string;
};
type Point = { x: number; y: number };

export function OverlayView() {
  const [overlay, setOverlay] = useState<Overlay | null>(null);
  const [drag, setDrag] = useState<{ start: Point; end: Point } | null>(null);
  const [size, setSize] = useState({ width: window.innerWidth, height: window.innerHeight });
  useEffect(() => {
    let active = true;
    const off = listen<Overlay>("overlay", ({ payload }) => { if (active) { setOverlay(payload); setDrag(null); } });
    void off.then(() => invoke<Overlay>("current_overlay")).then(value => { if (active) setOverlay(value); }).catch(() => {});
    const resize = () => setSize({ width: window.innerWidth, height: window.innerHeight });
    window.addEventListener("resize", resize);
    return () => { active = false; void off.then(unlisten => unlisten()); window.removeEventListener("resize", resize); };
  }, []);
  if (!overlay?.bounds || !overlay.kind) return null;
  const bounds = overlay.bounds;
  const xScale = size.width / bounds.w;
  const yScale = size.height / bounds.h;
  const relative = (rect: Rect) => ({
    left: (rect.x - bounds.x) * xScale, top: (rect.y - bounds.y) * yScale, width: rect.w * xScale, height: rect.h * yScale,
  });
  const point = (event: PointerEvent) => ({
    x: Math.min(size.width, Math.max(0, event.clientX)),
    y: Math.min(size.height, Math.max(0, event.clientY)),
  });
  function finish(event: PointerEvent) {
    if (!drag) return;
    const end = point(event);
    const w = Math.abs(drag.start.x - end.x);
    const h = Math.abs(drag.start.y - end.y);
    setDrag(null);
    if (w < 5 || h < 5) return;
    void invoke("finish_snip", { session: overlay!.session, rect: {
      x: Math.floor(bounds.x + Math.min(drag.start.x, end.x) / xScale),
      y: Math.floor(bounds.y + Math.min(drag.start.y, end.y) / yScale),
      w: Math.ceil(w / xScale), h: Math.ceil(h / yScale),
    } }).catch(() => {});
  }
  if (overlay.kind === "snip") return <div className="snip-overlay"
    onPointerDown={event => {
      if (event.button !== 0) return;
      event.currentTarget.setPointerCapture(event.pointerId);
      const start = point(event);
      setDrag({ start, end: start });
    }} onPointerMove={event => { if (drag) setDrag({ start: drag.start, end: point(event) }); }}
    onPointerCancel={() => setDrag(null)} onPointerUp={finish}>
    <div className="snip-banner">Drag within the outlined window <kbd>Esc</kbd></div>
    {overlay.frame && <div className="snip-frame" style={relative(overlay.frame)} />}
    {drag && <div className="snip-area" style={{
      left: Math.min(drag.start.x, drag.end.x), top: Math.min(drag.start.y, drag.end.y),
      width: Math.abs(drag.start.x - drag.end.x), height: Math.abs(drag.start.y - drag.end.y),
    }} />}
  </div>;
  if (overlay.kind === "notice") return <div className="snip-banner notice">{overlay.message}</div>;
  if (overlay.kind === "badges") return <>{overlay.badges.map((badge, i) => {
    const position = relative(badge.rect);
    return <div key={i} className="badge-anchor" style={{
      left: Math.max(0, Math.min(size.width - 95, position.left + position.width + 8)), top: Math.max(0, position.top),
    }}><span className={"badge " + badge.label.toLowerCase()}>{badge.label}</span></div>;
  })}</>;
  if (overlay.kind === "guide" && overlay.step) {
    const position = relative(overlay.step.rect);
    const cursor = overlay.cursor ?? [overlay.step.rect.x - 52, overlay.step.rect.y - 42];
    const from = { x: (cursor[0] - bounds.x) * xScale, y: (cursor[1] - bounds.y) * yScale };
    const control = { x: (from.x + position.left) / 2, y: Math.min(from.y, position.top) - 36 };
    return <>
      <div className="target" key={overlay.index} style={position}><span>{overlay.index + 1}</span></div>
      <svg className="beacon" aria-hidden="true"><path key={overlay.index} pathLength={1} d={
        "M " + from.x + " " + from.y + " Q " + control.x + " " + control.y + " " + position.left + " " + position.top
      } /></svg>
      <div className="guide-tip" style={{ left: Math.max(8, Math.min(size.width - 275, position.left)),
        top: position.top < size.height - 110 ? position.top + position.height + 12 : Math.max(0, position.top - 84) }}>
        {overlay.step.instruction}
      </div>
    </>;
  }
  return null;
}
