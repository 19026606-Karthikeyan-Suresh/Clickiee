import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const read = path => readFileSync(new URL("../" + path, import.meta.url), "utf8");
const host = JSON.parse(read("src-tauri/browser-host.json"));
const worker = read("browser-extension/worker.js");
const page = "https://example.test/article";
const frame = "https://editor.test/draft";

test("the packaged extension, native manifest and Clickiee agree on the extension ID", () => {
  const { key } = JSON.parse(read("browser-extension/manifest.json"));
  const id = createHash("sha256").update(Buffer.from(key, "base64")).digest("hex")
    .slice(0, 32).replace(/./g, digit => String.fromCharCode(97 + parseInt(digit, 16)));
  assert.deepEqual(host.allowed_origins, [`chrome-extension://${id}/`]);
  assert.ok(read("src-tauri/src/browser.rs").includes(host.allowed_origins[0]));
});

function request({ activeId = 1, granted = true } = {}) {
  const event = { addListener() {} };
  const tab = { id: 1, url: page };
  let handle;
  const chrome = {
    tabs: { query: async () => [{ ...tab, id: activeId }] },
    permissions: { onAdded: event, onRemoved: event, contains: async ({ origins }) => {
      assert.deepEqual(Array.from(origins), ["https://example.test/*", "https://editor.test/*"]);
      return granted;
    } },
    runtime: {
      onInstalled: event, onStartup: event, onMessage: { addListener(fn) { handle = fn; } },
      async sendNativeMessage(name, message) {
        assert.equal(name, host.name);
        assert.deepEqual({ ...message }, { page, url: frame, text: "Selected words" });
        return { text: "Rewritten words" };
      }
    }
  };
  vm.runInNewContext(worker, { chrome, URL, TextEncoder });
  return new Promise(resolve => handle({ type: "paraphrase", text: "Selected words" },
    { tab, frameId: 2, url: frame }, resolve));
}

test("forwards a selection in a permitted frame of the active tab", async () => {
  assert.equal((await request()).text, "Rewritten words");
});
test("declines selections from stale tabs and ungranted sites", async () => {
  assert.match((await request({ activeId: 2 })).error, /active page changed/);
  assert.match((await request({ granted: false })).error, /Enable Clickiee/);
});
