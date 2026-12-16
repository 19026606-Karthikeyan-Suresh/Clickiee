const label = document.querySelector("#site");
const toggle = document.querySelector("#toggle");

async function init() {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  const url = new URL(tab.url);
  if (!["http:", "https:"].includes(url.protocol)) throw Error("Open a website to enable Clickiee.");
  const origin = url.protocol + "//" + url.hostname + "/*";
  const permission = { origins: [origin] };
  const enabled = await chrome.permissions.contains(permission);
  label.textContent = url.host;
  toggle.textContent = enabled ? "Disable on this site" : "Enable on this site";
  toggle.hidden = false;
  toggle.onclick = async () => {
    toggle.disabled = true;
    try {
      if (enabled) {
        const tabs = await chrome.tabs.query({ url: origin });
        await chrome.permissions.remove(permission);
        await Promise.allSettled(tabs.map(tab => chrome.tabs.sendMessage(tab.id, { type: "disable" })));
      } else if (await chrome.permissions.request(permission)) {
        await chrome.scripting.executeScript({ target: { tabId: tab.id }, files: ["selection.js"] });
      }
      window.close();
    } catch (error) {
      label.textContent = error.message;
      toggle.disabled = false;
    }
  };
}
init().catch(error => { label.textContent = error.message; });
