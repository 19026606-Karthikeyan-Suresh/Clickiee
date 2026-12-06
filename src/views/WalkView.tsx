// One walkthrough highlight overlay per monitor (?monitor=<index>). Rust sends
// frames in this monitor's own physical pixels; the window covers exactly the
// monitor, so CSS pixels are physical pixels divided by monitor width over
// window width. The whole window is click-through (see walk.css).

import { useCallback, useEffect, useRef, useState } from "react";
import { commands } from "../ipc/commands";
import { useEvent } from "../ipc/events";
import type { WalkFrame } from "../ipc/types";
import "./walk.css";

/** True when `next` is older than what is already drawn. */
const older = (next: WalkFrame, last: WalkFrame | null) =>
  !!last && next.walk === last.walk &&
  (next.revision < last.revision || (next.revision === last.revision && next.frame < last.frame));

export function WalkView() {
  const [frame, setFrame] = useState<WalkFrame | null>(null);
  const applied = useRef<WalkFrame | null>(null);
  const acknowledged = useRef("");

  const apply = useCallback((next: WalkFrame | null) => {
    if (!next || older(next, applied.current)) return;
    applied.current = next;
    setFrame(next);
  }, []);
  useEvent("walk", apply, () => {
    void commands.currentWalkFrame().then(apply).catch(() => {});
  });

  // Tell Rust once the first frame of a new revision has actually painted, so
  // the coach card only appears beside a highlight that is on screen.
  const walk = frame?.walk;
  const revision = frame?.revision;
  const drawn = !!frame?.visible && !!frame.highlight;
  useEffect(() => {
    if (walk === undefined || revision === undefined || !drawn) return;
    const key = walk + "-" + revision;
    if (acknowledged.current === key) return;
    let cancelled = false;
    const timer = setTimeout(() => {
      if (cancelled) return;
      acknowledged.current = key;
      void commands.walkPresented(walk, revision).catch(() => {});
    }, 34);
    const first = requestAnimationFrame(() => requestAnimationFrame(() => {
      if (cancelled || acknowledged.current === key) return;
      clearTimeout(timer);
      acknowledged.current = key;
      void commands.walkPresented(walk, revision).catch(() => {});
    }));
    return () => { cancelled = true; clearTimeout(timer); cancelAnimationFrame(first); };
  }, [walk, revision, drawn]);

  if (!frame?.visible) return null;
  const scale = frame.monitor.w / Math.max(1, window.innerWidth);
  const css = (value: number) => value / scale;
  const key = frame.walk + "-" + (frame.highlight?.index ?? 0) + "-" + frame.revision;
  const highlight = frame.highlight;
  const beacon = frame.beacon;
  const arc = beacon && (() => {
    const from = { x: css(beacon.from[0]), y: css(beacon.from[1]) };
    const to = { x: css(beacon.to[0]), y: css(beacon.to[1]) };
    const bend = { x: (from.x + to.x) / 2, y: Math.min(from.y, to.y) - 36 };
    return "M " + from.x + " " + from.y + " Q " + bend.x + " " + bend.y + " " + to.x + " " + to.y;
  })();

  return <div className="walk" aria-hidden="true">
    {arc && <svg className="walk-beacon"><path key={key} pathLength={1} d={arc} /></svg>}
    {highlight && <div key={key} className="walk-ring" data-pulse={highlight.pulse || undefined} style={{
      transform: `translate(${css(highlight.rect.x)}px, ${css(highlight.rect.y)}px)`,
      width: css(highlight.rect.w), height: css(highlight.rect.h),
    }}>
      <div className="walk-pulse"><span className="walk-number">{highlight.index + 1}</span></div>
    </div>}
  </div>;
}
