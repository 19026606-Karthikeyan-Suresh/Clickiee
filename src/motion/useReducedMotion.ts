import { useEffect, useState } from "react";

const query = "(prefers-reduced-motion: reduce)";

/** True while the OS asks for reduced motion. */
export function useReducedMotion() {
  const [reduced, setReduced] = useState(() => matchMedia(query).matches);
  useEffect(() => {
    const media = matchMedia(query);
    const change = () => setReduced(media.matches);
    media.addEventListener("change", change);
    return () => media.removeEventListener("change", change);
  }, []);
  return reduced;
}

/** Milliseconds to wait for a CSS transition, honoring reduced motion. */
export function duration(reduced: boolean, ms: number) {
  return reduced ? 130 : ms;
}
