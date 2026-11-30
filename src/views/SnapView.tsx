// One Snap Mode overlay per monitor. The selection rectangle comes from Rust
// (driven by the global mouse hook) in virtual-desktop pixels; each overlay
// draws only its own monitor's part, at that monitor's DPI.

import { useRef, useState } from "react";
import { PaperPlane } from "../components/cursor/PaperPlane";
import { SelectionFrame, type FrameHandle } from "../components/snap/SelectionFrame";
import { useEvent } from "../ipc/events";
import type { Rect } from "../ipc/types";

export function SnapView() {
  const frame = useRef<FrameHandle>(null);
  const monitor = useRef<{ bounds: Rect; scale: number } | null>(null);
  const [active, setActive] = useState(false);
  const [dragging, setDragging] = useState(false);
  const pending = useRef<Rect | null>(null);
  const scheduled = useRef(0);

  useEvent("snap", signal => {
    monitor.current = signal;
    const entering = signal.state === "enter";
    setActive(entering);
    setDragging(false);
    pending.current = null;
    frame.current?.draw(null);
  });

  useEvent("snap-rect", rect => {
    pending.current = rect;
    setDragging(true);
    if (scheduled.current) return;
    scheduled.current = requestAnimationFrame(() => {
      scheduled.current = 0;
      const current = monitor.current;
      const next = pending.current;
      if (!current || !next) return;
      frame.current?.draw({
        x: (next.x - current.bounds.x) / current.scale,
        y: (next.y - current.bounds.y) / current.scale,
        w: next.w / current.scale,
        h: next.h / current.scale,
      });
    });
  });

  if (!active) return null;
  return <div className="snap" data-dragging={dragging}>
    <SelectionFrame handle={frame} />
    <div className="snap-banner" role="status">
      <PaperPlane size={15} /> Drag across anything you want Clickiee to look at <kbd>Esc</kbd>
    </div>
  </div>;
}
