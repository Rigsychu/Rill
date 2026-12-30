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

async function popup({ enabled = false, scope = "sites", incognito = false, url = "https://x.com/home", bridge, prefs = {}, title = "Rill" } = {}) {
  const elements = {};
  const document = {
    body: {}, getElementById: id => elements[id], addEventListener(name, listener) { this[name] = listener; },
  };
  document.activeElement = document.body;
  function element(tag = "") {
    return {
      dataset: {}, value: "", hidden: /\bhidden\b/.test(tag), disabled: /\bdisabled\b/.test(tag), checked: /\bchecked\b/.test(tag),
      addEventListener(name, listener) { this[name] = listener; },
      focus() { document.activeElement = this; },
      setAttribute(name, value) { this[name] = value; }, toggleAttribute() {}, removeAttribute(name) { delete this[name]; },
      replaceChildren() {}, querySelector() {},
    };
  }
  for (const [, tag, id] of html.matchAll(/(<[^>]*\bid="([^"]+)"[^>]*>)/g)) elements[id] = element(tag);
  for (const [, id, text] of html.matchAll(/<small id="([^"]+)"[^>]*>([^<]*)<\/small>/g)) elements[id].textContent = text;
  const rows = [], timers = new Map();
  elements["queue-list"].children = rows;
  elements["queue-list"].append = row => rows.push(row);
  elements["queue-list"].insertBefore = (row, before) => {
    if (document.activeElement === row.querySelector("button")) document.activeElement = document.body;
    row.remove();
    rows.splice(rows.indexOf(before), 0, row);
  };
  elements["queue-row"].content = { firstElementChild: { cloneNode() {
    const children = {};
    const row = element();
    row.querySelector = key => children[key] ??= element();
    row.remove = () => rows.splice(rows.indexOf(row), 1);
    return row;
  } } };
  const { pageButtons: toggle, pageScope, "scope-sites": named, "scope-all": broad } = elements;
  function selected() {
    assert.notEqual(named["aria-pressed"], broad["aria-pressed"]);
    return broad["aria-pressed"] === "true" ? "all" : "sites";
  }
  const active = { id: 42, url, incognito };
  const session = {}, requests = [], messages = [], injections = [], native = [], copies = [];
  const chrome = {
    action: { async getTitle() { return title; } },
    extension: { inIncognitoContext: incognito },
    runtime: {
      getManifest: () => manifest,
      async sendNativeMessage(host, data) {
        native.push(structuredClone(data));
        return bridge ? bridge(data) : { ok: true, media: true };
      },
      async sendMessage(data) {
        messages.push(structuredClone(data));
        return { ok: true, enabled: data.enabled ?? enabled, scope: data.scope ?? scope };
      },
    },
    storage: {
      local: {
        async get(keys) { return Object.fromEntries(keys.filter(k => Object.hasOwn(prefs, k)).map(k => [k, prefs[k]])); },
        async set(data) { Object.assign(prefs, data); },
      },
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
  function change(control, value, isTrusted = true) {
    assert.equal(control.disabled, false);
    control.focus();
    if (control === named || control === broad) return control.click({ currentTarget: control, isTrusted });
    if (control === elements["capture-size"]) control.value = value;
    else control.checked = value;
    return control.change({ currentTarget: control, isTrusted });
  }
  runInNewContext(code, {
    chrome, document, URL, crypto, setTimeout, clearTimeout, Option: function () {},
    ...(bridge ? {
      setTimeout(fn, delay) { timers.set(fn, delay); return fn; },
      clearTimeout(fn) { timers.delete(fn); },
    } : {}),
    navigator: { clipboard: { async writeText(value) { copies.push(value); } } },
  });
  await turn();
  return { toggle, pageScope, named, broad, selected, session, requests, messages, injections, native, copies, active, chrome, change,
    error: elements["setting-error"], hint: elements["pages-hint"], elements, rows, document, timers };
}

const file = (status, fields) => ({
  id: crypto.randomUUID(), name: status + ".zip", status, done: 512, total: 2048, speed: 0, ...fields,
});
const click = async (button, isTrusted = true) => {
  button.click({ isTrusted, currentTarget: button });
  await turn();
};

const sourceBridge = () => ({ ok: true, source_pages: true });

test("the popup shows only the fixed slow capture notice in regular windows", async () => {
  const title = "Rill couldn’t check a file in time. Chrome resumed the download.";
  const normal = await popup({ title });
  assert.equal(normal.elements["capture-status"].hidden, false);
  assert.equal(normal.elements["capture-status"].textContent, title);
  for (const options of [{ title, incognito: true }, { title: "https://example.test/private" }, {}]) {
    const p = await popup(options);
    assert.ok(p.elements["capture-status"].hidden);
  }
});

test("Remember source pages is a separate, explicit local opt-in for future captures only", async () => {
  assert.match(html, /Take over downloads[\s\S]*?id="rememberSourcePages"[^>]*aria-describedby="source-pages-hint"[^>]*>\s*Remember source pages/);
  assert.doesNotMatch(html, /id="rememberSourcePages"[^>]*\bchecked\b/);
  assert.match(html, /id="source-pages-hint">Future downloads only[^<]*locally[^<]*completion or removal/);
  const prefs = {};
  const p = await popup({ bridge: sourceBridge, prefs });
  const remember = p.elements.rememberSourcePages;
  assert.ok(p.elements.capture.checked && !p.elements["source-pages"].hidden);
  assert.ok(!remember.disabled && !remember.checked);
  await p.change(remember, true, false);
  assert.ok(!remember.checked);
  assert.deepEqual(prefs, {});
  const saving = p.change(remember, true);
  assert.ok(remember.disabled && p.elements.capture.disabled && p.elements["capture-size"].disabled);
  await saving;
  assert.deepEqual(prefs, { rememberSourcePages: true });
  assert.equal(p.document.activeElement, remember);
  assert.deepEqual(p.native, [{ action: "ping" }]);
  assert.deepEqual(p.messages, [command]);
  assert.deepEqual(p.requests, []);
  assert.deepEqual(p.injections, []);
  assert.deepEqual(p.session, {});

  const reopened = await popup({ bridge: sourceBridge, prefs });
  assert.ok(reopened.elements.rememberSourcePages.checked);
  await reopened.change(reopened.elements.capture, false);
  assert.ok(reopened.elements["source-pages"].hidden && reopened.elements.rememberSourcePages.disabled);
  await reopened.change(reopened.elements.capture, true);
  assert.ok(!reopened.elements["source-pages"].hidden && reopened.elements.rememberSourcePages.checked);
  await reopened.change(reopened.elements.rememberSourcePages, false);
  // Even a second, older popup may not opt the user in again by changing size.
  await p.change(p.elements["capture-size"], "10");
  assert.deepEqual(prefs, { rememberSourcePages: false, capture: true, captureMinMB: 10 });
});

test("private windows, disabled capture and unsupported hosts cannot enable source pages", async () => {
  for (const options of [
    { incognito: true, prefs: { rememberSourcePages: true } }, { prefs: { capture: false } },
    { bridge: () => ({ ok: true }) }, { bridge: () => ({ ok: true, source_pages: "true" }) },
    { bridge: () => ({ ok: false, source_pages: true }) },
  ]) {
    const p = await popup({ bridge: sourceBridge, ...options });
    assert.ok(p.elements["source-pages"].hidden && p.elements.rememberSourcePages.disabled);
    assert.ok(!p.elements.rememberSourcePages.checked);
    assert.deepEqual(p.requests, []);
  }
  const prefs = { rememberSourcePages: true };
  const offline = await popup({ bridge: () => null, prefs });
  assert.ok(!offline.elements["source-pages"].hidden && offline.elements.rememberSourcePages.checked);
  await offline.change(offline.elements.rememberSourcePages, false);
  assert.deepEqual(prefs, { rememberSourcePages: false });
  assert.ok(offline.elements["source-pages"].hidden);
});

test("only a boolean opts in and failed writes restore the last confirmed choice", async () => {
  for (const value of ["true", 1, false, true]) {
    const p = await popup({ bridge: sourceBridge, prefs: { rememberSourcePages: value } });
    const remember = p.elements.rememberSourcePages;
    assert.equal(remember.checked, value === true);
    p.chrome.storage.local.set = async () => { throw new Error("storage failed"); };
    await p.change(remember, !remember.checked);
    assert.equal(remember.checked, value === true);
    assert.ok(!remember.disabled && !p.elements.capture.disabled);
    assert.match(p.error.textContent, /Couldn’t save/);
  }
});

test("reconnecting exposes the opt-in without attaching a source page to a pasted link", async () => {
  const prefs = {};
  let online = false;
  const p = await popup({ bridge: () => online ? sourceBridge() : null, prefs });
  const e = p.elements;
  assert.ok(e["source-pages"].hidden);
  online = true;
  await e.retry.click();
  assert.ok(!e["source-pages"].hidden && !e.rememberSourcePages.checked);
  assert.match(e["source-pages-hint"].textContent, /Future downloads only/);
  await p.change(e.rememberSourcePages, true);
  e.url.value = "https://example.org/file?signature=exact";
  e.url.input();
  await e.download.submit({ preventDefault() {} });
  assert.deepEqual(p.native, [{ action: "ping" }, { action: "ping" }, { action: "add", url: e.url.value }]);
  assert.deepEqual(prefs, { rememberSourcePages: true });
});

async function toolbar(items = [], options = {}) {
  const state = {
    ping: { ok: true, controls: true, queue: true, running: true, ...options.ping },
    overview: { ok: true, activity: { active: 1, percent: 25, speed: 2048 } },
    queue: { ok: true, queue: { items, more: false } },
    control: { ok: true, changed: true },
    show: { ok: true },
  };
  const fixture = await popup({ incognito: options.incognito, bridge: data => state[data.action] });
  const e = fixture.elements;
  return { ...fixture, state, e, toggle: e["queue-toggle"], refresh: e["queue-refresh"], note: e["queue-note"] };
}

test("blocked quality checks offer a manual retry, copy link and honest queue feedback", async () => {
  const url = "https://x.com/news/status/123456789";
  let inspection = { ok: false, code: "media-verification", error: "PRIVATE helper output" };
  const p = await popup({ url, bridge: ({ action }) => {
    if (action === "inspect") return inspection;
    return { ok: true, queue: true, controls: true, media: true };
  } });
  const e = p.elements;
  assert.match(e["media-note"].textContent, /browser sign-in/);
  await click(e.inspect);
  assert.match(e.feedback.textContent, /bot check/);
  assert.doesNotMatch(e.feedback.textContent, /PRIVATE/);
  assert.equal(e["inspect-label"].textContent, "Retry check");
  assert.equal(e["action-label"].textContent, "Queue anyway");
  assert.ok(!e["copy-media"].hidden && !e.submit.disabled);
  await click(e["copy-media"], false);
  assert.deepEqual(p.copies, []);
  await click(e["copy-media"]);
  assert.deepEqual(p.copies, [url]);
  e.quality.value = "audio";
  e.quality.change();
  assert.match(e.hint.textContent, /likely blocked/);
  assert.deepEqual(p.native.map(m => m.action), ["ping", "inspect"]);
  inspection = { ok: true, heights: [720] };
  await click(e.inspect);
  assert.equal(e["action-label"].textContent, "Download in Rill");
  assert.ok(e["copy-media"].hidden);
  await e.download.submit({ preventDefault() {} });
  assert.equal(e["action-label"].textContent, "Added to queue");
  assert.match(e.hint.textContent, /Downloads/);
  assert.equal(p.native.filter(m => m.action === "media").length, 1);
  assert.ok(!p.native.some(m => m.action === "queue"));
});

test("a legacy verification warning clears on a different link", async () => {
  const p = await popup({ url: "https://x.com/test/status/123", bridge: ({ action }) => action === "inspect"
    ? { ok: false, error: "The site requires sign-in or verification. Rill only downloads publicly accessible media." }
    : { ok: true, media: true } });
  const e = p.elements;
  await click(e.inspect);
  assert.equal(e["action-label"].textContent, "Queue anyway");
  e.url.value = "https://x.com/test/status/456";
  e.url.input();
  assert.ok(e["copy-media"].hidden);
  assert.equal(e.feedback.textContent, "");
  assert.equal(e["action-label"].textContent, "Download in Rill");
});

test("the queue displays only fixed media reasons and clears them when progress resumes", async () => {
  const job = file("downloading", { error: "PRIVATE", reason: "media-verification" });
  const p = await toolbar([job]);
  await click(p.toggle);
  const reason = p.rows[0].querySelector(".queue-reason");
  assert.ok(reason.hidden);
  job.status = "failed";
  for (const [code, expected] of [
    ["verification", /bot check/], ["signin", /sign-in/], ["refused", /refused/],
    ["unavailable", /unavailable/], ["network", /connection/], ["disk", /space/],
    ["format", /format/], ["tools", /tools/], ["protected", /protected/], ["error", /process/],
  ]) {
    job.reason = "media-" + code;
    await click(p.refresh);
    assert.ok(!reason.hidden);
    assert.match(reason.textContent, expected);
    assert.doesNotMatch(reason.textContent, /PRIVATE/);
    assert.equal(p.rows[0].querySelector("button").textContent, "Retry");
  }
  for (const unknown of ["PRIVATE", "constructor", undefined]) {
    job.reason = unknown;
    await click(p.refresh);
    assert.ok(reason.hidden);
    assert.equal(reason.textContent, "");
  }
  job.reason = "media-network";
  await click(p.refresh);
  job.status = "connecting";
  await click(p.rows[0].querySelector("button"));
  assert.ok(reason.hidden);
  assert.equal(reason.textContent, "");
  assert.deepEqual(p.native.filter(m => m.action === "control"), [{ action: "control", operation: "retry", id: job.id }]);
  assert.deepEqual(p.messages, [command]);
});

test("the popup asks for filenames only on a trusted click and clears them on Back", async () => {
  const items = [
    file("downloading", { name: "A & B.zip", speed: 1024 }),
    file("paused", { total: null }), file("failed"), file("pausing"), file("queued"),
  ];
  const p = await toolbar(items);
  const { e, rows, state } = p;
  await click(p.toggle, false);
  assert.deepEqual(p.native, [{ action: "ping" }, { action: "overview" }]);
  assert.equal(e["active-count"].textContent, "1 active download");
  assert.equal(e["active-rate"].textContent, "25% · 2 KB/s");
  assert.ok(e.queue.hidden && !e.activity.hidden);
  state.queue.queue.more = true;
  e.url.value = "https://example.invalid/unsent";
  await click(p.toggle);
  assert.deepEqual(p.native.at(-1), { action: "queue" });
  assert.ok(e.activity.hidden && e.compose.hidden && e.preferences.hidden && !e.queue.hidden);
  assert.ok(!e["queue-more"].hidden);
  assert.equal(p.toggle["aria-expanded"], "true");
  assert.deepEqual(rows.map(row => row.querySelector("button").textContent), ["Pause", "Resume", "Retry", "Wait…", "Pause"]);
  assert.ok(rows[3].querySelector("button").disabled);
  assert.equal(rows[0].querySelector(".queue-name").textContent, "A & B.zip");
  assert.equal(rows[0].querySelector("button")["aria-label"], "Pause A & B.zip");
  assert.equal(rows[0].querySelector("progress").value, 25);
  assert.equal(rows[0].querySelector(".queue-stats").textContent, "25% · 512 B of 2 KB · 1 KB/s");
  assert.equal(rows[1].querySelector("progress").value, undefined);
  assert.equal(rows[1].querySelector(".queue-stats").textContent, "512 B");
  const old = rows[0].querySelector("button");
  await click(old, false);
  await click(p.toggle);
  await click(old);
  assert.equal(rows.length, 0);
  assert.ok(!e.compose.hidden && !e.preferences.hidden && e.queue.hidden);
  assert.equal(e.url.value, "https://example.invalid/unsent");
  assert.deepEqual(p.native.map(m => m.action), ["ping", "overview", "queue", "overview"]);
  assert.deepEqual(p.messages, [command]);
  assert.deepEqual(p.session, {});
  assert.deepEqual(p.injections, []);
  assert.deepEqual(p.copies, []);
  await click(e["open-queue"]);
  assert.deepEqual(p.native.at(-1), { action: "show" });
});

test("pause, resume and retry send one job ID, then redraw from the live queue", async () => {
  const job = file("downloading");
  const p = await toolbar([job]);
  await click(p.toggle);
  const button = p.rows[0].querySelector("button");
  for (const [operation, next] of [["pause", "paused"], ["resume", "failed"], ["retry", "connecting"]]) {
    let release;
    p.state.control = new Promise(resolve => { release = resolve; });
    await click(button);
    await click(button);
    assert.ok(button.disabled && p.refresh.disabled);
    assert.deepEqual(p.native.at(-1), { action: "control", operation, id: job.id });
    assert.equal(p.rows[0].dataset.state, job.status);
    job.status = next;
    release({ ok: true, changed: true });
    await turn();
    assert.deepEqual(p.native.at(-1), { action: "queue" });
    assert.equal(p.rows[0].dataset.state, next);
    assert.equal(p.rows[0].querySelector("button"), button);
    assert.ok(!button.disabled && !p.refresh.disabled);
    assert.equal(p.timers.size, next === "connecting" ? 1 : 0);
  }
  assert.deepEqual(p.native.filter(m => m.action === "control").map(m => m.operation), ["pause", "resume", "retry"]);
  assert.deepEqual(p.messages, [command]);
});

test("refresh and polling follow the desktop's active-first order without replacing controls", async () => {
  const first = file("downloading"), second = file("paused"), third = file("queued");
  const p = await toolbar([first, second, third]);
  await click(p.toggle);
  const [a, b, c] = p.rows;
  const resume = b.querySelector("button");
  resume.focus();
  first.status = "paused";
  second.status = "downloading";
  p.state.queue.queue.items = [second, first, third];
  const [[poll]] = p.timers;
  await poll();
  assert.deepEqual(p.rows, [b, a, c]);
  assert.equal(p.document.activeElement, resume);
  assert.equal(resume.textContent, "Pause");

  const incoming = file("connecting");
  p.state.queue.queue.items = [incoming, second, first];
  await click(p.refresh);
  assert.equal(p.rows[0].dataset.state, incoming.status);
  assert.deepEqual(p.rows.slice(1), [b, a]);
  await click(p.rows[1].querySelector("button"));
  assert.deepEqual(p.native.at(-2), { action: "control", operation: "pause", id: second.id });
});

async function nextRead(p, delay) {
  assert.equal(p.timers.size, 1);
  const [[read, ms]] = p.timers;
  assert.equal(ms, delay);
  await read();
}

test("a transient read keeps the last rows visible but inactive until a fresh snapshot", async () => {
  const job = file("downloading");
  const p = await toolbar([job]);
  await click(p.toggle);
  const row = p.rows[0], button = row.querySelector("button");
  const saved = p.state.queue;
  p.state.queue = { ok: false, code: "queue", error: "private host detail" };
  await nextRead(p, 2000);
  assert.equal(p.rows[0], row);
  assert.equal(row.dataset.state, "downloading");
  assert.equal(button.disabled, true);
  assert.match(p.note.textContent, /last update.*Retrying/);
  assert.doesNotMatch(p.note.textContent, /private/);
  await click(button);
  assert.equal(p.native.some(m => m.action === "control"), false);
  job.status = "paused";
  p.state.queue = saved;
  await nextRead(p, 1000);
  assert.equal(p.rows[0], row);
  assert.equal(button.disabled, false);
  assert.equal(button.textContent, "Resume");
  assert.equal(p.note.textContent, "");
  assert.equal(p.timers.size, 0);
});

test("read retries are bounded, manual refresh recovers and Back cancels pending retries", async () => {
  const p = await toolbar([file("paused")]);
  const saved = p.state.queue;
  p.state.queue = null;
  await click(p.toggle);
  await nextRead(p, 1000);
  await nextRead(p, 2000);
  assert.equal(p.timers.size, 0);
  assert.equal(p.native.filter(m => m.action === "queue").length, 3);
  assert.match(p.note.textContent, /Try Refresh/);
  assert.equal(p.refresh.disabled, false);
  p.state.queue = saved;
  await click(p.refresh);
  assert.equal(p.rows.length, 1);
  p.state.queue = null;
  await click(p.refresh);
  const [[retry]] = p.timers;
  await click(p.toggle);
  await retry();
  assert.equal(p.rows.length, 0);
  assert.equal(p.native.at(-1).action, "overview");
  assert.equal(p.native.filter(m => m.action === "queue").length, 5);
});

test("a failed read after a control never repeats the command or drops its warning", async () => {
  const job = file("failed");
  const p = await toolbar([job]);
  await click(p.toggle);
  const saved = p.state.queue;
  p.state.control = null;
  p.state.queue = null;
  await click(p.rows[0].querySelector("button"));
  assert.match(p.note.textContent, /didn’t confirm.*Retrying/);
  await nextRead(p, 1000);
  job.status = "connecting";
  p.state.queue = saved;
  await nextRead(p, 2000);
  assert.equal(p.rows[0].dataset.state, "connecting");
  assert.match(p.note.textContent, /didn’t confirm/);
  assert.equal(p.native.filter(m => m.action === "control").length, 1);
});

test("a lost summary is retried without fetching filenames or polling indefinitely", async () => {
  const p = await toolbar();
  const saved = p.state.overview;
  p.state.overview = null;
  await nextRead(p, 2000);
  assert.equal(p.e.activity.hidden, false);
  p.state.overview = saved;
  saved.activity.percent = 62;
  await nextRead(p, 1000);
  assert.match(p.e["active-rate"].textContent, /62%/);
  p.state.overview = null;
  await nextRead(p, 2000);
  await nextRead(p, 1000);
  await nextRead(p, 2000);
  assert.equal(p.e.activity.hidden, true);
  assert.equal(p.timers.size, 0);
  assert.ok(p.native.every(m => ["ping", "overview"].includes(m.action)));
});

test("hiding the toolbar invalidates late reads and stops polling until the next explicit view", async () => {
  const p = await toolbar([file("downloading")]);
  await click(p.toggle);
  let release;
  p.state.queue = new Promise(resolve => { release = resolve; });
  const [[poll, delay]] = p.timers;
  assert.equal(delay, 2000);
  const pending = poll();
  p.document.hidden = true;
  p.document.visibilitychange();
  assert.equal(p.rows.length, 0);
  assert.ok(p.e.queue.hidden);
  release({ ok: true, queue: { items: [file("paused")], more: false } });
  await pending;
  assert.equal(p.rows.length, 0);
  assert.equal(p.timers.size, 0);
  p.document.hidden = false;
  p.document.visibilitychange();
  await turn();
  assert.deepEqual(p.native.map(m => m.action), ["ping", "overview", "queue", "queue", "overview"]);
});

test("an in-flight poll cannot undo a command, and a missing confirmation never triggers a replay", async () => {
  const job = file("downloading");
  const p = await toolbar([job]);
  await click(p.toggle);
  let release;
  p.state.queue = new Promise(resolve => { release = resolve; });
  const [[poll]] = p.timers;
  const pending = poll();
  p.state.queue = { ok: true, queue: { items: [{ ...job, status: "paused" }], more: false } };
  p.state.control = { ok: false, error: "private native diagnostic" };
  await click(p.rows[0].querySelector("button"));
  release({ ok: true, queue: { items: [job], more: false } });
  await pending;
  assert.match(p.note.textContent, /didn’t confirm/);
  assert.doesNotMatch(p.note.textContent, /private/);
  assert.equal(p.rows[0].dataset.state, "paused");
  assert.equal(p.native.filter(m => m.action === "control").length, 1);
  p.state.control = { ok: true, changed: false };
  p.state.queue.queue.items = [];
  await click(p.rows[0].querySelector("button"));
  assert.equal(p.rows.length, 0);
  assert.match(p.note.textContent, /already changed/);
  assert.equal(p.timers.size, 0);
});

test("queue details stay unavailable in private windows and on older bridges", async () => {
  for (const options of [{ incognito: true }, { ping: { controls: false } }]) {
    const p = await toolbar([], options);
    assert.ok(p.toggle.hidden);
    await click(p.toggle);
    await click(p.refresh);
    assert.deepEqual(p.native.map(m => m.action), ["ping", "overview"]);
    assert.equal(p.rows.length, 0);
    assert.ok(!p.e["open-queue"].hidden);
  }
});

test("a stopped app, empty queue and malformed results never produce an action button", async () => {
  const p = await toolbar([], { ping: { running: false } });
  assert.deepEqual(p.native, [{ action: "ping" }]);
  p.state.queue.queue = null;
  await click(p.toggle);
  assert.match(p.note.textContent, /closed/);
  assert.equal(p.e["queue-more"].hidden, false);
  await click(p.e["queue-more"], false);
  assert.deepEqual(p.native.at(-1), { action: "queue" });
  await click(p.e["queue-more"]);
  assert.deepEqual(p.native.at(-1), { action: "show" });
  p.state.queue.queue = { items: [], more: false };
  await click(p.refresh);
  assert.match(p.note.textContent, /No active/);
  const job = file("paused");
  for (const items of [
    [file("paused", { id: "private" })], [file("completed")], [file("scheduled")], [file("constructor")],
    [file("failed", { name: "C:\\private\\item.zip" })], [file("failed", { done: -1 })],
    [job, job], Array.from({ length: 25 }, () => file("queued")),
  ]) {
    p.state.queue.queue.items = items;
    await click(p.refresh);
    assert.match(p.note.textContent, /Couldn’t read/);
    assert.equal(p.rows.length, 0);
    assert.equal(p.timers.size, 0);
  }
  assert.deepEqual(p.native.slice(0, 3).map(m => m.action), ["ping", "queue", "show"]);
  assert.ok(p.native.slice(3).every(m => m.action === "queue"));
});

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
