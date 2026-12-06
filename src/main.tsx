// Every Clickiee window loads this page; `?view=` picks what it shows.
//   panel     typed requests and full reviews
//   peek      hover suggestions
//   card      the analysis card that follows the pointer
//   snap      one Snap Mode overlay per monitor (?monitor=<index>)
//   overlay   click-through calendar badges and notices
//   walk      one walkthrough highlight overlay per monitor (?monitor=<index>)
//   coach     the walkthrough's instruction card
//   settings  the Settings window
//   toggle    the floating cursor-mode button and its radial menu
//   status    the badge beside the pointer while the model works

import { createRoot } from "react-dom/client";
import { ViewBoundary } from "./components/ViewBoundary";
import { CardView } from "./views/CardView";
import { CoachView } from "./views/CoachView";
import { OverlayView } from "./views/OverlayView";
import { PanelView } from "./views/PanelView";
import { PeekView } from "./views/PeekView";
import { SettingsView } from "./views/SettingsView";
import { SnapView } from "./views/SnapView";
import { StatusView } from "./views/StatusView";
import { ToggleView } from "./views/ToggleView";
import { WalkView } from "./views/WalkView";
import "./styles/base.css";
import "./styles/panel.css";

const views = {
  panel: PanelView,
  peek: PeekView,
  card: CardView,
  snap: SnapView,
  overlay: OverlayView,
  settings: SettingsView,
  toggle: ToggleView,
  status: StatusView,
  walk: WalkView,
  coach: CoachView,
};

const requested = new URLSearchParams(location.search).get("view");
const view = requested && requested in views ? requested as keyof typeof views : "panel";
document.body.dataset.view = view;
const View = views[view];
createRoot(document.getElementById("root")!).render(<ViewBoundary><View /></ViewBoundary>);
