// If a view throws while rendering, its window would stay on screen but empty
// and invisible, catching clicks. Show a small card that can close it instead.

import { Component, type ReactNode } from "react";
import { commands } from "../ipc/commands";

export class ViewBoundary extends Component<{ children: ReactNode }, { failed: boolean }> {
  state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  componentDidCatch(error: unknown) {
    console.error("Clickiee view failed", error);
  }

  close = () => {
    void commands.interactionState()
      .then(snapshot => commands.dismiss(snapshot.session))
      .catch(() => {})
      .finally(() => this.setState({ failed: false }));
  };

  render() {
    if (!this.state.failed) return this.props.children;
    return <div className="frame">
      <div className="surface card view-failed" data-state="shown" role="alert">
        <p>Clickiee couldn&rsquo;t show this.</p>
        <button className="secondary" onClick={this.close}>Close</button>
        <span className="muted">or press <kbd>Esc</kbd></span>
      </div>
    </div>;
  }
}
