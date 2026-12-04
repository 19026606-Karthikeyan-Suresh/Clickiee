// The webview half of the surface handshake (see src-tauri/src/app/surfaces.rs):
// render new content while hidden, report its size, then play the entrance
// from the corner that faces the pointer. Exits play first, then Rust hides.

import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type RefObject } from "react";
import { commands } from "../ipc/commands";
import { useEvent } from "../ipc/events";
import { duration, useReducedMotion } from "./useReducedMotion";

export type SurfaceState = "hidden" | "shown" | "exiting";

/** Waits for React to commit pending content before measuring it. */
const settle = () => new Promise<void>(resolve => setTimeout(resolve, 0));
/** Waits for the first painted frame (with a fallback for throttled hidden windows). */
const frame = () => new Promise<void>(resolve => {
  const timer = setTimeout(resolve, 34);
  requestAnimationFrame(() => requestAnimationFrame(() => { clearTimeout(timer); resolve(); }));
});

export function useSurface(root: RefObject<HTMLElement | null>, options: { onEnter?: () => void } = {}) {
  const [state, setState] = useState<SurfaceState>("hidden");
  const [origin, setOrigin] = useState("top left");
  const reduced = useReducedMotion();
  const seq = useRef(0);
  const shown = useRef(false);
  const onEnter = useRef(options.onEnter);
  onEnter.current = options.onEnter;

  useEvent("surface", async signal => {
    seq.current = signal.seq;
    if (signal.state === "enter") {
      if (signal.work_size && root.current) {
        root.current.style.setProperty("--work-width", signal.work_size[0] + "px");
        root.current.style.setProperty("--work-height", signal.work_size[1] + "px");
      }
      shown.current = false;
      setState("hidden");
      onEnter.current?.();
      await settle();
      if (seq.current !== signal.seq || !root.current) return;
      const box = root.current.getBoundingClientRect();
      try {
        const placement = await commands.surfaceReady(signal.seq, Math.ceil(box.width), Math.ceil(box.height));
        if (seq.current !== signal.seq) return;
        setOrigin(placement.origin);
        await frame();
        if (seq.current !== signal.seq) return;
        shown.current = true;
        setState("shown");
      } catch {
        // A newer update replaced this one.
      }
    } else {
      shown.current = false;
      setState("exiting");
      setTimeout(() => {
        if (seq.current === signal.seq) void commands.surfaceExited(signal.seq).catch(() => {});
      }, duration(reduced, 190));
    }
  });

  // Observe on entry as well: content can grow while the native show is in flight.
  useLayoutEffect(() => {
    const element = root.current;
    if (!element || state !== "shown") return;
    let pending = 0;
    let last = "";
    const observer = new ResizeObserver(() => {
      if (!shown.current) return;
      cancelAnimationFrame(pending);
      pending = requestAnimationFrame(() => {
        const box = element.getBoundingClientRect();
        const size = Math.ceil(box.width) + "x" + Math.ceil(box.height);
        if (size === last) return;
        last = size;
        void commands.surfaceResize(Math.ceil(box.width), Math.ceil(box.height)).catch(() => {});
      });
    });
    observer.observe(element);
    return () => { observer.disconnect(); cancelAnimationFrame(pending); };
  }, [root, state]);

  useEffect(() => { document.documentElement.dataset.surface = state; }, [state]);

  const style = { "--origin": origin } as CSSProperties;
  return { state, style, shown: state === "shown" };
}
