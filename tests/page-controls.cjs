"use strict";

const assert = require("node:assert/strict");
const { createHash } = require("node:crypto");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const { Script } = require("node:vm");

const asset = (name) => readFileSync(join(__dirname, "../extension", name), "utf8");
const manifest = JSON.parse(asset("manifest.json"));
const worker = new Script(["routes.js", "delivery.js", "page-controls.js"].map(asset).join("\n"));
const sites = ["www.youtube.com", "m.youtube.com", "youtube.com", "x.com",
  "twitter.com", "www.x.com", "www.twitter.com"].map((host) => "https://" + host + "/*");
const all = ["https://*/*", "http://*/*"];
const popup = { id: "rill-test", url: "chrome-extension://rill-test/popup.html" };
const page = (url) => ({
  id: "rill-test", url, origin: new URL(url).origin, frameId: 0, tab: { incognito: false, url },
});
const x = page("https://x.com/home");
const other = page("https://gallery.example/photos");
const image = {
  type: "rill-file", kind: "image",
  url: "https://pbs.twimg.com/media/abcd?format=jpg&name=orig&sig=a%2Bb+c&part=1&part=2",
};
const video = { type: "rill-file", kind: "video", url: "http://cdn.example/media/567?key=1" };
const media = { type: "rill-media", action: "media", quality: "gif", url: "https://x.com/user/status/123/video/1" };
const state = (enabled = false, scope = "sites", ok = true) => ({ ok, enabled, scope });
const turn = () => new Promise((resolve) => setImmediate(resolve));

// Chromium uses host-pattern coverage both when checking permissions and when
// intersecting requested removals with active grants. Removing https://*/*
// can revoke exact HTTPS host grants even if the wildcard was never granted.
const covers = (patterns, origin) => patterns.has(origin) || patterns.has(origin.split("://")[0] + "://*/*");

function setup({ local = {}, scripts = [], required = [] } = {}) {
  const session = {}, events = {}, sent = [], removals = [], registrations = [], unregisters = [];
  const granted = new Set(required);
  const grant = (origins) => origins.forEach((origin) => granted.add(origin));
  const revoke = (origins) => origins.forEach((origin) => granted.delete(origin));
  const pending = (scope) => Object.assign(session, { pageGrantScope: scope, pageGrantUntil: Date.now() + 120_000 });
  const on = (name) => ({ addListener(fn) { events[name] = fn; } });
  const storage = (area) => ({
    async get(keys) {
      return Object.fromEntries([keys].flat().filter((k) => Object.hasOwn(area, k)).map((k) => [k, area[k]]));
    },
    async set(values) { Object.assign(area, values); },
    async remove(keys) { for (const key of [keys].flat()) delete area[key]; },
  });
  const chrome = {
    extension: { inIncognitoContext: false },
    runtime: {
      id: popup.id,
      getManifest: () => required.length ? { ...manifest, host_permissions: required } : manifest,
      getURL: (p) => "chrome-extension://rill-test/" + p,
      onMessage: on("message"), onInstalled: on("install"), onStartup: on("start"),
      async sendNativeMessage(host, message) {
        if (["media", "asset"].includes(message.action)) {
          assert.match(message.delivery, /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/);
          const { delivery, ...payload } = message;
          message = payload;
        }
        sent.push(structuredClone({ host, message }));
        return { ok: true };
      },
    },
    permissions: {
      onRemoved: on("removed"), onAdded: on("added"),
      async getAll() { return { origins: [...granted] }; },
      async contains({ origins }) {
        return origins.length > 0 && origins.every((origin) => covers(granted, origin));
      },
      async remove({ origins }) {
        removals.push([...origins]);
        if (origins.some((origin) => required.includes(origin))) throw new Error("Required permission");
        const patterns = new Set(origins);
        const changed = [...granted].filter((origin) => covers(patterns, origin) && !required.includes(origin));
        revoke(changed);
        if (changed.length) events.removed({ origins: changed });
        return true;
      },
    },
    storage: { session: storage(session), local: storage(local) },
    scripting: {
      async getRegisteredContentScripts({ ids }) {
        return structuredClone(scripts.filter((row) => ids.includes(row.id)));
      },
      async registerContentScripts(rows) {
        if (rows.some((row) => scripts.some((s) => s.id === row.id))) throw new Error("Duplicate ID");
        registrations.push(rows.map((row) => row.id).join(","));
        scripts.push(...structuredClone(rows));
      },
      async unregisterContentScripts({ ids }) {
        if (ids.some((id) => !scripts.some((row) => row.id === id))) throw new Error("Unknown ID");
        unregisters.push([...ids]);
        scripts = scripts.filter((row) => !ids.includes(row.id));
      },
    },
  };
  function Option(text, value) { this.value = value; this.label = text; }
  const ctx = { chrome, URL, Option, crypto, setTimeout, clearTimeout };
  worker.runInNewContext(ctx);
  function request(message, sender = x) {
    return new Promise((resolve) => {
      const open = events.message(message, sender, (reply) => resolve(structuredClone(reply)));
      if (open !== true) resolve(undefined);
    });
  }
  const settings = (fields = {}) => request({ type: "rill-pages", ...fields }, popup);
  const enable = async (scope = "sites") => {
    grant(scope === "sites" ? sites : all);
    assert.deepEqual(await settings({ enabled: true, scope }), state(true, scope));
  };
  return {
    ctx, chrome, local, session, events, sent, registrations, unregisters, removals, granted, scripts: () => scripts,
    request, settings, grant, revoke, pending, enable,
  };
}

function checkScripts(f, scope) {
  const rows = f.scripts().filter((row) => row.id.startsWith("rill-"));
  assert.equal(rows.length, scope ? 2 : 0);
  if (!scope) return;
  for (const [file, origins] of [["page-media.js", sites], ["hover.js", scope === "all" ? all : sites]]) {
    const row = rows.find((s) => s.js.at(-1) === file);
    assert.deepEqual(row.js, ["appearance.js", file]);
    assert.deepEqual([...row.matches].sort(), [...origins].sort());
    assert.equal(row.allFrames, false);
    assert.equal(row.persistAcrossSessions, true);
    assert.equal(row.runAt, "document_idle");
    assert.equal(row.world ?? "ISOLATED", "ISOLATED");
    assert.ok(!row.matchOriginAsFallback);
  }
}

test("the extension keeps the installed Rill identity with both scopes strictly optional", () => {
  const desktopVersion = readFileSync(join(__dirname, "../Cargo.toml"), "utf8").match(/^version = "(\d+\.\d+\.\d+)"$/m);
  assert.equal(manifest.version, desktopVersion[1]);
  const id = createHash("sha256").update(Buffer.from(manifest.key, "base64")).digest("hex")
    .slice(0, 32).replace(/./g, (c) => String.fromCharCode(97 + parseInt(c, 16)));
  assert.equal(id, "joglebllcdmmpbppaflklabiapnckobb");
  assert.equal(id, readFileSync(join(__dirname, "../assets/extension-id.txt"), "utf8").trim());
  assert.deepEqual(manifest.permissions, ["nativeMessaging", "downloads", "storage", "scripting", "contextMenus", "activeTab"]);
  assert.deepEqual(manifest.optional_host_permissions, [...sites, ...all]);
  assert.equal(manifest.host_permissions, undefined);
  assert.equal(manifest.content_scripts, undefined);
  assert.equal(manifest.incognito, "split");
});

test("no scope starts without both an opt-in and complete permission", async () => {
  const f = setup();
  assert.deepEqual(await f.settings(), state());
  f.grant(sites.slice(0, -1));
  assert.deepEqual(await f.settings({ enabled: true }), state(false, "sites", false));
  f.grant(sites);
  assert.deepEqual(await f.settings(), state());
  f.grant(all);
  f.events.added({ origins: all });
  await turn();
  checkScripts(f);
  assert.equal((await f.request(image)).ok, false);
  assert.equal((await f.request(media)).ok, false);
  assert.deepEqual(f.sent, []);
  f.revoke(all);
  await f.enable();
  checkScripts(f, "sites");
  assert.deepEqual(f.local, { pageButtons: true, pageScope: "sites" });
  assert.deepEqual([...f.granted], sites);
  assert.deepEqual(f.removals, []);
});

test("popup-only controls validate input and refuse private or embedded settings pages", async () => {
  const f = setup();
  f.grant([...sites, ...all]);
  const config = { type: "rill-pages", enabled: true, scope: "all" };
  for (const sender of [x, other, { ...popup, id: "other" }, { ...popup, url: popup.url + "?frame" }]) {
    assert.equal(await f.request(config, sender), undefined);
  }
  for (const sender of [{ ...popup, frameId: 1 }, { ...popup, tab: { incognito: true } }]) {
    assert.equal((await f.request(config, sender)).ok, false);
  }
  for (const fields of [{ enabled: 1 }, { enabled: "true" }, { enabled: null },
    { enabled: true, scope: "ALL" }, { scope: null }, { scope: "toString" }, { scope: ["all"] }]) {
    assert.equal((await f.settings(fields)).ok, false);
  }
  assert.deepEqual(f.local, {});
  checkScripts(f);
  assert.deepEqual(f.removals, []);
});

test("changing the scope updates the hover registration while the special script stays narrowly scoped", async () => {
  const f = setup();
  await f.enable();
  await f.enable("all");
  checkScripts(f, "all");
  assert.equal((await f.request(video, other)).ok, true);
  // If the popup has already obtained exact grants, a stale registration or
  // an earlier broad grant must never authorize a message outside the scope.
  f.revoke(all);
  assert.deepEqual(await f.settings({ scope: "sites" }), state(true));
  checkScripts(f, "sites");
  assert.deepEqual(f.registrations, ["rill-page-media,rill-hover", "rill-hover", "rill-hover"]);
  assert.deepEqual(f.unregisters, [["rill-hover"], ["rill-hover"]]);
  assert.deepEqual([...f.granted], sites);
  assert.equal((await f.request(video, other)).ok, false);
  assert.equal((await f.request(image, x)).ok, true);
  assert.equal(f.sent.length, 2);
});

test("a denied or incomplete all-sites upgrade preserves the authorized named sites", async () => {
  const f = setup();
  await f.enable();
  for (const additional of [[], [all[0]], [all[1]]]) {
    f.grant(additional);
    assert.deepEqual(await f.settings({ enabled: true, scope: "all" }), state(true, "sites", false));
    await turn();
    assert.ok(sites.every((origin) => f.granted.has(origin)));
    checkScripts(f, "sites");
    assert.equal((await f.request(image, other)).ok, false);
    f.revoke(additional);
  }
  assert.equal((await f.request(media)).ok, true);
  assert.equal(f.sent.length, 1);
});

test("downgrade keeps the session marker and fresh exact grants even if removal and approval overlap", async () => {
  for (const slowGrant of [false, true]) {
    const f = setup();
    await f.enable();
    await f.enable("all");
    f.pending("sites");
    await f.chrome.permissions.remove({ origins: all });
    assert.equal(f.granted.size, 0);
    if (slowGrant) {
      await turn();
      checkScripts(f);
      assert.equal(f.session.pageGrantScope, "sites");
    }
    f.grant(sites);
    f.events.added({ origins: sites });
    await turn();
    assert.deepEqual(f.local, { pageButtons: true, pageScope: "sites" });
    assert.deepEqual(f.session, {});
    assert.deepEqual([...f.granted], sites);
    assert.deepEqual(f.removals, [all]);
    checkScripts(f, "sites");
    assert.equal((await f.request(image, other)).ok, false);
    assert.equal((await f.request(image)).ok, true);
  }
  const missing = setup();
  await missing.enable("all");
  await missing.chrome.permissions.remove({ origins: all });
  assert.equal((await missing.settings({ enabled: true, scope: "sites" })).ok, false);
  await turn();
  checkScripts(missing);
  assert.equal(missing.granted.size, 0);
});

test("disable clears all optional grants, pending opt-ins and registrations, including on old tabs", async () => {
  const f = setup();
  await f.enable();
  await f.enable("all");
  f.pending("all");
  f.session.keepNext = true;
  assert.deepEqual(await f.settings({ enabled: false, scope: "all" }), state(false, "all"));
  await turn();
  checkScripts(f);
  assert.equal(f.granted.size, 0);
  assert.deepEqual(f.session, { keepNext: true });
  f.grant(all);
  f.events.added({ origins: all });
  await turn();
  assert.equal(f.local.pageButtons, false);
  assert.equal((await f.request(image, other)).ok, false);
  assert.deepEqual(f.sent, []);
});

test("legacy opt-ins migrate on update, repair wrong scripts on startup and leave other IDs alone", async () => {
  const unrelated = { id: "other-feature", js: ["worker.js"] };
  const f = setup({ local: { pageButtons: true }, scripts: [
    unrelated,
    { id: "rill-page-media", matches: all, js: ["page-media.js"], allFrames: true },
    { id: "rill-hover", matches: sites, js: ["old.js"] },
  ] });
  f.grant(sites);
  f.events.install({ reason: "update" });
  await turn();
  checkScripts(f, "sites");
  assert.equal(f.local.pageScope, "sites");
  f.scripts().find((s) => s.id === "rill-hover").world = "MAIN";
  f.events.start();
  await turn();
  checkScripts(f, "sites");
  const previous = [...f.registrations];
  f.scripts()[1].matches.reverse();
  f.events.start();
  await turn();
  assert.deepEqual(f.registrations, previous);
  f.local.pageButtons = false;
  f.events.start();
  await turn();
  assert.deepEqual(f.scripts(), [unrelated]);
});

test("stale and malformed storage cannot authorize a script", async () => {
  for (const local of [{}, { pageButtons: 1 }, { pageButtons: "true" },
    { pageButtons: true, pageScope: "bad" }, { pageButtons: true, pageScope: null }]) {
    const f = setup({ local, scripts: [{ id: "rill-hover", matches: all, js: ["hover.js"] }] });
    f.grant([...sites, ...all]);
    assert.equal((await f.request(image)).ok, false);
    f.events.start();
    await turn();
    assert.deepEqual(f.local, { pageButtons: false, pageScope: "sites" });
    checkScripts(f);
  }
});

test("a closed popup can finish only the pending scope, once, with complete grants", async () => {
  for (const scope of ["sites", "all"]) {
    const f = setup();
    const origins = scope === "sites" ? sites : all;
    f.pending(scope);
    f.grant(origins.slice(1));
    f.events.added({ origins: origins.slice(1) });
    await turn();
    checkScripts(f);
    assert.equal(f.session.pageGrantScope, scope);
    f.grant(origins);
    f.events.added({ origins: [origins[0]] });
    f.events.added({ origins });
    await turn();
    checkScripts(f, scope);
    assert.deepEqual(f.local, { pageButtons: true, pageScope: scope });
    assert.deepEqual(f.session, {});
    assert.equal(f.registrations.length, 1);
  }
});

test("permissions alone or a stale, malformed or mismatched session never turn buttons on", async () => {
  for (const pending of [
    {}, { pageGrantUntil: Date.now() + 60_000 },
    { pageGrantScope: "all", pageGrantUntil: Date.now() - 1 },
    { pageGrantScope: "all", pageGrantUntil: String(Date.now() + 60_000) },
    { pageGrantScope: "invalid", pageGrantUntil: Date.now() + 60_000 },
    { pageGrantScope: "sites", pageGrantUntil: Date.now() + 60_000 },
  ]) {
    const f = setup();
    f.grant([...sites, ...all]);
    Object.assign(f.session, pending);
    f.events.added({ origins: all });
    await turn();
    checkScripts(f);
    assert.notEqual(f.local.pageButtons, true);
  }
});

test("permission removal locks out stale senders even before the removal event arrives", async () => {
  for (const scope of ["sites", "all"]) {
    const f = setup();
    await f.enable(scope);
    const removed = scope === "sites" ? [sites[0]] : [all[1]];
    f.revoke(removed);
    assert.equal((await f.request(image)).ok, false);
    assert.equal((await f.request(media)).ok, false);
    f.events.removed({ origins: removed });
    await turn();
    assert.equal(f.local.pageButtons, false);
    checkScripts(f);
    assert.deepEqual(f.removals, []);
    assert.deepEqual(f.sent, []);
  }
});

test("concurrent popup, permission and startup events serialize without restoring a disabled selection", async () => {
  const f = setup();
  f.grant(sites);
  f.pending("sites");
  f.events.added({ origins: sites });
  const start = f.settings({ enabled: true, scope: "sites" });
  f.events.start();
  const stop = f.settings({ enabled: false });
  const after = f.request(image);
  assert.deepEqual(await start, state(true));
  assert.deepEqual(await stop, state());
  assert.equal((await after).ok, false);
  await turn();
  assert.equal(f.registrations.length, 1);
  assert.equal(f.granted.size, 0);
  checkScripts(f);
  assert.deepEqual(f.sent, []);
});

test("registration, preference and permission API errors fail closed with no native dispatch", async () => {
  for (const api of ["registerContentScripts", "getRegisteredContentScripts", "contains", "set"]) {
    const f = setup({ scripts: [{ id: "rill-hover", matches: all, js: ["obsolete.js"] }] });
    f.grant(sites);
    const owner = api === "contains" ? f.chrome.permissions : api === "set" ? f.chrome.storage.local : f.chrome.scripting;
    owner[api] = async () => { throw new Error("PRIVATE"); };
    const reply = await f.settings({ enabled: true });
    await turn();
    assert.deepEqual(reply, state(false, "sites", false));
    assert.equal(f.granted.size, 0);
    checkScripts(f);
    assert.equal((await f.request(image)).ok, false);
    assert.deepEqual(f.sent, []);
  }
});

test("mandatory permissions in a test/deployment manifest are never passed to remove()", async () => {
  for (const required of [sites, [...sites, ...all]]) {
    const f = setup({ required });
    assert.deepEqual(await f.settings(), state());
    await f.enable();
    if (required.length > sites.length) await f.enable("all");
    assert.equal((await f.settings({ enabled: false })).ok, true);
    checkScripts(f);
    assert.deepEqual(f.removals, []);
    assert.deepEqual([...f.granted], required);
  }
});

test("a file click forwards only an asset kind and the exact signed URL, never page or folder metadata", async () => {
  const f = setup();
  await f.enable();
  for (const origin of sites) {
    const sender = page(origin.slice(0, -1) + "feed");
    const result = await f.request({
      ...image, action: "capture", name: "spoof.exe", folder: "C:/Downloads", size: 99,
      headers: { authorization: "private" }, original: "https://other.example/photo", quality: "best",
    }, sender);
    assert.deepEqual(result, { ok: true });
  }
  for (const url of ["https://news.example/", "http://x.com/", "https://www.youtube.com:8443/",
    "https://mobile.twitter.com/", "https://x.com.example/", "https://music.youtube.com/"]) {
    assert.equal((await f.request(image, page(url))).ok, false);
  }
  assert.deepEqual(f.sent, sites.map(() => ({
    host: "com.rill.downloads", message: { action: "asset", kind: "image", url: image.url },
  })));
});

test("all-sites mode accepts other web pages, multiple CDNs and extensionless media", async () => {
  const f = setup();
  await f.enable("all");
  const pairs = [
    [other, video],
    [page("http://news.example:8880/story"), image],
    [page("https://gallery.example/"), { ...image, url: "https://8.8.8.8:8080/a@2x.png?sig=b%2Bc" }],
    [other, { ...image, url: "https://cdn.example/caf%E9.jpg?sig=a%2Bb" }],
    [page("https://[2606:4700:4700::1111]/"), { ...video, url: "https://[2001:4860:4860::8888]/film.mp4" }],
    [page("https://www.example.com/"), { ...image, url: "https://cdn.example/img?url=x%2Ffilm.m3u8&format=jpg" }],
  ];
  for (const [sender, item] of pairs) assert.deepEqual(await f.request(item, sender), { ok: true });
  assert.deepEqual(f.sent, pairs.map(([, item]) => ({
    host: "com.rill.downloads", message: { action: "asset", kind: item.kind, url: item.url },
  })));
});

test("only a declared top-level active document in an ordinary tab can send page commands", async () => {
  const f = setup();
  await f.enable("all");
  const invalid = [
    { frameId: 1 }, { frameId: undefined }, { frameId: "0" }, { tab: null }, { tab: {} },
    { tab: { incognito: true } }, { origin: "null" }, { origin: "https://other.example" },
    { tab: { incognito: false, url: "https://stale.example/" } },
    { tab: { incognito: false, url: "file:///tmp/private.html" } },
    { url: popup.url }, { url: undefined }, { url: "about:blank" }, { documentLifecycle: "prerender" },
  ];
  for (const command of [media, image]) {
    for (const override of invalid) {
      assert.equal((await f.request(command, { ...x, ...override })).ok, false, JSON.stringify(override));
    }
    assert.equal(await f.request(command, { ...x, id: "other" }), undefined);
    assert.equal(await f.request(command, null), undefined);
    assert.equal((await f.request(command, popup)).ok, false);
  }
  f.chrome.extension.inIncognitoContext = true;
  assert.equal((await f.request(image)).ok, false);
  assert.deepEqual(f.sent, []);
});

test("reject non-web, credentialed, malformed, local and private URLs as both sender and asset", async () => {
  const f = setup();
  await f.enable("all");
  const badHosts = [
    "localhost", "sub.localhost.", "intranet", "printer.local", "files.lan", "metadata.google.internal",
    "router.home.arpa", "client.localdomain", "abc.onion", "127.1", "127.0.0.1.", "0.0.0.0",
    "2130706433", "0x7f000001", "0177.0.0.1", "%31%32%37.0.0.1", "10.2.3.4", "100.65.1.2",
    "169.254.169.254", "172.16.0.1", "172.31.255.255", "192.168.1.1", "192.0.2.10", "198.19.0.1",
    "198.51.100.8", "203.0.113.33", "224.0.0.1", "255.255.255.255", "[::]", "[::1]",
    "[::ffff:127.0.0.1]", "[fc00::3]", "[fe80::1]", "[2001:db8::1]", "[2002:7f00:1::1]",
  ];
  const invalid = [
    "", null, 22, ["https://cdn.example/img"], "/relative", "//cdn.example/image", "data:image/png,abc",
    "blob:https://cdn.example/1234", "file:///tmp/a.png", "ftp://cdn.example/img", "javascript:void(0)",
    "https://@cdn.example/image", "https://u:p@cdn.example/image", "https://:@cdn.example/img",
    "https:////cdn.example/image", "https://cdn.example:70000/image", " https://cdn.example/a",
    "https://cdn.example\\a", "https://cdn.example/p\\ic", "https://cdn.example/p\nic", "https://cdn.example/pic\r",
    "https://cdn.example/" + "x".repeat(16384), "https://cdn.example/" + "é".repeat(3000),
    ...badHosts.map((host) => "http://" + host + "/secret.mp4"),
  ];
  for (const url of invalid) {
    const name = String(url).slice(0, 60);
    assert.equal((await f.request({ ...image, url }, other)).ok, false, "destination " + name);
    const sender = { id: popup.id, url, frameId: 0, tab: { incognito: false } };
    assert.equal((await f.request(image, sender)).ok, false, "sender " + name);
  }
  assert.deepEqual(f.sent, []);
});

test("unsupported playlists and video pages cannot be submitted as direct files", async () => {
  const f = setup();
  await f.enable("all");
  const paths = [
    "index.m3u", "video.M3U8?sig=secret", "video%2Em3u8", "index.m%70d#t=8", "manifest.mpd;v=4",
    "caf%E9%2Em%33u8?sig=abc", "caf%E9%2Empd%3Fpart", "caf%E9%2E%6d%33%75%38%2Findex",
    "movie.ism/Manifest", "live.isml/manifest", "movie.f4m", "radio.pls", "index.asx", "video.smil",
    "watch?format=HLS", "watch?type=DaSh&v=1", "stream?type=application%2Fdash%2Bxml",
    "stream?mime=application%2Fvnd.apple.mpegURL", "%ZZ",
  ];
  for (const url of [...paths.map((p) => "https://media.example/" + p),
    media.url, "https://www.youtube.com/watch?v=abcdefghijk"]) {
    for (const kind of ["image", "video"]) {
      assert.equal((await f.request({ type: "rill-file", kind, url }, other)).ok, false, url);
    }
  }
  for (const kind of [undefined, 1, null, ["video"], "audio", "gif", "VIDEO", "file"]) {
    assert.equal((await f.request({ ...video, kind }, other)).ok, false);
  }
  for (const value of [null, {}, [], { ...video, type: "asset" }, { type: "rill-capture" }]) {
    assert.equal(await f.request(value, other), undefined);
  }
  assert.deepEqual(f.sent, []);
});

test("wildcard permission never expands the named-site media or quality routes", async () => {
  const f = setup();
  await f.enable("all");
  const yt = page("https://www.youtube.com/watch?v=abcdefghijk");
  const ytRequest = { ...media, url: yt.url, quality: "best" };
  const inspect = { ...media, action: "inspect", folder: "ignored" };
  for (const quality of ["best", "audio", "gif", "height:1", "height:1080", "height:16384"]) {
    assert.deepEqual(await f.request({ ...ytRequest, quality, folder: "ignored" }, yt), { ok: true });
    assert.deepEqual(f.sent.at(-1).message, { action: "media", url: yt.url, quality });
  }
  assert.equal((await f.request(media)).ok, true);
  assert.deepEqual(f.sent.at(-1).message, { action: "media", url: media.url, quality: "gif" });
  assert.equal((await f.request(inspect)).ok, true);
  assert.deepEqual(f.sent.at(-1).message, { action: "inspect", url: media.url });
  const count = f.sent.length;
  for (const [command, sender] of [
    [media, other], [media, yt], [ytRequest, x], [ytRequest, page("https://m.youtube.com/")],
    [media, page("https://mobile.x.com/")], [media, page("https://x.com:8080/")],
    [media, page("http://x.com/")], [inspect, other], [ytRequest, page("https://youtube.com/")],
  ]) assert.equal((await f.request(command, sender)).ok, false);
  for (const override of [
    { action: "capture" }, { action: "add" }, { action: "asset" }, { action: null },
    { quality: "height:0" }, { quality: "height:16385" }, { quality: "height:00720" }, { quality: 720 },
    { quality: "auto" }, { quality: null }, { quality: ["best"] }, { url: "https://x.com.invalid/user/status/123" },
    { url: "http://x.com/user/status/1" }, { url: "https://x.com/" }, { url: "https://x.com/user/status/0" },
    { url: "https://x.com/u/status/18446744073709551616" }, { url: yt.url },
  ]) assert.equal((await f.request({ ...media, ...override })).ok, false, JSON.stringify(override));
  assert.equal(f.sent.length, count);
  assert.equal(f.ctx.readLink("https://x.com/user/status/23/photo/1").site, "X");
  assert.equal(f.ctx.readLink("https://www.youtube.com/shorts/abcdefghijk").site, "YouTube");
  assert.equal(f.ctx.readLink(yt.url + "&v=abcdefghijk").site, null);
});

test("quality checks explain separate browser sign-in without forwarding helper diagnostics", async () => {
  const f = setup();
  await f.enable();
  for (const result of [
    { code: "media-verification", error: "PRIVATE details" },
    { code: "media-signin", error: "PRIVATE details" },
    { error: "The site requires sign-in or verification. Rill only downloads publicly accessible media." },
  ]) {
    f.chrome.runtime.sendNativeMessage = async () => ({ ok: false, ...result });
    const reply = await f.request({ ...media, action: "inspect" });
    assert.equal(reply.ok, false);
    assert.match(reply.error, /browser sign-in/);
    assert.equal(reply.code, result.code || "media-signin");
    assert.doesNotMatch(reply.error, /PRIVATE/);
  }
});

test("only known media reasons are passed to the overlay, using fixed descriptions", async () => {
  const f = setup();
  await f.enable();
  const cases = [
    ["media-refused", /refused/], ["media-unavailable", /unavailable/],
    ["media-format", /format/], ["media-network", /connection/], ["media-disk", /disk space/],
    ["media-protected", /protected/], ["media-error", /media tool/], ["media-tools", /Install/],
    ["PRIVATE", null], [["media-disk"], null], ["constructor", null],
  ];
  for (const [code, pattern] of cases) {
    f.chrome.runtime.sendNativeMessage = async () => ({ ok: false, code, error: "PRIVATE" });
    const reply = await f.request({ ...media, action: "inspect" });
    assert.equal(reply.ok, false);
    assert.equal(reply.code, pattern ? code : undefined);
    if (pattern) assert.match(reply.error, pattern);
    assert.doesNotMatch(JSON.stringify(reply), /PRIVATE/);
  }
});

test("native responses keep diagnostics private and never repeat an unconfirmed send without a negative receipt", async () => {
  const f = setup();
  await f.enable();
  let calls = 0;
  const details = { ok: true, title: "  My\nvideo  ", heights: [1080, 0, 720, 1080, 16385, "900", 1.25],
    path: "PRIVATE", error: image.url, duration: 10, folder: "PRIVATE" };
  f.chrome.runtime.sendNativeMessage = async () => { calls++; return details; };
  assert.deepEqual(await f.request(image), { ok: true });
  assert.deepEqual(await f.request(media), { ok: true });
  assert.deepEqual(await f.request({ ...media, action: "inspect" }), {
    ok: true, title: "My video", heights: [1080, 720],
  });
  details.title = "a".repeat(1000);
  assert.equal((await f.request({ ...media, action: "inspect" })).title.length, 180);
  const failures = [undefined, null, { ok: "true" }, { ok: false, error: "PRIVATE " + image.url }, new Error("PRIVATE")];
  let checks = 0;
  for (const result of failures) {
    f.chrome.runtime.sendNativeMessage = async (_, message) => {
      if (message.action === "receipt") checks++;
      else calls++;
      if (result instanceof Error) throw result;
      return result;
    };
    const reply = await f.request(image);
    assert.equal(reply.ok, false);
    assert.equal(typeof reply.error, "string");
    assert.doesNotMatch(JSON.stringify(reply), /PRIVATE|pbs\.twimg\.com|sig=/);
  }
  await turn();
  assert.equal(calls, 4 + failures.length);
  assert.equal(checks, 4);
});

test("one lost acknowledgement queries a privacy-preserving receipt before any replay", async () => {
  for (const item of [media, image]) {
    for (const received of [true, false]) {
      const f = setup(), calls = [];
      await f.enable();
      f.chrome.runtime.sendNativeMessage = async (_, request) => {
        calls.push(structuredClone(request));
        if (calls.length === 1) throw new Error("Disconnected");
        if (request.action === "receipt") return { ok: true, received };
        return { ok: true };
      };
      assert.deepEqual(await f.request({ ...item, delivery: "from-page" }), { ok: true });
      const { delivery } = calls[0];
      assert.notEqual(delivery, "from-page");
      assert.equal(delivery.length, 36);
      assert.deepEqual(calls[1], { action: "receipt", delivery });
      assert.equal(calls.length, received ? 2 : 3);
      if (!received) assert.deepEqual(calls[2], calls[0]);
    }
  }
});

test("recovery rechecks site access and stops if permission was revoked", async () => {
  const f = setup(), calls = [];
  await f.enable();
  f.chrome.runtime.sendNativeMessage = async (_, message) => {
    calls.push(message.action);
    if (message.action !== "receipt") throw new Error("Lost native reply");
    await f.settings({ enabled: false });
    return { ok: true, received: false };
  };
  const result = await f.request(media);
  assert.equal(result.ok, false);
  assert.match(result.error, /enable Download buttons/);
  assert.deepEqual(calls, ["media","receipt"]);
});

test("a settings change during an in-flight permission check invalidates the click", async () => {
  const f = setup();
  await f.enable("all");
  let release;
  f.chrome.permissions.contains = () => new Promise((resolve) => { release = resolve; });
  const pending = f.request(video, other);
  await turn();
  assert.equal(typeof release, "function");
  await f.settings({ enabled: false });
  release(true);
  assert.equal((await pending).ok, false);
  assert.deepEqual(f.sent, []);
});

test("a requested resolution is never increased during inspection", () => {
  const { ctx } = setup();
  const select = {
    options: ["best", "height:1080", "height:720", "gif"],
    get value() { return this.selected; },
    set value(v) { this.selected = this.options.includes(v) ? v : ""; },
    prepend(opt) { this.placeholder = opt; },
  };
  ctx.selectResolution(select, "height:1080", [1080, 720]);
  assert.equal(select.value, "height:1080");
  ctx.selectResolution(select, "height:900", [1080, 720]);
  assert.equal(select.value, "height:720");
  ctx.selectResolution(select, "height:240", [1080, 720]);
  assert.equal(select.value, "");
  assert.equal(select.placeholder.disabled, true);
  ctx.selectResolution(select, "gif", [1080, 720]);
  assert.equal(select.value, "gif");
});

test("page scripts have no route to the toolbar queue or single-job controls", async () => {
  const f = setup();
  await f.enable("all");
  for (const action of ["overview", "queue", "control", "show"]) {
    const message = { action, id: crypto.randomUUID(), operation: "pause" };
    assert.equal(await f.request(message, x), undefined);
    const reply = await f.request({ ...media, ...message }, x);
    assert.equal(reply.ok, false);
    assert.deepEqual(Object.keys(reply).sort(), ["error", "ok"]);
  }
  assert.deepEqual(f.sent, []);
});
