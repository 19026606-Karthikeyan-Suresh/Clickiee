(() => {
  if (globalThis.clickieeSelection) return;
  const listeners = new AbortController();
  globalThis.clickieeSelection = listeners;
  const options = { capture: true, signal: listeners.signal };
  let surface, timer, revision = 0, showingResult = false;

  function dismiss() {
    revision++;
    clearTimeout(timer);
    surface?.remove();
    surface = undefined;
    showingResult = false;
  }

  function selection() {
    if (document.hidden || !document.hasFocus()) return;
    let field = document.activeElement;
    while (field?.shadowRoot?.activeElement) field = field.shadowRoot.activeElement;
    if (field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement) {
      if (field instanceof HTMLInputElement && !["text", "url", "tel", "search"].includes(field.type)) return;
      const start = field.selectionStart, end = field.selectionEnd;
      if (start == null || end == null || end <= start) return;
      const type = field.type;
      return {
        rect: field.getBoundingClientRect(),
        read: () => field.isConnected && field.type === type &&
          field.selectionStart === start && field.selectionEnd === end ? field.value.slice(start, end) : ""
      };
    }
    const range = document.getSelection();
    if (!range?.rangeCount || range.isCollapsed) return;
    return { rect: range.getRangeAt(0).getBoundingClientRect(), read: () => range.toString() };
  }

  async function render() {
    if (showingResult) return;
    dismiss();
    if (!selection()) return;
    const current = revision;
    const enabled = await chrome.runtime.sendMessage({ type: "enabled" }).catch(() => false);
    if (!enabled || current !== revision) return;
    const selected = selection();
    if (!selected) return;
    const host = document.createElement("div");
    surface = host;
    const root = host.attachShadow({ mode: "closed" });
    const styles = document.createElement("style");
    styles.textContent = ":host{all:initial!important;position:fixed!important;left:var(--clickiee-left)!important;top:var(--clickiee-top)!important;z-index:2147483647!important}section{font:14px/1.4 system-ui;color:#17251f;background:white;border:1px solid #738a7f;border-radius:8px;padding:5px;box-shadow:0 2px 10px #0003;max-width:min(320px,90vw);max-height:45vh;overflow:auto}button{font:inherit;color:inherit;cursor:pointer;background:#edf6ef;border:0;border-radius:4px;padding:5px 9px}p{white-space:pre-wrap;margin:6px;overflow-wrap:anywhere}";
    const box = document.createElement("section");
    const action = document.createElement("button");
    action.textContent = "Paraphrase";
    action.setAttribute("aria-label", "Paraphrase with Clickiee");
    box.append(action);
    root.append(styles, box);
    const { left, bottom } = selected.rect;
    host.style.setProperty("--clickiee-left", Math.max(0, Math.min(left, innerWidth - 120)) + "px", "important");
    host.style.setProperty("--clickiee-top", Math.max(0, Math.min(bottom + 4, innerHeight - 46)) + "px", "important");
    document.documentElement.append(host);
    action.onmousedown = event => event.preventDefault();
    action.onclick = async event => {
      if (!event.isTrusted) return;
      const text = selected.read();
      if (!text.trim()) { dismiss(); return; }
      showingResult = true;
      action.disabled = true;
      action.textContent = "Paraphrasing…";
      const answer = new TextEncoder().encode(text).length > 16000
        ? { error: "Select up to 16 KB of text." }
        : await chrome.runtime.sendMessage({ type: "paraphrase", text })
        .catch(() => ({ error: "Clickiee is unavailable. Reload the page and try again." }));
      if (host !== surface) return;
      host.style.setProperty("--clickiee-left", Math.max(0, Math.min(left, innerWidth - 340)) + "px", "important");
      host.style.setProperty("--clickiee-top", Math.max(0, Math.min(bottom + 4, innerHeight / 2)) + "px", "important");
      const result = document.createElement("p");
      result.setAttribute("role", "status");
      result.textContent = answer?.text || answer?.error || "Clickiee returned no text.";
      const close = document.createElement("button");
      close.textContent = "Close";
      close.onclick = dismiss;
      box.replaceChildren(result, close);
      if (answer?.text) {
        const copy = document.createElement("button");
        copy.textContent = "Copy";
        copy.onclick = async () => {
          try { await navigator.clipboard.writeText(answer.text); copy.textContent = "Copied"; }
          catch { copy.textContent = "Select the result to copy"; }
        };
        box.prepend(copy);
      }
    };
  }
  function schedule() {
    if (showingResult) return;
    clearTimeout(timer);
    timer = setTimeout(render, 160);
  }
  document.addEventListener("selectionchange", schedule, options);
  document.addEventListener("keyup", event => {
    if (event.key === "Escape") dismiss();
    else if (event.shiftKey) schedule();
  }, options);
  document.addEventListener("pointerdown", event => {
    if (event.target !== surface) dismiss();
  }, options);
  document.addEventListener("pointerup", event => { if (event.target !== surface) schedule(); }, options);
  window.addEventListener("blur", dismiss, { signal: listeners.signal });
  document.addEventListener("scroll", () => { if (!showingResult) dismiss(); }, options);
  function disable(message) {
    if (message.type !== "disable") return;
    dismiss();
    listeners.abort();
    chrome.runtime.onMessage.removeListener(disable);
    delete globalThis.clickieeSelection;
  }
  chrome.runtime.onMessage.addListener(disable);
})();
