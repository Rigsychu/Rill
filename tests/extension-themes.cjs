"use strict";

const assert = require("node:assert/strict");
const test = require("node:test");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { createContext, runInContext } = require("node:vm");
const read = name => readFileSync(join(__dirname, "..", name), "utf8");
const load = (context, name) => runInContext(read("extension/" + name), context, { filename: name });
const tick = () => new Promise(resolve => setImmediate(resolve));

function fixture({ incognito = false } = {}) {
  const events = {}, requests = [], writes = [], icons = [], storage = {};
  const listener = event => ({ addListener: fn => events[event] = fn });
  const popup = "chrome-extension://rill/popup.html";
  const chrome = {
    extension: { inIncognitoContext: incognito },
    action: { setIcon: async ({ imageData }) => icons.push(Object.keys(imageData)) },
    storage: { local: {
      onChanged: listener("changed"),
      get: async () => storage,
      set: async values => {
        writes.push(values);
        Object.assign(storage, values);
      },
    } },
    windows: { onFocusChanged: listener("focus"), WINDOW_ID_NONE: -1 },
    runtime: {
      id:"rill", getURL: name => "chrome-extension://rill/" + name,
      onStartup: listener("startup"), onInstalled: listener("installed"), onMessage: listener("message"),
      sendNativeMessage: async (host, payload) => {
        requests.push({ host, ...payload });
        return { ok: true, appearance: { theme: "vice" } };
      },
    },
  };
  const context = createContext({
    chrome, setTimeout: fn => { events.timer = fn; }, clearTimeout: () => { delete events.timer; },
    fetch: async () => ({ ok: true, arrayBuffer: async () => new ArrayBuffer(64*64*4) }),
    OffscreenCanvas: class {
      getContext() { return { putImageData() {}, drawImage() {}, getImageData() { return {}; } }; }
    },
    ImageData: class {},
  });
  for (const file of ["themes.js", "appearance.js", "theme-sync.js"]) load(context, file);
  async function sync(theme, palette, sender = {}) {
    events.message({ type: "rill-appearance", appearance: { theme, palette } },
      { url: popup, id: "rill", ...sender });
    await tick();
  }
  return { context, requests, events, chrome, writes, storage, icons, sync };
}

test("popup snapshots project only palette colors and match desktop themes", async () => {
  const { context, storage, sync, icons } = fixture();
  const desktop = read("ui/app.css");
  for (const theme of context.RillThemes.themes.filter(t => t.palette)) {
    await sync(theme.id);
    const { light, colors } = storage.rillAppearance;
    assert.deepEqual(Object.keys(storage.rillAppearance).sort(), ["colors", "light"]);
    assert.equal(light, context.RillThemes.resolve(theme.id).light);
    for (const value of Object.values(colors)) assert.match(value, /^#[0-9a-f]{6}$/i);
    if (["dark", "light"].includes(theme.id)) {
      const block = desktop.split(theme.id === "dark" ? ":root {" : ":root.light {")[1].split("}")[0];
      const css = Object.fromEntries([...block.matchAll(/(--[\w-]+):(#\w+);/g)].map(([, k, v]) => [k, v]));
      for (const [key, value] of Object.entries(colors)) {
        if (key === "--hover") continue; // The desktop uses an alpha channel for this one.
        assert.equal(value, css[key] === "#fff" ? "#ffffff" : css[key], theme.id + " " + key);
      }
    } else {
      const expected = context.RillThemes.tokens(theme.palette);
      for (const [key, value] of Object.entries(colors)) assert.equal(value, expected[key]);
    }
  }
  assert.deepEqual(icons[0], ["16","20","24","32","40","48"]);
  const palette = { ...context.RillThemes.resolve("vice").palette, accent:"#04fad1" };
  await sync("custom", palette);
  assert.equal(storage.rillAppearance.colors["--button"], "#04fad1");
});

test("ignore foreign messages, invalid palettes, duplicate values and private windows", async () => {
  const { sync, storage, writes, icons, context } = fixture();
  await sync("paper", undefined, { id:"other" });
  await sync("paper", undefined, { url:"https://example.org" });
  await sync("paper", undefined, { tab:{ incognito:true } });
  await sync("bogus");
  await sync("custom", { ...context.RillThemes.resolve("paper").palette, text:"red;display:none" });
  assert.equal(writes.length, 0);
  await sync("paper");
  storage.rillAppearance.colors = Object.fromEntries(Object.entries(storage.rillAppearance.colors).reverse());
  await sync("paper");
  assert.equal(writes.length, 1);
  assert.equal(icons.length, 1);
  assert.deepEqual(Object.keys(fixture({ incognito:true }).events), []);
});

test("startup and focus check the installed version using the existing theme ping", async () => {
  const { context, chrome, events } = fixture();
  const versions = [];
  context.scheduleLocalUpdate = version => versions.push(version);
  chrome.runtime.sendNativeMessage = async () => ({ ok: true, version: "1.2.3" });
  events.startup();
  events.timer();
  await tick();
  events.focus(10);
  events.timer();
  await tick();
  assert.deepEqual(versions, ["1.2.3", "1.2.3"]);
});

test("focus refresh sends just a ping and a late reply cannot overwrite a popup change", async () => {
  const { events, requests, storage, chrome, sync } = fixture();
  events.focus(-1);
  assert.equal(events.timer, undefined);
  events.focus(100);
  events.timer();
  await tick();
  assert.deepEqual(requests, [{ host:"com.rill.downloads", action:"ping" }]);
  assert.equal(storage.rillAppearance.colors["--button"], "#ff4f93");
  let release;
  chrome.runtime.sendNativeMessage = () => new Promise(resolve => { release = resolve; });
  events.startup();
  events.timer();
  await sync("ember");
  release({ ok:true, appearance:{ theme:"dark" } });
  await tick();
  assert.equal(storage.rillAppearance.colors["--button"], "#ff7a1f");
  chrome.runtime.sendNativeMessage = async () => { throw new Error("Offline"); };
  events.installed();
  events.timer();
  await tick();
  assert.equal(storage.rillAppearance.colors["--button"], "#ff7a1f");
});

test("isolated controls share one stylesheet and reset inherited colors on invalidation", async () => {
  const { context, events, chrome, storage, sync } = fixture();
  await sync("ocean");
  context.document = { documentElement:{} };
  context.CSSStyleSheet = class { replaceSync(css) { this.css = css; } };
  let release;
  chrome.storage.local.get = () => new Promise(resolve => { release = resolve; });
  const first = { adoptedStyleSheets:[] }, second = { adoptedStyleSheets:[] };
  const attach = context.RillAppearance.attach;
  attach(first);
  attach(first);
  attach(second);
  assert.equal(first.adoptedStyleSheets.length, 1);
  const sheet = first.adoptedStyleSheets[0];
  assert.equal(second.adoptedStyleSheets[0], sheet);
  assert.match(sheet.css, /^:host > \*\{.*--button:initial/);
  events.changed({ rillAppearance: { newValue:storage.rillAppearance } });
  release({});
  await tick();
  assert.match(sheet.css, /--button:#1fe0cc/);
  const colors = { ...storage.rillAppearance.colors, "--button":"url(https://example.org)" };
  events.changed({ rillAppearance: { newValue:{ light:false, colors } } });
  assert.match(sheet.css, /--button:initial/);
  assert.doesNotMatch(sheet.css, /https|url\(/);
});
