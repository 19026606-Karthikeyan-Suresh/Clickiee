// The click-through overlay: guide highlights, calendar badges beside times
// in a snipped area, and short notices. Everything is positioned with
// transform so step changes glide instead of jumping.

import { useEffect, useState, type CSSProperties } from "react";
import { availabilityLabel } from "../components/calendar/CalendarReview";
import { PaperPlane } from "../components/cursor/PaperPlane";
import { commands } from "../ipc/commands";
import { useEvent } from "../ipc/events";
import type { Overlay, Rect } from "../ipc/types";
import "./overlay.css";

export function OverlayView() {
  const [overlay, setOverlay] = useState<Overlay | null>(null);
  const [size, setSize] = useState({ width: window.innerWidth, height: window.innerHeight });
  useEvent("overlay", setOverlay, () => {
    void commands.currentOverlay().then(setOverlay).catch(() => {});
  });
  useEffect(() => {
    const resize = () => setSize({ width: window.innerWidth, height: window.innerHeight });
    window.addEventListener("resize", resize);
    return () => window.removeEventListener("resize", resize);
  }, []);
  if (!overlay?.bounds || overlay.kind === "none") return null;
  const bounds = overlay.bounds;
  const xScale = size.width / bounds.w;
  const yScale = size.height / bounds.h;
  const local = (rect: Rect) => ({
    x: (rect.x - bounds.x) * xScale, y: (rect.y - bounds.y) * yScale, w: rect.w * xScale, h: rect.h * yScale,
  });
  const at = (x: number, y: number, extra: CSSProperties = {}): CSSProperties =>
    ({ transform: `translate(${x}px, ${y}px)`, ...extra });

  // A notice with a cursor (the model-ready message) sits just below-right of
  // the pointer, kept on screen; other notices stay at the top centre.
  if (overlay.kind === "notice" && overlay.cursor) {
    const x = (overlay.cursor[0] - bounds.x) * xScale;
    const y = (overlay.cursor[1] - bounds.y) * yScale;
    return <div key={overlay.session} className="notice-anchor" style={at(Math.max(8, Math.min(size.width - 200, x + 20)),
      Math.max(8, Math.min(size.height - 48, y + 22)))}>
      <div className="notice beside" role="status"><PaperPlane size={15} /> {overlay.message}</div>
    </div>;
  }

  if (overlay.kind === "notice") return <div className="notice" role="status">
    <PaperPlane size={15} /> {overlay.message}
  </div>;

  if (overlay.kind === "badges") return <>{overlay.badges.map((badge, i) => {
    const area = local(badge.rect);
    return <div key={i} className="badge-anchor" style={at(Math.max(0, Math.min(size.width - 95, area.x + area.w + 8)), Math.max(0, area.y))}>
      <span className={"badge " + badge.label.toLowerCase()}>{availabilityLabel[badge.label]}</span>
    </div>;
  })}</>;

  if (overlay.kind === "guide" && overlay.step) {
    const target = local(overlay.step.rect);
    const cursor = overlay.cursor ?? [overlay.step.rect.x - 52, overlay.step.rect.y - 42];
    const from = { x: (cursor[0] - bounds.x) * xScale, y: (cursor[1] - bounds.y) * yScale };
    const control = { x: (from.x + target.x) / 2, y: Math.min(from.y, target.y) - 36 };
    const tipBelow = target.y < size.height - 110;
    return <>
      <div className="target" style={at(target.x, target.y, { width: target.w, height: target.h })}>
        <span>{overlay.index + 1}</span>
      </div>
      <svg className="beacon" aria-hidden="true"><path key={overlay.index} pathLength={1} d={
        "M " + from.x + " " + from.y + " Q " + control.x + " " + control.y + " " + target.x + " " + target.y
      } /></svg>
      <div className="guide-tip" style={at(Math.max(8, Math.min(size.width - 275, target.x)),
        tipBelow ? target.y + target.h + 12 : Math.max(0, target.y - 84))}>
        <span key={overlay.index} className="reveal">{overlay.step.instruction}</span>
      </div>
    </>;
  }
  return null;
}
