"use strict";

// Run the real popup listeners against a local DOM and Chrome API fixture.
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const { runInNewContext } = require("node:vm");
const asset = name => readFileSync(join(__dirname, "../extension", name), "utf8");
const html = asset("popup.html");
const manifest = JSON.parse(asset("manifest.json"));
const code = ["routes.js", "delivery.js", "popup.js"].map(asset).join("\n");
const sites = ["www.youtube.com", "m.youtube.com", "youtube.com", "x.com", "twitter.com",
  "www.x.com", "www.twitter.com"].map(host => "https://" + host + "/*");
const all = ["https://*/*", "http://*/*"];
const turn = () => new Promise(resolve => setImmediate(resolve));
const command = { type: "rill-pages" };

async function popup({ enabled = false, scope = "sites", incognito = false, url = "https://x.com/home" } = {}) {
  const elements = {};
  const document = {
    body: {}, getElementById: id => elements[id], addEventListener() {},
  };
  document.activeElement = document.body;
  for (const [, tag, id] of html.matchAll(/(<[^>]*\bid="([^"]+)"[^>]*>)/g)) {
    elements[id] = {
      dataset: {}, value: "", disabled: /\bdisabled\b/.test(tag), checked: /\bchecked\b/.test(tag),
      addEventListener(name, listener) { this[name] = listener; },
      focus() { document.activeElement = this; },
      setAttribute(name, value) { this[name] = value; }, toggleAttribute() {}, removeAttribute() {}, replaceChildren() {}, querySelector() {},
    };
  }
  const { pageButtons: toggle, pageScope, "scope-sites": named, "scope-all": broad } = elements;
  function selected() {
    assert.notEqual(named["aria-pressed"], broad["aria-pressed"]);
    return broad["aria-pressed"] === "true" ? "all" : "sites";
  }
  const active = { id: 42, url, incognito };
  const session = {}, requests = [], messages = [], injections = [], native = [], copies = [];
  const chrome = {
    extension: { inIncognitoContext: incognito },
    runtime: {
      getManifest: () => manifest,
      async sendNativeMessage(host, data) {
        native.push(structuredClone(data));
        return { ok: true, media: true };
      },
      async sendMessage(data) {
        messages.push(structuredClone(data));
        return { ok: true, enabled: data.enabled ?? enabled, scope: data.scope ?? scope };
      },
    },
    storage: {
      local: { async get() { return {}; } },
      session: {
        async set(data) { Object.assign(session, data); },
        async remove(keys) { for (const key of keys) delete session[key]; },
      },
    },
    permissions: {
      async remove() { return true; },
      async request(data) { requests.push(structuredClone(data)); return true; },
    },
    tabs: { async query() { return [active]; } },
    scripting: { async executeScript(data) { injections.push(structuredClone(data)); } },
  };
  function change(control, value) {
    assert.equal(control.disabled, false);
    control.focus();
    if (control !== toggle) return control.click({ currentTarget: control });
    toggle.checked = value;
    return toggle.change({ currentTarget: toggle });
  }
  runInNewContext(code, {
    chrome, document, URL, crypto, setTimeout, clearTimeout, Option: function () {},
    navigator: { clipboard: { async writeText(value) { copies.push(value); } } },
  });
  await turn();
  return { toggle, pageScope, named, broad, selected, session, requests, messages, injections, native, copies, active, chrome, change,
    error: elements["setting-error"], hint: elements["pages-hint"] };
}

test("Download buttons has a separate scope picker and starts without a permission prompt", async () => {
  const label = html.match(/<label class="setting"[^>]*>[\s\S]*?<\/label>/)[0];
  assert.match(label, /Download buttons/);
  assert.match(label, /id="pageButtons"[^>]*role="switch"/);
  assert.doesNotMatch(label, /<select/);
  assert.match(html, /id="pages-hint">Videos and images in one click/);
  assert.match(html, /id="pageScope" role="group"/);
  assert.match(html, /id="scope-sites"[^>]*>YouTube and X<\/button>/);
  assert.match(html, /id="scope-all"[^>]*>All websites<\/button>/);
  const p = await popup();
  assert.deepEqual(p.messages, [command]);
  assert.equal(p.toggle.checked, false);
  assert.equal(p.selected(), "sites");
  assert.deepEqual(p.requests, []);
  assert.deepEqual(p.session, {});
  assert.deepEqual(p.injections, []);
});

test("switching on requests only seven named sites within the gesture and injects both scripts once", async () => {
  const p = await popup();
  const before = Date.now();
  const pending = p.change(p.toggle, true);
  assert.deepEqual(p.requests, [{ origins: sites }]);
  assert.equal(p.session.pageGrantScope, "sites");
  assert.ok(p.session.pageGrantUntil >= before + 120_000 && p.session.pageGrantUntil <= Date.now() + 120_000);
  assert.ok(p.toggle.disabled && p.named.disabled && p.broad.disabled);
  await pending;
  assert.deepEqual(p.session, {});
  assert.deepEqual(p.messages.at(-1), { ...command, enabled: true, scope: "sites" });
  assert.deepEqual(p.injections, [{ target: { tabId: 42 }, files: ["appearance.js", "page-media.js", "hover.js"] }]);
  assert.ok(p.toggle.checked);
  await p.change(p.toggle, false);
  assert.deepEqual(p.messages.at(-1), { ...command, enabled: false, scope: "sites" });
  assert.equal(p.toggle.checked, false);
  assert.equal(p.requests.length, 1);
  assert.equal(p.injections.length, 1);
  assert.deepEqual(p.native, [{ action: "ping" }]);
  assert.deepEqual(p.copies, []);
});

test("choosing All while off waits for opt-in, then narrowing explicitly requests the named grants", async () => {
  const p = await popup({ url: "http://example.test/images" });
  await p.change(p.broad);
  assert.deepEqual(p.requests, []);
  assert.deepEqual(p.messages, [command]);
  const enabling = p.change(p.toggle, true);
  assert.deepEqual(p.requests, [{ origins: all }]);
  assert.equal(p.session.pageGrantScope, "all");
  await enabling;
  assert.deepEqual(p.messages.at(-1), { ...command, enabled: true, scope: "all" });
  assert.deepEqual(p.injections, [{ target: { tabId: 42 }, files: ["appearance.js", "hover.js"] }]);
  p.active.url = "https://www.youtube.com/watch?v=abcdefghijk";
  await p.change(p.named);
  assert.deepEqual(p.requests.at(-1), { origins: sites });
  assert.deepEqual(p.injections.at(-1), { target: { tabId: 42 }, files: ["appearance.js", "page-media.js", "hover.js"] });
  assert.equal(p.selected(), "sites");
  assert.deepEqual(p.session, {});
});

test("declined or failed upgrades keep the last confirmed setting and clear both grant markers", async () => {
  const p = await popup({ enabled: true });
  for (const request of [async () => false, async () => { throw new Error("prompt failed"); }]) {
    p.chrome.permissions.request = request;
    await p.change(p.broad);
    assert.deepEqual(p.messages, [command]);
    assert.deepEqual(p.injections, []);
    assert.deepEqual(p.session, {});
    assert.ok(p.toggle.checked && !p.toggle.disabled && !p.named.disabled && !p.broad.disabled);
    assert.equal(p.selected(), "sites");
    assert.ok(p.error.textContent);
  }
  p.chrome.permissions.request = async () => true;
  p.chrome.runtime.sendMessage = async () => ({ ok: false });
  await p.change(p.broad);
  assert.ok(p.toggle.checked);
  assert.equal(p.selected(), "sites");
  assert.deepEqual(p.session, {});
});

test("narrowing removes wildcard grants before requesting only named sites", async () => {
  const p = await popup({ enabled: true, scope: "all" });
  const log = [];
  p.chrome.permissions.remove = async ({origins}) => { log.push(["remove", ...origins]); return true; };
  p.chrome.permissions.request = async ({origins}) => { log.push(["request", ...origins]); return true; };
  await p.change(p.named);
  assert.deepEqual(log, [["remove", ...all], ["request", ...sites]]);
  assert.equal(p.selected(), "sites");
  assert.ok(p.toggle.checked);
  assert.deepEqual(p.session, {});
});

test("declining exact access after a downgrade re-reads the worker and allows a fresh gesture", async () => {
  const p = await popup({ enabled: true, scope: "all" });
  p.chrome.permissions.request = async () => false;
  let queries = 0;
  p.chrome.runtime.sendMessage = async (q) => {
    assert.deepEqual(structuredClone(q), command);
    queries++;
    return { ok: true, enabled: false, scope: "all" };
  };
  await p.change(p.named);
  assert.equal(queries, 1);
  assert.equal(p.selected(), "sites");
  assert.ok(!p.toggle.checked && !p.toggle.disabled);
  assert.match(p.error.textContent, /access removed/);
  assert.deepEqual(p.session, {});
});

test("a rejected prompt cannot leave a late session write behind", async () => {
  const p = await popup();
  const write = p.chrome.storage.session.set;
  p.chrome.storage.session.set = async data => { await turn(); await write(data); };
  p.chrome.permissions.request = async () => { throw new Error("prompt unavailable"); };
  await p.change(p.toggle, true);
  await turn();
  assert.deepEqual(p.session, {});
  assert.deepEqual(p.messages, [command]);
  assert.ok(!p.toggle.checked && !p.toggle.disabled && !p.named.disabled && !p.broad.disabled);
});

test("a live popup still sends an approved grant to the worker when its session backup fails", async () => {
  const p = await popup();
  p.chrome.storage.session.set = async () => { throw new Error("session write failed"); };
  await p.change(p.toggle, true);
  assert.deepEqual(p.requests, [{ origins: sites }]);
  assert.deepEqual(p.messages.at(-1), { ...command, enabled: true, scope: "sites" });
  assert.ok(p.toggle.checked && !p.toggle.disabled);
  assert.deepEqual(p.session, {});
});

test("a failed update reflects the worker's confirmed state after revocation", async () => {
  const p = await popup({ enabled: true, scope: "all" });
  p.chrome.runtime.sendMessage = async () => ({ ok: false, enabled: false, scope: "sites" });
  await p.change(p.named);
  assert.ok(!p.toggle.checked && !p.toggle.disabled && !p.named.disabled && !p.broad.disabled);
  assert.equal(p.selected(), "sites");
  assert.deepEqual(p.injections, []);
  assert.deepEqual(p.session, {});
  assert.ok(p.error.textContent);
});

test("a saved All choice is read without a new grant and named HTTPS pages still get both scripts", async () => {
  const p = await popup({ enabled: true, scope: "all" });
  assert.equal(p.selected(), "all");
  assert.ok(p.toggle.checked);
  assert.deepEqual(p.requests, []);
  assert.deepEqual(p.injections, []);
  await p.change(p.named);
  await p.change(p.broad);
  assert.deepEqual(p.requests, [{ origins: sites }, { origins: all }]);
  assert.deepEqual(p.injections.at(-1).files, ["appearance.js", "page-media.js", "hover.js"]);
  assert.deepEqual(p.session, {});
});

test("immediate injection respects the chosen scope, top frame and public web tabs", async () => {
  const p = await popup({ url: "https://x.com.example.test/" });
  await p.change(p.toggle, true);
  assert.deepEqual(p.injections, []);
  await p.change(p.broad);
  assert.deepEqual(p.injections, [{ target: { tabId: 42 }, files: ["appearance.js", "hover.js"] }]);
  for (const url of ["chrome://settings", "file:///test", "blob:https://x.com/local", "https://user@x.com/"]) {
    const other = await popup({ url, enabled: true });
    await other.change(other.broad);
    assert.deepEqual(other.injections, []);
  }
  const other = await popup({ enabled: true });
  other.active.incognito = true;
  await other.change(other.broad);
  assert.deepEqual(other.injections, []);
  const privatePopup = await popup({ incognito: true });
  assert.ok(privatePopup.toggle.disabled && privatePopup.pageScope.hidden);
  assert.match(privatePopup.hint.textContent, /private windows/);
  assert.deepEqual(privatePopup.messages, []);
});

test("an active tab becoming unavailable does not undo a confirmed setting", async () => {
  const p = await popup();
  p.chrome.scripting.executeScript = async () => { throw new Error("tab closed"); };
  await p.change(p.toggle, true);
  assert.ok(p.toggle.checked && !p.toggle.disabled);
  assert.match(p.error.textContent, /Refresh/);
  assert.deepEqual(p.session, {});
});

test("one direct click upgrades an enabled named selection before user activation can expire", async () => {
  const p = await popup({ enabled: true, scope: "sites" });
  assert.equal(p.broad.change, undefined);
  const pending = p.change(p.broad);
  assert.deepEqual(p.requests, [{ origins: all }]);
  assert.equal(p.session.pageGrantScope, "all");
  assert.ok(p.broad.disabled && p.named.disabled);
  await pending;
  assert.equal(p.selected(), "all");
  assert.ok(p.toggle.checked);
  assert.deepEqual(p.messages.at(-1), { ...command, enabled: true, scope: "all" });
  await p.change(p.broad);
  assert.equal(p.requests.length, 1);
  assert.deepEqual(p.session, {});
});

test("a blocked permission request offers a direct retry without losing the working setting", async () => {
  const p = await popup({ enabled: true });
  const request = p.chrome.permissions.request;
  p.chrome.permissions.request = async () => { throw new Error("This function must be called during a user gesture"); };
  await p.change(p.broad);
  assert.equal(p.selected(), "sites");
  assert.match(p.error.textContent, /Click All websites/);
  assert.ok(p.toggle.checked);
  p.chrome.permissions.request = request;
  await p.change(p.broad);
  assert.equal(p.selected(), "all");
  assert.equal(p.error.textContent, "");
});
