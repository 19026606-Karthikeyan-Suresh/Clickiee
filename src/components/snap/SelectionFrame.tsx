// The Snap Mode selection: four dim panels around a clear rectangle plus four
// edge lines. Every part is positioned with transform only and updated
// directly on the DOM, so dragging never triggers layout or React renders.

import { useImperativeHandle, useRef, type Ref } from "react";
import "./snap.css";

/** A rectangle in this window's CSS pixels. */
export type LocalRect = { x: number; y: number; w: number; h: number };
export type FrameHandle = { draw(rect: LocalRect | null): void };

const DIMS = ["top", "bottom", "left", "right"] as const;
const EDGES = ["edge-top", "edge-bottom", "edge-left", "edge-right"] as const;
const EDGE = 1.5;

export function SelectionFrame({ handle }: { handle: Ref<FrameHandle> }) {
  const parts = useRef<Partial<Record<string, HTMLDivElement | null>>>({});
  useImperativeHandle(handle, () => ({
    draw(rect) {
      const W = window.innerWidth, H = window.innerHeight;
      const set = (key: string, transform: string, visible = true) => {
        const element = parts.current[key];
        if (!element) return;
        element.style.transform = transform;
        element.style.opacity = visible ? "1" : "0";
      };
      const clipped = rect && (() => {
        const x = Math.max(0, rect.x), y = Math.max(0, rect.y);
        const right = Math.min(W, rect.x + rect.w), bottom = Math.min(H, rect.y + rect.h);
        return right > x && bottom > y ? { x, y, w: right - x, h: bottom - y } : null;
      })();
      if (!clipped) {
        set("top", "scaleY(1)");
        set("bottom", "scaleY(0)", false);
        set("left", "scale(0)", false);
        set("right", "scale(0)", false);
        for (const edge of EDGES) set(edge, "scale(0)", false);
        return;
      }
      const { x, y, w, h } = clipped;
      set("top", `scaleY(${y / H})`);
      set("bottom", `scaleY(${(H - y - h) / H})`);
      set("left", `translateY(${y}px) scale(${x / W}, ${h / H})`);
      set("right", `translate(${x + w}px, ${y}px) scale(${(W - x - w) / W}, ${h / H})`);
      set("edge-top", `translate(${x}px, ${y}px) scaleX(${w / W})`);
      set("edge-bottom", `translate(${x}px, ${y + h - EDGE}px) scaleX(${w / W})`);
      set("edge-left", `translate(${x}px, ${y}px) scaleY(${h / H})`);
      set("edge-right", `translate(${x + w - EDGE}px, ${y}px) scaleY(${h / H})`);
    },
  }), []);
  return <div className="snap-frame" aria-hidden="true">
    {[...DIMS, ...EDGES].map(key => <div key={key} className={"snap-part " + key}
      ref={element => { parts.current[key] = element; }} />)}
  </div>;
}
