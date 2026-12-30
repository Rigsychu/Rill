"use strict";

const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const { createContext, runInContext, runInNewContext } = require("node:vm");

const asset = (name) => readFileSync(join(__dirname, "../extension", name), "utf8");
const id = "rill-test";
const base = "chrome-extension://" + id + "/";
const hash = "0123456789abcdefABCD".repeat(2);
const prefix = "magnet:?xt=urn:btih:";
const v2 = "xt=urn:btmh:1220" + "1".repeat(64);
const magnet = prefix + hash + "&dn=Test+file&tr=https%3A%2F%2Ftracker.example%2Fprivate%3Fa%3Db%252B" +
  "&tr=udp%3A%2F%2Fother.example%3A1234";
const regular = { incognito: false };
const link = (linkUrl) => ({ menuItemId: "link", linkUrl });
const add = (url) => ({ host: "com.rill.downloads", message: { action: "add", url } });

// Load the worker and its real imports. All browser I/O, clocks and native replies are local stubs.
function worker(native = () => ({ ok: true })) {
  const menus = {}, sent = [], windows = [], timers = new Set(), logs = [];
  function event() {
    const listeners = [];
    return {
      addListener(fn) { listeners.push(fn); },
      emit(...args) { return Promise.all(listeners.map((fn) => fn(...args))); },
    };
  }
  const chrome = {
    extension: { inIncognitoContext: false },
    runtime: {
      id, getURL: (name) => base + name, getManifest: () => JSON.parse(asset("manifest.json")),
      onMessage: event(), onInstalled: event(), onStartup: event(),
      sendNativeMessage(host, message) {
        sent.push(structuredClone({ host, message }));
        return native();
      },
    },
    contextMenus: {
      onClicked: event(), removeAll(done) { done(); }, update() {},
      create(item, done) { menus[item.id] = structuredClone(item); done?.(); },
    },
    windows: { async create(options) { windows.push(structuredClone(options)); } },
    storage: {
      local: { async get() { return {}; }, async set() {} },
      session: { async get() { return {}; } }, onChanged: event(),
    },
    downloads: { onCreated: event(), onChanged: event() },
    permissions: { onAdded: event(), onRemoved: event() },
    scripting: { async getRegisteredContentScripts() { return []; } },
  };
  const ctx = createContext({
    chrome, URL, TextEncoder, crypto: { randomUUID: () => "ticket-" + windows.length },
    console: { warn(...args) { logs.push(args); } },
    importScripts(...names) {
      for (const filename of names) runInContext(asset(filename), ctx, { filename });
    },
    setTimeout(fn, ms) { const timer = { fn, ms }; timers.add(timer); return timer; },
    clearTimeout(timer) { timers.delete(timer); },
  });
  runInContext(asset("worker.js"), ctx, { filename: "worker.js" });
  async function request(message, sender) {
    let result;
    await chrome.runtime.onMessage.emit(message, sender, (value) => { result = structuredClone(value); });
    return result;
  }
  return {
    ctx, chrome, menus, sent, windows, timers, logs, request, click: chrome.contextMenus.onClicked.emit,
    read(index = 0) {
      const { url } = windows[index];
      return request({ ticket: new URL(url).hash.slice(1) }, { id, url });
    },
    expire(ms) {
      const timer = [...timers].find((entry) => entry.ms === ms);
      assert.ok(timer);
      timers.delete(timer);
      timer.fn();
    },
  };
}

test("a pending menu handoff delays a local extension reload until the reply arrives", async () => {
  let finish, reloads = 0;
  const w = worker(() => new Promise(resolve => { finish = resolve; }));
  const next = { ...w.chrome.runtime.getManifest(), version: "12.0.1" };
  w.ctx.fetch = async () => ({ ok: true, json: async () => next });
  w.ctx.self = { clients: { matchAll: async () => [] } };
  w.chrome.runtime.reload = () => reloads++;
  const handoff = w.click(link(magnet), regular);
  const msg = { type: "rill-local-update", desktop: next.version };
  await w.request(msg, { id, url: "https://example.org/" });
  assert.equal([...w.timers].some(t => t.ms === 1000), false);
  await w.request(msg, { id, url: base + "popup.html" });
  w.expire(1000);
  await new Promise(setImmediate);
  assert.equal(reloads, 0);
  finish({ ok: true });
  await handoff;
  w.expire(2000);
  await new Promise(setImmediate);
  assert.equal(reloads, 1);
});

test("only newer, matching local packages qualify for automatic reload", async () => {
  const w = worker();
  const original = { ...w.chrome.runtime.getManifest(), version: "1.9.2" };
  const installed = { ...original, version: "1.10.0" };
  w.chrome.runtime.getManifest = () => original;
  w.ctx.fetch = async (url, opts) => {
    assert.equal(url, base + "manifest.json");
    assert.equal(opts.cache, "no-store");
    return { ok: true, json: async () => installed };
  };
  assert.equal(await w.ctx.hasLocalUpdate("1.10.0"), true);
  assert.equal(await w.ctx.hasLocalUpdate("1.10.1"), false);
  for (const version of ["1.9.2", "1.9.1", "1.9", "1.65536.0", "1.10.x", "1.10.0.1.2"]) {
    installed.version = version;
    assert.equal(await w.ctx.hasLocalUpdate(version), false);
  }
  installed.version = "1.10.0";
  installed.key = "different";
  assert.equal(await w.ctx.hasLocalUpdate(installed.version), false);
  installed.key = original.key;
  w.chrome.extension.inIncognitoContext = true;
  assert.equal(await w.ctx.hasLocalUpdate(installed.version), false);
  w.chrome.extension.inIncognitoContext = false;
  original.update_url = "https://example.org/updates";
  assert.equal(await w.ctx.hasLocalUpdate(installed.version), false);
});

async function handoff(data) {
  const elements = {}, opened = [], copied = [];
  for (const [, tag, name] of asset("handoff.html").matchAll(/(<[^>]*\bid="([^"]+)"[^>]*>)/g)) {
    elements[name] = {
      value: "", hidden: /\bhidden\b/.test(tag),
      addEventListener(event, listener) { this[event] = listener; },
    };
  }
  await runInNewContext(asset("handoff.js"), {
    chrome: { runtime: { async sendMessage() { return data; } } },
    location: { hash: "#ticket", assign(url) { opened.push(url); } },
    navigator: { clipboard: { async writeText(url) { copied.push(url); } } },
    document: { getElementById: (name) => elements[name], addEventListener() {} },
  });
  return { ...elements, opened, copied };
}

test("only link targets lose the HTTP(S) filter, without automatic handoff", async () => {
  const w = worker();
  await w.chrome.runtime.onInstalled.emit();
  assert.deepEqual(Object.keys(w.menus).sort(), ["audio", "image", "keep-next", "link", "page", "selection", "video"]);
  assert.deepEqual(w.menus.link, { id: "link", title: "Download link with Rill", contexts: ["link"] });
  assert.deepEqual(w.menus.selection, { id: "selection", title: "Send selected links to Rill",
    contexts: ["selection"], documentUrlPatterns: ["http://*/*", "https://*/*"] });
  for (const type of ["image", "audio", "video"]) {
    assert.deepEqual(w.menus[type].targetUrlPatterns, ["http://*/*", "https://*/*"]);
  }
  assert.ok(w.menus.page.documentUrlPatterns.includes("*://www.youtube.com/watch*"));
  const item = { id: 1, state: "in_progress", paused: false, danger: "safe", incognito: false, url: magnet };
  await w.chrome.downloads.onCreated.emit(item);
  const sender = { id, url: "https://example.org/", frameId: 0, tab: regular };
  for (const type of ["rill-file", "rill-media"]) {
    const result = await w.request({ type, action: "add", kind: "image", url: magnet }, sender);
    assert.equal(result.ok, false);
  }
  assert.deepEqual(w.sent, []);
  assert.deepEqual(w.windows, []);
});

const pageUrl = "https://example.test/index.html";
const tab = { id: 17, incognito: false, url: pageUrl };
const selection = { menuItemId: "selection", pageUrl };
const signed = "https://files.example.test/asset?token=x%2By+b&part=1&part=2";
const review = (urls, counts = {}) => ({ host: "com.rill.downloads", message: {
  action: "review_links", urls, ...counts,
} });

test("only the clicked frame is asked for candidates and one native review opens", async () => {
  const w = worker();
  const page = "https://example.test/frame";
  const calls = [];
  w.chrome.scripting.executeScript = async ({ target, world, func, args }) => {
    calls.push(structuredClone({ target, world, name: func.name, args }));
    return [{ frameId: 4, result: { urls: [signed, signed + "#second", "ftp://files.test/a", page], unsupported: 1 } }];
  };
  await w.click({ ...selection, frameUrl: page, frameId: 4, linkUrl: "https://ignored.test/" }, tab);
  assert.deepEqual(calls, [{ target: { tabId: 17, frameIds: [4] }, world: "ISOLATED",
    name: "selectionCandidates", args: [page] }]);
  assert.deepEqual(w.sent, [review([signed, page], { duplicates: 1, unsupported: 2 })]);
  assert.deepEqual(w.windows, []);
  assert.equal(w.timers.size, 0);
});

test("selected editable text keeps URL order and signed parameters, never unrelated form text", async () => {
  const w = worker();
  const selected = "Read (" + signed + ").\nhttp://bad@host.test/ ftp://example.test/a https://files.test/b?sig=abc!";
  await w.click({ ...selection, editable: true, selectionText: selected }, tab);
  assert.deepEqual(w.sent, [review([signed, "https://files.test/b?sig=abc!"], { unsupported: 2 })]);
  assert.deepEqual(w.windows, []);
});

test("empty, unavailable and private selections show fixed notices without disclosing addresses", async () => {
  for (const [fields, source, expected] of [
    [{ editable: true, selectionText: "only words" }, tab, "selectionEmpty"],
    [{ editable: true, selectionText: "magnet:?xt=urn:btih:a" }, tab, "selectionEmpty"],
    [{}, tab, "selectionUnavailable"],
    [{ frameId: 3 }, tab, "selectionUnavailable"],
    [{}, { ...tab, incognito: true }, "selectionPrivate"],
  ]) {
    const w = worker();
    w.chrome.scripting.executeScript = async () => [{ frameId: 2, result: { urls: [signed] } }];
    await w.click({ ...selection, ...fields }, source);
    const data = await w.read();
    assert.deepEqual(data, { notice: expected });
    const popup = await handoff(data);
    assert.ok(popup.detail.textContent.length > 20);
    assert.equal(popup.options.hidden, true);
    assert.deepEqual(w.sent, []);
    assert.deepEqual(w.logs, []);
  }
});

test("selection limits count UTF-8 serialized bytes and reject the entire oversized request", async () => {
  const w = worker();
  const group = Array.from({ length: 1000 }, (_, i) => "https://files.test/" + i);
  const click = urls => w.click({ ...selection, editable: true, selectionText: urls.join(" ") }, tab);
  await click(group);
  assert.deepEqual(w.sent, [review(group)]);
  await click([...group, signed]);
  await click([signed, "https://example.test/" + "a".repeat(16384)]);
  await click([signed, "https://example.test/" + "ó".repeat(8192)]);
  await click(group.map(url => url + "?signed=" + "x".repeat(125)));
  assert.deepEqual(w.sent, [review(group)]);
  assert.equal(w.windows.length, 4);
  for (let i = 0; i < 4; i++) assert.deepEqual(await w.read(i), { notice: "selectionLarge" });
});

test("a lost batch confirmation is never retried or exposed to a fallback URL", async () => {
  const w = worker(() => new Promise(() => {}));
  const task = w.click({ ...selection, editable: true, selectionText: signed }, tab);
  w.expire(15_000);
  await task;
  assert.deepEqual(w.sent, [review([signed])]);
  const data = await w.read();
  assert.deepEqual(data, { notice: "selectionFailed" });
  assert.deepEqual(w.logs, []);
  assert.equal((await handoff(data)).options.hidden, true);
});

test("v1 magnets use exactly one native Add, preserving encoded fields and multiple trackers", async () => {
  const w = worker();
  const links = [
    magnet, prefix + "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567",
    "MAGNET:?dn=Example%20name&xt=URN%3Abtih%3A" + hash,
    prefix + "abcdefghijklmnopqrstuvwxyz234567",
    "magnet:?" + v2 + "&xt=urn:btih:" + hash + "&tr=http://tracker.example/announce",
  ];
  for (const url of links) await w.click(link(url), regular);
  assert.deepEqual(w.sent, links.map(add));
  assert.deepEqual(w.windows, []);
  assert.equal(w.timers.size, 0);
});

test("only a link click with a known non-incognito tab can add a magnet", async () => {
  const w = worker();
  for (const tab of [undefined, null, {}, { incognito: true }, { incognito: 0 }]) {
    await w.click(link(magnet), tab);
  }
  w.chrome.extension.inIncognitoContext = true;
  await w.click(link(magnet), regular);
  w.chrome.extension.inIncognitoContext = false;
  for (const menuItemId of ["image", "video", "audio", "page", "unrelated"]) {
    await w.click({ menuItemId, mediaType: menuItemId, srcUrl: magnet, linkUrl: magnet, pageUrl: magnet }, regular);
  }
  await w.click({ menuItemId: "link", srcUrl: magnet }, regular);
  assert.deepEqual(w.sent, []);
  assert.deepEqual(w.windows, []);
});

test("unsupported links, malformed topics, ambiguous hashes and control characters stay private", async () => {
  const w = worker();
  const invalid = [
    "mailto:someone@example.org", "javascript:void(0)", "file:///a", "data:,text",
    "magnet://?xt=urn:btih:" + hash, "magnet:foo?xt=urn:btih:" + hash, " " + magnet,
    "magnet:?dn=xt=urn:btih:" + hash, "magnet:?" + v2,
    prefix + hash.slice(1), prefix + hash + "0", prefix + "g".repeat(40),
    prefix + "a".repeat(31) + "1", prefix + "a".repeat(33),
    magnet + "&xt=urn:btih:" + hash, magnet + "&XT=wrong", magnet + "&unknown",
    magnet + "&xt=urn:btih:" + "0".repeat(40),
    magnet + "#fragment", magnet + "&dn=two words", magnet + "&dn=\\", magnet + "&dn=%fe",
    magnet + "&dn=%", magnet + "&tr=%0g", magnet + "&tr=%0A", magnet + "&tr=%c2%85",
    magnet + "&dn=\n", magnet + "\u007f", magnet + "&dn=\u009f", magnet + "&a%00b=value",
    "https://user@example.org/", "https://@example.org/", "https:///example.org/",
    "http://bad host/", "https://example.org\\other/", "http://host:99999/", "http://exa\nmple.com/",
  ];
  for (const url of invalid) {
    await w.click(link(url), regular);
    assert.deepEqual(await w.read(w.windows.length - 1), { notice: "unsupported" });
  }
  assert.deepEqual(w.sent, []);
  assert.deepEqual(w.logs, []);
  assert.equal(w.windows.length, invalid.length);
  const popup = await handoff({ notice: "unsupported" });
  assert.match(popup.detail.textContent, /BitTorrent v1/);
  assert.equal(popup.options.hidden, true);
});

test("unsafe tracker addresses are rejected without forwarding or displaying them", async () => {
  const w = worker();
  for (const tracker of [
    "file:///local", "http:///missing", "http://@tracker.example/", "https://user:pass@tracker.example/",
    "https://tracker.example\\path", "https://tracker.example/#fragment", "https://bad host/",
    "udp://tracker.example", "udp://tracker.example:0", "udp://tracker.example:99999",
    "https://tracker.example/" + "a".repeat(4096),
  ]) {
    await w.click(link(prefix + hash + "&tr=" + encodeURIComponent(tracker)), regular);
    assert.deepEqual(await w.read(w.windows.length - 1), { notice: "unsupported" });
  }
  assert.deepEqual(w.sent, []);
  assert.deepEqual(w.logs, []);
});

test("the 16 KiB boundary counts UTF-8 bytes", async () => {
  const w = worker();
  const begin = prefix + hash + "&dn=";
  const full = begin + "a".repeat(16 * 1024 - begin.length - 2) + "é";
  assert.equal(Buffer.byteLength(full), 16 * 1024);
  await w.click(link(full), regular);
  await w.click(link(full + "x"), regular);
  await w.click(link(begin + "a".repeat(16 * 1024)), regular);
  assert.deepEqual(w.sent, [add(full)]);
  assert.equal(w.windows.length, 2);
});

test("native rejection, missing host and timeout never retry or expose a magnet or host error", async () => {
  for (const stage of ["rejected", "missing", "disconnected", "timeout"]) {
    const w = worker(() => {
      if (stage === "timeout") return new Promise(() => {});
      if (stage === "missing") throw new Error(magnet);
      if (stage === "disconnected") return Promise.reject(new Error(magnet));
      return { ok: false, error: "Private tracker " + magnet };
    });
    const task = w.click(link(magnet), regular);
    if (stage === "timeout") w.expire(15_000);
    await task;
    assert.deepEqual(w.sent, [add(magnet)]);
    assert.deepEqual(w.logs, []);
    assert.equal(w.windows.length, 1);
    assert.equal(w.windows[0].url, base + "handoff.html#ticket-0");
    const data = await w.read();
    assert.deepEqual(data, { notice: "magnet" });
    assert.equal(await w.read(), null);
    const popup = await handoff(data);
    assert.match(popup.detail.textContent, /Add window/);
    assert.equal(popup.address.value, "");
    assert.equal(popup.options.hidden, true);
    assert.equal(popup.open.click, undefined);
    assert.equal(popup.copy.click, undefined);
    assert.deepEqual(popup.opened, []);
    assert.deepEqual(popup.copied, []);
  }
  const stale = await handoff({ url: magnet, error: magnet });
  assert.equal(stale.options.hidden, true);
  assert.equal(stale.open.click, undefined);
});

test("failure to open the popup drops the ticket and logs only a generic message", async () => {
  const w = worker(() => ({ ok: false, error: magnet }));
  w.chrome.windows.create = async () => { throw new Error(magnet); };
  await w.click(link(magnet), regular);
  assert.deepEqual(w.logs, [["Rill could not open the link preview."]]);
  assert.deepEqual(w.sent, [add(magnet)]);
  assert.equal(await w.request({ ticket: "ticket-0" }, { id, url: base + "handoff.html" }), null);
});

test("linked media, signed links and supported page commands still select their own web address", async () => {
  const w = worker();
  const web = "https://cdn.example.org/video?sig=a%2Bb+c&part=1&part=2";
  const pageUrl = "https://x.com/user/status/123";
  const image = { ...link(magnet), mediaType: "image", srcUrl: web };
  await w.click(image, regular);
  await w.click({ ...image, menuItemId: "image" }, regular);
  await w.click(link(web), { incognito: true });
  for (const type of ["audio", "video"]) {
    await w.click({ menuItemId: type, mediaType: type, srcUrl: web, linkUrl: magnet }, regular);
  }
  await w.click({ menuItemId: "page", pageUrl }, regular);
  await w.click({ menuItemId: "page", pageUrl: web }, regular);
  await w.click({ menuItemId: "page", pageUrl: "https://x.com:8443/user/status/123" }, regular);
  assert.deepEqual(w.sent, [magnet, web, web, web, web, pageUrl].map(add));
  assert.deepEqual(w.windows, []);
});

test("the one-time web fallback still offers the original address for Open Rill and Copy link", async () => {
  const w = worker(() => ({ ok: false, error: "  Try again  " }));
  const url = "http://cdn.example.org/?sig=a%2Bb+c&part=1&part=2";
  await w.click(link(url), regular);
  const wrongSender = { id, url: base + "popup.html" };
  assert.equal(await w.request({ ticket: "ticket-0" }, wrongSender), undefined);
  const popup = await handoff(await w.read());
  assert.equal(popup.address.value, url);
  assert.equal(popup.detail.textContent, "Try again");
  assert.equal(popup.options.hidden, false);
  popup.open.click();
  await popup.copy.click();
  assert.deepEqual(popup.opened, ["rill://add?url=" + encodeURIComponent(url)]);
  assert.deepEqual(popup.copied, [url]);
  assert.equal(await w.read(), null);
});
