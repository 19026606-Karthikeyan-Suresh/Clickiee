import { useRef, useState } from "react";
import { PeekBubble } from "../components/peek/PeekBubble";
import { commands } from "../ipc/commands";
import { useEvent } from "../ipc/events";
import type { Peek } from "../ipc/types";
import { useSurface } from "../motion/useSurface";

export function PeekView() {
  const root = useRef<HTMLDivElement>(null);
  const surface = useSurface(root);
  const [peek, setPeek] = useState<Peek | null>(null);
  useEvent("peek", setPeek, () => {
    void commands.currentPeek().then(current => { if (current) setPeek(current); }).catch(() => {});
  });
  return <div ref={root} className="frame">
    <div className="surface" data-state={surface.state} style={surface.style}>
      {peek && <PeekBubble key={peek.id} peek={peek}
        onChoose={action => void commands.chooseOffer(peek.id, action).catch(() => {})}
        onCopy={() => void commands.useHighlight(peek.id).catch(() => {})} />}
    </div>
  </div>;
}
