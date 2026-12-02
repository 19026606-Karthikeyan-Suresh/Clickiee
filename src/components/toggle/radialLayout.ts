// Where the radial menu's items go around the floating button. Rust grows
// the window around the button and says whether it had to pull it onto the
// work area (`full: false`); then the items fan out on the widest arc that
// stays inside the window, facing the open side of the screen.

import type { MenuLayout } from "../../ipc/types";

/** Item button diameter in DIP. */
export const ITEM = 36;
/** Ring radius (button center to item center) when the full ring fits. */
const RING = 66;
/** Item centers stay this far inside the window (half an item plus glow). */
const MARGIN = ITEM / 2 + 4;
/** Minimum distance between neighbouring item centers. */
const SPACING = 42;
/** Slack beyond the items before the pointer counts as having left. */
const SLACK = 14;

export type Arrangement = {
  /** The button's center in the window (DIP). */
  cx: number;
  cy: number;
  /** Item centers relative to the button center. */
  points: [number, number][];
  /** Distance from the center within which the menu stays open. */
  safe: number;
};

const rad = (deg: number) => deg * Math.PI / 180;

function around(cx: number, cy: number, radius: number, angles: number[]): Arrangement {
  return {
    cx, cy,
    points: angles.map(angle => [radius * Math.cos(rad(angle)), radius * Math.sin(rad(angle))]),
    safe: radius + ITEM / 2 + SLACK,
  };
}

export function arrange(layout: MenuLayout, count: number): Arrangement {
  const [cx, cy] = layout.center;
  const even = (start: number, step: number) => Array.from({ length: count }, (_, i) => start + i * step);
  if (layout.full) return around(cx, cy, RING, even(-90, 360 / count));

  const inside = (radius: number, angle: number) => {
    const x = cx + radius * Math.cos(rad(angle));
    const y = cy + radius * Math.sin(rad(angle));
    return x >= MARGIN && x <= layout.size - MARGIN && y >= MARGIN && y <= layout.size - MARGIN;
  };
  // Grow the radius until the arc of on-window angles around `facing` is
  // wide enough for every item at SPACING. Corners need a larger radius.
  for (let radius = RING; radius <= layout.size; radius += 6) {
    if (!inside(radius, layout.facing)) continue;
    const step = 2 * Math.asin(Math.min(1, SPACING / 2 / radius)) * 180 / Math.PI;
    const need = step * (count - 1);
    let low = layout.facing;
    let high = layout.facing;
    while (high - low < 360 && inside(radius, low - 1)) low -= 1;
    while (high - low < 360 && inside(radius, high + 1)) high += 1;
    if (high - low < need) continue;
    const middle = Math.min(Math.max(layout.facing, low + need / 2), high - need / 2);
    return around(cx, cy, radius, even(middle - need / 2, step));
  }
  // A work area too small for any arc: keep the ring, even if clipped.
  return around(cx, cy, RING, even(-90, 360 / count));
}
