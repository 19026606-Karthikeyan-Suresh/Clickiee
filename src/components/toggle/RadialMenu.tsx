// The ring of six round buttons around the floating button. There is no
// close button: the center stays the paper plane itself, and the menu closes
// when the pointer leaves the ring (see useRadialMenu).
//
// Items: the scissors start Snap Mode (drag a region; it is captured, checked
// by the privacy guard, OCR-masked and handed to the model); four switches
// flip real settings; the last slot is a placeholder for a future switch.

import { Highlighter, Keyboard, MousePointerClick, Scissors, Sparkles, SquareDashedMousePointer, type LucideIcon } from "lucide-react";
import { useState, type CSSProperties } from "react";
import type { QuickSetting } from "../../ipc/types";
import type { Arrangement } from "./radialLayout";
import type { MenuState } from "./useRadialMenu";
import { useOpenHotkey } from "./useOpenHotkey";
import { useQuickSettings } from "./useQuickSettings";

type Item = {
  id: string;
  label: string;
  icon: LucideIcon;
  /** The item's fill, as an RGB triple for color-mix and glows. */
  color: string;
  /** `undefined` for actions; on/off for switches. */
  on?: boolean;
  pending?: boolean;
  run: () => void;
};

/** How many items the menu has; useRadialMenu lays out this many. */
export const MENU_ITEMS = 6;

export function RadialMenu({ state, arrangement, onSnip }: {
  state: MenuState; arrangement: Arrangement | null; onSnip: () => void;
}) {
  const quick = useQuickSettings();
  const hotkey = useOpenHotkey();
  const [placeholder, setPlaceholder] = useState(false);

  const setting = (key: QuickSetting) => ({
    on: quick.values?.[key] ?? false,
    pending: quick.pending === key || !quick.values,
    run: () => quick.toggle(key),
  });

  const items: Item[] = [
    { id: "snip", label: "Snip an area for Clickiee", icon: Scissors, color: "255 122 107", run: onSnip },
    { id: "peek", label: "Suggestions when resting on text", icon: MousePointerClick, color: "76 195 255", ...setting("peek_enabled") },
    { id: "highlight", label: "Suggestions for highlighted text", icon: Highlighter, color: "255 193 69", ...setting("highlight_peek") },
    { id: "double", label: "Double-click empty space to snip", icon: SquareDashedMousePointer, color: "169 139 255", ...setting("snap_on_double_click") },
    { id: "hotkey", label: "Alt+Shift+C opens the suggestion", icon: Keyboard, color: "47 212 181", on: hotkey.on, pending: hotkey.pending, run: hotkey.toggle },
    { id: "soon", label: "Coming soon", icon: Sparkles, color: "255 122 198", on: placeholder, run: () => setPlaceholder(on => !on) },
  ];

  if (!arrangement) return null;
  return <div className="radial" data-state={state} role="menu" aria-label="Clickiee quick menu">
    {items.map((item, i) => {
      const [x, y] = arrangement.points[i] ?? [0, 0];
      const Icon = item.icon;
      const toggle = item.on !== undefined;
      const style = { "--i": i, "--x": `${x}px`, "--y": `${y}px`, "--rgb": item.color } as CSSProperties;
      return <button key={item.id} type="button" className="radial-item" style={style}
        role={toggle ? "menuitemcheckbox" : "menuitem"} aria-checked={toggle ? item.on : undefined}
        aria-busy={item.pending} aria-label={item.label} title={toggle ? `${item.label}: ${item.on ? "on" : "off"}` : item.label}
        data-kind={toggle ? "switch" : "action"} data-on={item.on} data-pending={item.pending}
        tabIndex={state === "open" ? 0 : -1} onClick={item.run}>
        <Icon size={17} strokeWidth={2.2} aria-hidden="true" />
      </button>;
    })}
  </div>;
}
