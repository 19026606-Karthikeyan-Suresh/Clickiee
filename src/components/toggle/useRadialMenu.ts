// The radial menu's state machine. Resting the pointer on the button for
// INTENT ms opens it (a quick pass over the button does nothing). While open,
// the menu stays up as long as the pointer is within the safe circle around
// the button, which covers the gap between the button and the items; leaving
// it for LEAVE_GRACE ms, leaving the window, or Rust's fallback event closes it.
//
//   closed ──hover INTENT──▶ opening ──Rust grew window──▶ open
//     ▲                                                     │ leave
//     └──── Rust shrank window ◀── EXIT animation ◀── closing ◀┘
//                      (re-hover while closing reopens at once)
//
// Every async step carries a token, so a late answer from Rust can never
// reopen a menu the user already left.

import { useEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { commands } from "../../ipc/commands";
import { useEvent } from "../../ipc/events";
import { duration, useReducedMotion } from "../../motion/useReducedMotion";
import { arrange, type Arrangement } from "./radialLayout";

export type MenuState = "closed" | "opening" | "open" | "closing";

/** How long the pointer must rest on the button before the menu opens. */
const INTENT = 250;
/** How long the pointer may stray past the safe circle (rim jitter). */
const LEAVE_GRACE = 120;
/** The items' exit animation, before Rust shrinks the window. */
const EXIT = 220;

export function useRadialMenu(count: number) {
  const reduced = useReducedMotion();
  const [state, setState] = useState<MenuState>("closed");
  const [arrangement, setArrangement] = useState<Arrangement | null>(null);
  const current = useRef<MenuState>("closed");
  const placed = useRef<Arrangement | null>(null);
  const token = useRef(0);
  const intent = useRef<number | undefined>(undefined);
  const grace = useRef<number | undefined>(undefined);
  const exit = useRef<number | undefined>(undefined);

  function go(next: MenuState) {
    current.current = next;
    setState(next);
  }

  function place(next: Arrangement | null) {
    placed.current = next;
    setArrangement(next);
  }

  function clearTimers() {
    window.clearTimeout(intent.current);
    window.clearTimeout(grace.current);
    window.clearTimeout(exit.current);
    intent.current = grace.current = exit.current = undefined;
  }

  async function open() {
    clearTimers();
    const mine = ++token.current;
    if (current.current !== "open") go("opening");
    try {
      const layout = await commands.toggleMenu(true);
      if (mine !== token.current || !layout) return;
      // Mount the items now, let one frame paint them in the closed pose at
      // the new size, then spring out (otherwise they'd pop in untransitioned).
      flushSync(() => place(arrange(layout, count)));
      requestAnimationFrame(() => requestAnimationFrame(() => {
        if (mine === token.current) go("open");
      }));
    } catch {
      if (mine === token.current) go("closed");
    }
  }

  function finish(mine: number) {
    if (mine !== token.current) return;
    go("closed");
    place(null);
  }

  /** Plays the exit, then asks Rust to shrink the window. */
  function close() {
    if (current.current === "closed" || current.current === "closing") return;
    clearTimers();
    const mine = ++token.current;
    go("closing");
    exit.current = window.setTimeout(() => {
      void commands.toggleMenu(false).catch(() => {}).finally(() => finish(mine));
    }, duration(reduced, EXIT));
  }

  /** Closes without animation, resolving once the window is small again
   *  (before a drag moves it). */
  async function closeNow() {
    clearTimers();
    if (current.current === "closed") return;
    const mine = ++token.current;
    go("closing");
    await commands.toggleMenu(false).catch(() => {});
    finish(mine);
  }

  /** The scissors: Rust shrinks the window and starts Snap Mode. */
  function snip() {
    clearTimers();
    token.current += 1;
    go("closed");
    place(null);
    void commands.toggleSnip().catch(() => {});
  }

  function enter(event: { buttons: number }) {
    if (event.buttons) return;
    if (current.current === "closing") {
      void open();
      return;
    }
    if (current.current !== "closed") return;
    window.clearTimeout(intent.current);
    intent.current = window.setTimeout(() => void open(), INTENT);
  }

  function leave() {
    if (current.current === "closed") {
      window.clearTimeout(intent.current);
      intent.current = undefined;
    }
  }

  // Safe-zone tracking while open. The whole window receives the pointer, so
  // moving across the gap between button and items never leaves it.
  useEffect(() => {
    if (state !== "open") return;
    function move(event: PointerEvent) {
      const at = placed.current;
      if (!at) return;
      if (Math.hypot(event.clientX - at.cx, event.clientY - at.cy) <= at.safe) {
        window.clearTimeout(grace.current);
        grace.current = undefined;
      } else if (grace.current === undefined) {
        grace.current = window.setTimeout(close, LEAVE_GRACE);
      }
    }
    const root = document.documentElement;
    document.addEventListener("pointermove", move);
    root.addEventListener("pointerleave", close);
    return () => {
      document.removeEventListener("pointermove", move);
      root.removeEventListener("pointerleave", close);
    };
  });

  // Rust's fallback when the pointer left without a `pointerleave`, and the
  // reset after Snap Mode or a Settings save placed the button again.
  useEvent("toggle-menu-close", close);

  useEffect(() => () => clearTimers(), []);

  return { state, arrangement, enter, leave, close, closeNow, snip };
}
