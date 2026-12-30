"use strict";

// Exercise the emitted scripts with Chrome API fixtures. No network, browser,
// installed extension, or previously packaged Store archive is involved.
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const vm = require("node:vm");
const build = require("../scripts/build-store.cjs");
const local = name => readFileSync(join(__dirname, "../extension", name), "utf8");
const turn = () => new Promise(resolve => setImmediate(resolve));
const youtube = "https://www.youtube.com/watch?v=abCD12_34-x";
const cdn = "https://rr1.example.googlevideo.com/videoplayback?key=1";
const blocked = [youtube, cdn, "https://youtu.be/abCD12_34-x", "https://M.YouTube.Com./shorts/abCD12_34-x",
  "https://www.youtube-nocookie.com/embed/abCD12_34-x", "https://i.ytimg.com/photo.jpg",
  "https://youtubeeducation.com/embed/abCD12_34-x"];
const x = "https://x.com/example/status/123";
const twitter = "https://twitter.com/example/status/456";
const clip = "https://cdn.example.test/movie.mp4";
const direct = "https://example.test/archive.zip";
const redirected = "https://cdn.example.test/archive.zip?token=abc%2Bxyz&part=1&part=2";
let store;
test.before(async () => {
  const output = await build();
  store = name => output[name] ?? local(name);
  const manifest = JSON.parse(store("manifest.json"));
  assert.equal(manifest.key, undefined);
  assert.ok(JSON.parse(local("manifest.json")).key);
  // The Store edition has no browser sign-in: no permission, switch or code.
  assert.equal(manifest.optional_permissions, undefined);
  assert.deepEqual(JSON.parse(local("manifest.json")).optional_permissions, ["cookies"]);
  for (const name of ["routes.js", "popup.js", "page-controls.js", "worker.js", "popup.html", "manifest.json"])
    assert.doesNotMatch(store(name), /cookies|youtubeSession|session-row/i, name);
  assert.match(store("routes.js"), /const RillSession = null;/);
  assert.deepEqual(manifest.optional_host_permissions, ["https://x.com/*", "https://twitter.com/*",
    "https://www.x.com/*", "https://www.twitter.com/*", "https://*/*", "http://*/*"]);
});

test("the Store listing and both privacy notices match the cross-platform extension", () => {
  const read = path => readFileSync(join(__dirname, "..", path), "utf8").replaceAll("\r\n", "\n");
  const listing = read("scripts/store/README.md");
  const page = read("scripts/store/privacy.html");
  const policy = read("docs/PRIVACY.md");
  const manifest = JSON.parse(store("manifest.json"));
  assert.ok(listing.includes(manifest.description));
  for (const platform of ["Windows", "Linux", "macOS"]) {
    assert.ok(listing.includes(platform) && policy.includes(platform), platform);
  }
  assert.ok(policy.includes(manifest.version));
  const markdown = policy.trim().replace(/^#+ /gm, "").replaceAll("**", "").replaceAll("`", "")
    .replace(/\[([^\]]+)\]\([^)]+\)/g, "$1").split(/\n+/);
  const html = Array.from(page.matchAll(/<(h[12]|p|small)>(.*?)<\/\1>/gs), m => m[2].replace(/<[^>]+>/g, ""));
  assert.deepEqual(html, markdown);
});

function event() {
  const listeners = [];
  return { addListener: fn => listeners.push(fn),
    emit: (...args) => Promise.all(listeners.map(fn => fn(...args))) };
}

function fixture(read) {
  const sent = [], menus = {}, scripts = [], injections = [];
  const runtime = {
    id: "fixture", getURL: file => "chrome-extension://fixture/" + file,
    getManifest: () => JSON.parse(read("manifest.json")),
    onInstalled: event(), onStartup: event(), onMessage: event(),
    async sendMessage() { return { ok: true, enabled: true, scope: "all" }; },
    async sendNativeMessage(host, body) {
      assert.equal(host, "com.rill.downloads");
      sent.push(structuredClone(body));
      return { ok: true, media: true };
    },
  };
  const chrome = {
    runtime, extension: { inIncognitoContext: false },
    storage: { onChanged: event(), session: { async get() { return {}; } },
      local: { async get() { return { pageButtons: true, pageScope: "all" }; }, async set() {} } },
    permissions: { onAdded: event(), onRemoved: event(), async contains() { return true; } },
    scripting: { async getRegisteredContentScripts() { return []; },
      async registerContentScripts(rows) { scripts.push(...structuredClone(rows)); },
      async executeScript(options) { injections.push(options); } },
    contextMenus: { onClicked: event(), removeAll(done) { done(); }, update() {},
      create(menu, done) { menus[menu.id] = structuredClone(menu); done?.(); } },
    downloads: { onCreated: event(), onChanged: event() },
  };
  const ctx = vm.createContext({ URL, TextEncoder, chrome, crypto, setTimeout, clearTimeout,
    importScripts: (...files) => files.forEach(file => vm.runInContext(read(file), ctx, { filename: file })) });
  return { ctx, chrome, sent, menus, scripts, injections };
}

async function popup(read, active) {
  const f = fixture(read);
  const nodes = {};
  for (const [, id] of read("popup.html").matchAll(/\bid="([^"]+)"/g)) nodes[id] = {
    dataset: {}, value: "", replaceChildren() {}, querySelector() {}, toggleAttribute() {}, focus() {},
    setAttribute(k, v) { this[k] = v; }, removeAttribute(k) { delete this[k]; },
    addEventListener(k, fn) { this[k] = fn; },
  };
  f.ctx.document = { body: {}, getElementById: id => nodes[id], addEventListener() {} };
  f.ctx.Option = function () {};
  f.chrome.tabs = { async query() { return [{ id: 1, url: active, incognito: false }]; } };
  f.ctx.importScripts("routes.js", "delivery.js", "popup.js");
  await turn();
  assert.equal(nodes.connection.dataset.state, "online");
  assert.deepEqual(f.sent.splice(0), [{ action: "ping" }]);
  return { ...f, nodes, async submit(value) {
    nodes.url.value = value;
    nodes.url.input();
    await nodes.download.submit({ preventDefault() {} });
  } };
}

test("Store popup rejects excluded tabs and pasted links while accepting X and ordinary files", async () => {
  const p = await popup(store, youtube);
  assert.ok(p.nodes.switch.hidden);
  await vm.runInContext('showPageButtons("all")', p.ctx);
  assert.deepEqual(p.injections, []);
  for (const url of blocked) {
    await p.submit(url);
    assert.match(p.nodes.feedback.textContent, /unsupported/i);
    assert.ok(p.nodes.media.hidden);
  }
  assert.deepEqual(p.sent, []);
  await p.submit(x);
  await p.submit(twitter);
  await p.submit(direct);
  assert.deepEqual(p.sent.map(({ action, url }) => [action, url]), [["media", x], ["media", twitter], ["add", direct]]);
});

test("Store captures check original, redirect, referrer and post-pause changes before handoff", async () => {
  const f = fixture(store);
  f.ctx.importScripts("worker.js");
  const d = f.chrome.downloads;
  let id = 0;
  async function capture(fields, afterPause = {}) {
    const actions = [];
    const item = { id: ++id, state: "in_progress", incognito: false, danger: "safe", paused: false,
      url: direct, finalUrl: redirected, totalBytes: 8388608, filename: "archive.zip", ...fields };
    d.search = async () => [{ ...item }];
    d.pause = async () => { actions.push("pause"); Object.assign(item, { paused: true }, afterPause); };
    d.resume = async () => actions.push("resume");
    d.cancel = async () => actions.push("cancel");
    await d.onCreated.emit({ ...item });
    return actions;
  }
  for (const url of blocked) {
    for (const key of ["url", "finalUrl", "referrer"]) assert.deepEqual(await capture({ [key]: url }), []);
  }
  assert.deepEqual(await capture({}, { finalUrl: cdn }), ["pause", "resume"]);
  assert.deepEqual(f.sent, []);
  assert.deepEqual(await capture({}), ["pause", "cancel"]);
  assert.deepEqual(f.sent, [{ action: "capture", url: redirected, original: direct, size: 8388608, name: "archive.zip" }]);
});

async function worker(read) {
  const f = fixture(read);
  f.ctx.importScripts("worker.js");
  await f.chrome.runtime.onInstalled.emit();
  await turn();
  return { ...f, click: (info, url = direct) => f.chrome.contextMenus.onClicked.emit(info, { url, incognito: false }),
    async page(url, message) {
      const sender = { id: "fixture", frameId: 0, url, origin: new URL(url).origin, tab: { url, incognito: false } };
      let result;
      await f.chrome.runtime.onMessage.emit(message, sender, reply => { result = reply; });
      await turn();
      return result.ok;
    } };
}
const link = linkUrl => ({ menuItemId: "link", linkUrl });
const media = url => ({ type: "rill-media", action: "media", url, quality: "best" });
const asset = url => ({ type: "rill-file", kind: "video", url });

test("Store menu and all-sites buttons check both the sender and the requested URL", async () => {
  const w = await worker(store);
  assert.ok(w.menus.page.documentUrlPatterns.includes("*://x.com/*/status/*"));
  assert.ok(w.menus.page.documentUrlPatterns.every(pattern => /(?:x|twitter)\.com\//.test(pattern)));
  const sites = w.scripts.find(row => row.id === "rill-page-media").matches;
  assert.deepEqual(sites, JSON.parse(store("manifest.json")).optional_host_permissions.slice(0, 4));
  const hover = w.scripts.find(row => row.id === "rill-hover");
  for (const host of ["youtube.com", "googlevideo.com"]) assert.ok(hover.excludeMatches.includes("*://*." + host + "/*"));
  for (const url of blocked) {
    await w.click(link(url));
    await w.click({ menuItemId: "video", mediaType: "video", srcUrl: url });
    await w.click({ ...link(direct), pageUrl: url });
    await w.click({ ...link(direct), frameUrl: url });
    await w.click(link(direct), url);
    assert.equal(await w.page(url, asset(clip)), false);
    assert.equal(await w.page(direct, asset(url)), false);
    assert.equal(await w.page(url, media(url)), false);
    const window = {};
    window.top = window;
    const ctx = vm.createContext({ window, chrome: w.chrome, URL, location: new URL(url), document: { baseURI: url } });
    for (const file of ["page-media.js", "hover.js"]) vm.runInContext(store(file), ctx, { filename: file });
    assert.ok(!ctx.__rillMedia && !ctx.__rillHover);
  }
  assert.deepEqual(w.sent, []);
  const magnet = "magnet:?xt=urn:btih:" + "01".repeat(20);
  for (const url of [direct, magnet]) await w.click(link(url));
  await w.click({ menuItemId: "page", pageUrl: x });
  assert.equal(await w.page(x, media(x)), true);
  assert.equal(await w.page(direct, asset(clip)), true);
  assert.deepEqual(w.sent.map(({ action, url }) => [action, url]),
    [["add", direct], ["add", magnet], ["add", x], ["media", x], ["asset", clip]]);
});

test("Store bulk selection excludes blocked senders before injection and blocked destinations before review", async () => {
  const w = await worker(store);
  const click = info => w.chrome.contextMenus.onClicked.emit(
    { menuItemId: "selection", pageUrl: direct, ...info }, { id: 42, url: direct, incognito: false });
  const notices = [];
  w.ctx.setTimeout = (fn, ms) => setTimeout(fn, ms).unref();
  w.chrome.windows = { async create(options) { notices.push(options.url); } };
  let injections = 0;
  w.chrome.scripting.executeScript = async () => {
    injections++;
    return [{ frameId: 0, result: { urls: [direct, ...blocked, x] } }];
  };
  await click({ pageUrl: youtube });
  await click({ frameUrl: cdn });
  assert.equal(injections, 0);
  assert.equal(notices.length, 2);
  assert.deepEqual(w.sent, []);
  await click({});
  assert.equal(injections, 1);
  assert.deepEqual(w.sent, [{ action: "review_links", urls: [direct, x], unsupported: blocked.length }]);
  await click({ editable: true, selectionText: blocked.join("\n") });
  assert.equal(notices.length, 3);
  assert.equal(w.sent.length, 1);
});

test("the unpacked extension retains its existing media routes and page menu", async () => {
  const p = await popup(local, youtube);
  assert.ok(!p.nodes.switch.hidden && !p.nodes.media.hidden);
  await p.submit(youtube);
  assert.equal(p.sent[0].action, "media");
  const w = await worker(local);
  assert.ok(w.menus.page.documentUrlPatterns.includes("*://www.youtube.com/watch*"));
  assert.equal(await w.page(youtube, media(youtube)), true);
  assert.equal(await w.page(direct, asset(cdn)), true);
});
