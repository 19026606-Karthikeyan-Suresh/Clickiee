// Every Clickiee window loads this page; `?view=` picks what it shows.
//   panel     typed requests and full reviews
//   peek      hover suggestions
//   card      the analysis card that follows the pointer
//   snap      one Snap Mode overlay per monitor (?monitor=<index>)
//   overlay   click-through guide steps, calendar badges and notices
//   settings  the Settings window
//   toggle    the floating cursor-mode button and its radial menu
//   status    the badge beside the pointer while the model works

import { createRoot } from "react-dom/client";
import { ViewBoundary } from "./components/ViewBoundary";
import { CardView } from "./views/CardView";
import { OverlayView } from "./views/OverlayView";
import { PanelView } from "./views/PanelView";
import { PeekView } from "./views/PeekView";
import { SettingsView } from "./views/SettingsView";
import { SnapView } from "./views/SnapView";
import { StatusView } from "./views/StatusView";
import { ToggleView } from "./views/ToggleView";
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
};

const requested = new URLSearchParams(location.search).get("view");
const view = requested && requested in views ? requested as keyof typeof views : "panel";
document.body.dataset.view = view;
const View = views[view];
createRoot(document.getElementById("root")!).render(<ViewBoundary><View /></ViewBoundary>);
