// Persist the content script only on the origins the user has granted.
async function syncSites() {
  const { origins = [] } = await chrome.permissions.getAll();
  const matches = origins.filter(origin => /^https?:\/\//.test(origin));
  const id = "clickiee-selection";
  const [existing] = await chrome.scripting.getRegisteredContentScripts({ ids: [id] });
  if (matches.length) {
    const script = { id, matches, allFrames: true, js: ["selection.js"], runAt: "document_idle" };
    if (existing) await chrome.scripting.updateContentScripts([script]);
    else await chrome.scripting.registerContentScripts([script]);
  } else if (existing) {
    await chrome.scripting.unregisterContentScripts({ ids: [id] });
  }
}
let syncing = Promise.resolve();
function changed() { syncing = syncing.catch(() => {}).then(syncSites); }
chrome.permissions.onAdded.addListener(changed);
chrome.permissions.onRemoved.addListener(changed);
chrome.runtime.onInstalled.addListener(changed);
chrome.runtime.onStartup.addListener(changed);

async function activePage(sender) {
  if (!sender.tab) throw Error("Open a web page to use Clickiee.");
  const [tab] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
  if (tab?.id !== sender.tab.id || tab.url !== sender.tab.url) throw Error("The active page changed.");
  const origins = [tab.url, sender.url].map(raw => {
    const url = new URL(raw);
    if (!["http:", "https:"].includes(url.protocol)) throw Error("Open a web page to use Clickiee.");
    return url.protocol + "//" + url.hostname + "/*";
  });
  if (!await chrome.permissions.contains({ origins: [...new Set(origins)] })) {
    throw Error("Enable Clickiee on this site first.");
  }
  return tab.url;
}

async function rewrite(message, sender) {
  if (typeof message.text !== "string" || new TextEncoder().encode(message.text).length > 16000) {
    throw Error("Select up to 16 KB in the active page.");
  }
  const page = await activePage(sender);
  try {
    return await chrome.runtime.sendNativeMessage("com.clickiee.selection", { page, url: sender.url, text: message.text });
  } catch {
    throw Error("The Clickiee browser helper is unavailable. Install the Windows build with browser support.");
  }
}
chrome.runtime.onMessage.addListener((message, sender, reply) => {
  if (message.type === "enabled") {
    activePage(sender).then(() => reply(true), () => reply(false));
    return true;
  }
  if (message.type !== "paraphrase") return;
  rewrite(message, sender).then(reply, error => reply({ error: error.message }));
  return true;
});
