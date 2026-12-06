// The walkthrough coach: Step i of n, the instruction, and the controls.
// Rust places this window beside the highlighted control and never lets it
// take focus (the app being guided must stay in front).

import { useRef, useState } from "react";
import { CoachCard } from "../components/coach/CoachCard";
import { commands } from "../ipc/commands";
import { useEvent } from "../ipc/events";
import type { CoachPayload } from "../ipc/types";
import { useSurface } from "../motion/useSurface";

export function CoachView() {
  const root = useRef<HTMLDivElement>(null);
  const surface = useSurface(root);
  const [coach, setCoach] = useState<CoachPayload | null>(null);
  useEvent("coach", setCoach, () => {
    void commands.currentCoach().then(current => { if (current) setCoach(current); }).catch(() => {});
  });
  return <div ref={root} className="frame">
    <div className="surface" data-state={surface.state} style={surface.style}>
      {coach && <CoachCard payload={coach} onCommand={command => void commands.walkControl(coach.walk, command).catch(() => {})} />}
    </div>
  </div>;
}
