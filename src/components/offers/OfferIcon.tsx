import { CalendarPlus, Compass, Languages, ListChecks, MousePointerClick, PenLine, Sparkles, Workflow } from "lucide-react";
import type { ActionId } from "../../ipc/types";

const icons = {
  calendar: CalendarPlus,
  explain: Sparkles,
  summarize: ListChecks,
  rewrite: PenLine,
  translate: Languages,
  guide: Compass,
  agent: Workflow,
  press: MousePointerClick,
} satisfies Record<ActionId, unknown>;

export function OfferIcon({ action, size = 15 }: { action: ActionId; size?: number }) {
  const Icon = icons[action];
  return <Icon size={size} aria-hidden="true" />;
}
