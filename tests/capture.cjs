"use strict";

const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const { runInNewContext } = require("node:vm");

const filename = join(__dirname, "../extension/capture.js");
const script = readFileSync(filename, "utf8");
const routes = readFileSync(join(__dirname, "../extension/routes.js"), "utf8");
const preferenceKeys = ["capture", "captureMinMB", "rememberSourcePages"];
const turn = () => new Promise(resolve => setImmediate(resolve));
const never = () => new Promise(() => {});
const fail = async () => { throw new Error("Unavailable"); };

function worker(changes = {}, { store = false, ping = () => ({ ok: true, source_pages: true }) } = {}) {
  const item = {
    id: 31, state: "in_progress", danger: "safe", incognito: false, paused: false,
    url: "https://example.org/get", finalUrl: "https://cdn.example.org/a%2Fb?sig=a%2Bb+c&k=2&k=1",
    referrer: "https://example.org/private?session=secret", filename: "C:\\Private\\Video demo.avi",
    totalBytes: 9_000_000_000, bytesReceived: 1234, fileSize: -1, ...changes,
  };
  const prefs = {};
  const calls = [];
  const messages = [];
  const badges = [];
  const titles = [];
  const timers = new Set();
  let created, changed;
  const session = {};
  const chrome = {
    extension: { inIncognitoContext: false },
    contextMenus: { async update() {} },
    storage: { session: {
      async get() { return {...session}; },
      async remove(k) { delete session[k]; },
      async set(value) {Object.assign(session,value);},
    }, local: {
      async get(key) { calls.push(["get", structuredClone(key)]); return { ...prefs }; },
    } },
    action: {
      async setBadgeText({ text }) { badges.push(text); },
      async setTitle({ title }) { titles.push(title); },
    },
    downloads: {
      onCreated: { addListener(listener) { assert.equal(created, undefined); created = listener; } },
      onChanged: { addListener(listener) { changed = listener; } },
      async search({ id }) {
        calls.push(["search", id]);
        return item.id === id ? [{ ...item }] : [];
      },
      async pause(id) { calls.push(["pause", id]); item.paused = true; },
      async resume(id) { calls.push(["resume", id]); item.paused = false; },
      async cancel(id) {
        calls.push(["cancel", id]);
        item.state = "interrupted";
        item.error = "USER_CANCELED";
      },
      async erase(query) { calls.push(["erase", query]); },
    },
    runtime: {
      async sendNativeMessage(host, message) {
        calls.push(["send", host]);
        messages.push(structuredClone(message));
        return message.action === "ping" ? ping() : { ok: true };
      },
    },
  };
  const controls = runInNewContext(routes + "\n" + script + "\nRillCapture", {
    chrome, URL, TextEncoder, ...(store ? { RILL_STORE_BUILD: true } : {}),
    setTimeout(fn, ms) {
      const timer = { fn, ms };
      timers.add(timer);
      return timer;
    },
    clearTimeout(timer) { timers.delete(timer); },
  }, { filename });
  assert.equal(typeof created, "function", "must register synchronously on worker startup");
  return {
    item, prefs, chrome, calls, messages, badges, titles, timers, controls, session,
    emit: (snapshot = item) => created({ ...snapshot }),
    change: delta => changed({ id: item.id, ...delta }),
    actions: () => calls.map(([name]) => name).filter(name => !["get", "search"].includes(name)),
    async expire() {
      await turn();
      assert.equal(timers.size, 1);
      const [timer] = timers;
      assert.ok(timer.ms > 0 && timer.ms < 30_000);
      timer.fn();
    },
  };
}

test("capture size skips small and unknown files without consuming a one-shot exception", async () => {
  for (const totalBytes of [-1, 0, undefined, 1048575, Infinity]) {
    const w = worker({ totalBytes });
    w.prefs.captureMinMB = 1;
    w.session.keepNext = true;
    await w.emit();
    assert.deepEqual(w.actions(), []);
    assert.equal(w.session.keepNext, true);
  }
  const w = worker({ totalBytes: 1048576 });
  w.prefs.captureMinMB = 1;
  await w.emit();
  assert.deepEqual(w.actions(), ["pause", "send", "cancel"]);
});

test("the capture size is checked again when Chrome updates a paused item", async () => {
  const w = worker({ totalBytes: 20 * 1024 ** 2 });
  w.prefs.captureMinMB = 10;
  const pause = w.chrome.downloads.pause;
  w.chrome.downloads.pause = async id => {
    await pause(id);
    w.item.totalBytes = 5 * 1024 ** 2;
  };
  await w.emit();
  assert.deepEqual(w.actions(), ["pause", "resume"]);
});

test("default capture pauses first, sends only the permitted fields and waits for durable success", async () => {
  const w = worker();
  const reply = Promise.withResolvers();
  const send = w.chrome.runtime.sendNativeMessage;
  w.chrome.runtime.sendNativeMessage = async (...args) => {
    await send(...args);
    return reply.promise;
  };
  const done = w.emit();
  await turn();
  assert.equal(w.item.paused, true);
  assert.deepEqual(w.calls, [
    ["get", preferenceKeys], ["search", 31], ["pause", 31], ["get", preferenceKeys],
    ["search", 31], ["send", "com.rill.downloads"],
  ]);
  assert.deepEqual(w.messages, [{
    action: "capture", url: w.item.finalUrl, original: w.item.url, name: "Video demo.avi", size: 9_000_000_000,
  }]);
  reply.resolve({ ok: true });
  await done;
  assert.deepEqual(w.calls.slice(6), [["search", 31], ["cancel", 31]]);
  assert.deepEqual(w.badges, [""]);
  assert.equal(w.timers.size, 0);
});

test("remembering requires explicit consent before and after pausing, including when a setting changes", async () => {
  for (const [before, after] of [[false, true], [true, false], [1, 1], ["true", "true"], [null, null]]) {
    const w = worker();
    w.prefs.rememberSourcePages = before;
    const pause = w.chrome.downloads.pause;
    w.chrome.downloads.pause = async id => {
      await pause(id);
      w.prefs.rememberSourcePages = after;
    };
    await w.emit();
    assert.deepEqual(w.messages.map(m => m.action), ["capture"]);
    assert.ok(!Object.hasOwn(w.messages[0], "source_page"));
  }
});

test("only the latest referrer goes to a capable host, without its query or fragment", async () => {
  const w = worker({ referrer: "" }, { ping() {
    w.item.referrer = "HTTP://Example.Org:80/pages/../@release/%2F?key=private#section";
    return { ok: true, source_pages: true };
  } });
  w.prefs.rememberSourcePages = true;
  const pause = w.chrome.downloads.pause;
  w.chrome.downloads.pause = async id => {
    await pause(id);
    w.item.referrer = "https://example.org/earlier";
  };
  await w.emit();
  assert.deepEqual(w.actions(), ["pause", "send", "send", "cancel"]);
  assert.deepEqual(w.messages, [{ action: "ping" }, {
    action: "capture", url: w.item.finalUrl, original: w.item.url, name: "Video demo.avi", size: w.item.totalBytes,
    source_page: "http://example.org/@release/%2F",
  }]);
  assert.deepEqual(w.session, {});
  assert.equal(w.timers.size, 0);
});

test("invalid or file-equivalent referrers never prompt a ping and leave ordinary captures intact", async () => {
  for (const referrer of [
    null, undefined, false, "", "/local", "about:blank", "moz-extension://abc/page", "file:///a",
    "blob:https://example.org/id", "ftp://example.org/page", "https:example.org/", "https:///example.org/",
    "https://@example.org/", "https://user:pass@example.org/", "https://:pass@example.org/",
    "https://example.org\\@other.org/", "https://example.org/a\\b", "https://example.org:99999/",
    "https://exa\nmple.org/", "https://example.org/?x=\0", "https://example.org/#\x7f", "https://example.org/\x85",
    "https://example.org/get", "https://EXAMPLE.org:443/other/../get?different#fragment",
    "https://cdn.example.org/a%2Fb", "https://cdn.example.org/a%2Fb?token=different#section",
    "https://cdn.example.org/a%2fb?other", "https://example.org/%67et?key=other",
  ]) {
    const w = worker({ referrer });
    w.prefs.rememberSourcePages = true;
    await w.emit();
    assert.deepEqual(w.messages.map(m => m.action), ["capture"], String(referrer));
    assert.ok(!Object.hasOwn(w.messages[0], "source_page"));
    assert.equal(w.actions().at(-1), "cancel");
  }
});

test("the raw and serialized page must each fit in 8192 UTF-8 bytes", async () => {
  const limit = "https://example.org/".padEnd(8192, "a");
  for (const referrer of [limit, limit + "x", "https://example.org/?q=" + "é".repeat(4100),
    "https://example.org/" + "é".repeat(1400)]) {
    const w = worker({ referrer, finalUrl: "" });
    w.prefs.rememberSourcePages = true;
    await w.emit();
    const message = w.messages.at(-1);
    assert.equal(message.action, "capture");
    if (referrer === limit) assert.equal(message.source_page, limit);
    else assert.ok(!Object.hasOwn(message, "source_page"));
  }
});

test("private, extension-initiated, excluded and skipped downloads never trigger a capability check", async () => {
  for (const fields of [{ incognito: true }, { byExtensionId: "other" }, { byExtensionName: "Other" },
    { referrer: "chrome-extension://abc/file" }, { danger: "uncommon" }, { referrer: "https://www.youtube.com/watch?v=id" },
    { url: "https://youtu.be/file" }, { finalUrl: "https://media.googlevideo.com/file" }]) {
    const w = worker(fields, { store: true });
    w.prefs.rememberSourcePages = true;
    await w.emit();
    assert.deepEqual(w.calls, []);
  }
  const w = worker();
  w.prefs.rememberSourcePages = true;
  w.chrome.extension.inIncognitoContext = true;
  await w.emit();
  assert.deepEqual(w.calls, []);
  w.chrome.extension.inIncognitoContext = false;
  w.session.keepNext = true;
  await w.emit();
  assert.deepEqual(w.actions(), []);
});

test("older, unavailable and malformed ping replies fall back to a single unchanged capture", async () => {
  for (const ping of [fail, () => null, () => ({ ok: true }), () => ({ ok: false, source_pages: true }),
    () => ({ ok: true, source_pages: "true" }), () => ({ ok: true, source_pages: false }), never]) {
    const w = worker({}, { ping });
    w.prefs.rememberSourcePages = true;
    const pending = w.emit();
    if (ping === never) await w.expire();
    await pending;
    assert.deepEqual(w.messages, [{ action: "ping" }, {
      action: "capture", url: w.item.finalUrl, original: w.item.url, name: "Video demo.avi", size: w.item.totalBytes,
    }]);
    assert.deepEqual(w.badges, [""]);
    assert.deepEqual(w.actions(), ["pause", "send", "send", "cancel"]);
    assert.equal(w.timers.size, 0);
  }
});

test("changes while pinging can revoke consent, invalidate the page or cancel a handoff", async () => {
  for (const change of ["opt-out", "same-file", "capture", "excluded", "resume"]) {
    const w = worker({}, { store: true, ping() {
      if (change === "opt-out") w.prefs.rememberSourcePages = false;
      if (change === "same-file") w.item.referrer = w.item.finalUrl;
      if (change === "capture") w.prefs.capture = false;
      if (change === "excluded") w.item.referrer = "https://youtu.be/file";
      if (change === "resume") w.change({ paused: { current: false } });
      return { ok: true, source_pages: true };
    } });
    w.prefs.rememberSourcePages = true;
    await w.emit();
    if (change === "opt-out" || change === "same-file") {
      assert.deepEqual(w.messages.map(m => m.action), ["ping", "capture"]);
      assert.ok(!Object.hasOwn(w.messages[1], "source_page"));
    } else {
      assert.deepEqual(w.messages, [{ action: "ping" }]);
      assert.deepEqual(w.actions(), change === "resume" ? ["pause", "send"] : ["pause", "send", "resume"]);
    }
  }
});

test("simultaneous captures share only the pending ping, never pages or stale capabilities", async () => {
  const handshake = Promise.withResolvers();
  let reply = handshake.promise;
  const w = worker({}, { ping: () => reply });
  w.prefs.rememberSourcePages = true;
  const items = [0, 1, 2].map(id => ({
    ...w.item, id, filename: String(id), referrer: "https://example.org/page/" + id + "?private",
  }));
  const { downloads } = w.chrome;
  downloads.search = async ({ id }) => [{ ...items[id] }];
  downloads.pause = async id => { items[id].paused = true; };
  downloads.cancel = async id => { items[id].state = "interrupted"; };
  const pending = Promise.all([w.emit(items[0]), w.emit(items[1])]);
  await turn();
  assert.deepEqual(w.messages, [{ action: "ping" }]);
  handshake.resolve({ ok: true, source_pages: true });
  await pending;
  assert.deepEqual(w.messages.slice(1).map(m => [m.name, m.source_page]).sort(), [
    ["0", "https://example.org/page/0"], ["1", "https://example.org/page/1"],
  ]);
  reply = { ok: true };
  await w.emit(items[2]);
  assert.deepEqual(w.messages.map(m => m.action), ["ping", "capture", "capture", "ping", "capture"]);
  assert.ok(!Object.hasOwn(w.messages.at(-1), "source_page"));
});

test("a lost confirmation after a successful ping never replays capture without its page", async () => {
  const w = worker();
  w.prefs.rememberSourcePages = true;
  const send = w.chrome.runtime.sendNativeMessage;
  w.chrome.runtime.sendNativeMessage = async (host, message) => {
    const reply = await send(host, message);
    return message.action === "ping" ? reply : never();
  };
  const pending = w.emit();
  await w.expire();
  await pending;
  await w.emit();
  assert.deepEqual(w.messages.map(m => m.action), ["ping", "capture"]);
  assert.equal(w.messages[1].source_page, "https://example.org/private");
  assert.deepEqual(w.actions(), ["pause", "send", "send", "resume"]);
  assert.deepEqual(w.badges, ["!"]);
});

test("uses the paused snapshot, including late filename, size and redirect changes", async () => {
  const w = worker({ url: "http://example.org/file", filename: "", finalUrl: "", totalBytes: -1 });
  w.prefs.capture = true;
  const url = "http://[::1]:8000/@file?token=%2F+%3D&email=a@b";
  w.chrome.downloads.pause = async () => {
    Object.assign(w.item, { paused: true, filename: "/private/東京.txt", totalBytes: 5000, finalUrl: url });
  };
  await w.emit();
  assert.deepEqual(w.messages, [{ action: "capture", url, original: w.item.url, name: "東京.txt", size: 5000 }]);
});

test("an HTTPS transfer redirected to HTTP stays with the browser", async () => {
  const w = worker({finalUrl:"http://example.org/file"});
  await w.emit();
  assert.deepEqual(w.messages, []);
  assert.equal(w.item.paused,false);
  assert.equal(w.calls.length,0);
});

test("uses the original address and empty leaf when Chrome has no redirect or filename", async () => {
  for (const totalBytes of [undefined, -1, 0, NaN, Infinity, 5000.5, 2 ** 53]) {
    const w = worker({ filename: "", finalUrl: "", totalBytes, fileSize: 999 });
    await w.emit();
    assert.deepEqual(w.messages, [{ action: "capture", url: w.item.url, name: "", size: null }]);
  }
});

test("opt-out and invalid preferences leave Chrome alone", async () => {
  for (const capture of [false, "false", null, 0, 1]) {
    const w = worker();
    w.prefs.capture = capture;
    await w.emit();
    assert.deepEqual(w.calls, [["get", preferenceKeys]]);
    assert.deepEqual(w.badges, []);
  }
});

test("skips private, unsafe, paused, extension-initiated, invalid and finished items", async () => {
  for (const changes of [
    { id: -1 }, { id: null }, { incognito: true }, { incognito: undefined }, { paused: true },
    { byExtensionId: "other-id" }, { byExtensionName: "Other" }, { referrer: "chrome-extension://abc/a" },
    { danger: "file" }, { danger: "accepted" }, { danger: "asyncScanning" }, { danger: undefined },
    { state: "complete" }, { state: "interrupted" }, { endTime: "2026-01-01T00:00:00Z" },
    { error: "USER_CANCELED" }, { totalBytes: 1234 }, { totalBytes: 100 },
  ]) {
    const w = worker(changes);
    await w.emit();
    assert.deepEqual(w.calls, [], JSON.stringify(changes));
  }
});

test("rejects unsupported or credentialed addresses at either end of a redirect", async () => {
  for (const address of [
    "blob:https://example.org/id", "data:,text", "file:///a", "ftp://example.org/a", "about:blank",
    "https://user:password@example.org/", "http://@example.org/", "https://:@example.org/",
    "http://user@example.org/", "https://exa\nmple.org/a", "https://example.org\\@other.org/",
    "https:///example.org", "https://:invalid/", "http://bad host/", "https://example.org:99999/",
  ]) {
    for (const key of ["url", "finalUrl"]) {
      const w = worker({ [key]: address });
      await w.emit();
      assert.deepEqual(w.calls, [], key + " " + address);
    }
  }
});

test("rechecks for a user pause, disappearance or completion while reading the preference", async () => {
  for (const changes of [{ paused: true }, { state: "complete" }, { id: 99 }, { danger: "file" }]) {
    const w = worker();
    const event = { ...w.item };
    Object.assign(w.item, changes);
    await w.emit(event);
    assert.deepEqual(w.actions(), []);
  }
});

test("a pause that lost a race never causes delivery, cancellation or an unwanted resume", async () => {
  for (const changes of [
    { state: "complete" }, { state: "interrupted" }, { paused: false }, { id: 99 },
  ]) {
    const w = worker();
    const pause = w.chrome.downloads.pause;
    w.chrome.downloads.pause = async id => { await pause(id); Object.assign(w.item, changes); };
    await w.emit();
    assert.deepEqual(w.actions(), ["pause"]);
  }
});

test("undoes our own pause if capture was disabled or the item became ineligible", async () => {
  for (const changes of [null, { danger: "file" }, { finalUrl: "https://user@host.test/" }]) {
    const w = worker();
    const pause = w.chrome.downloads.pause;
    w.chrome.downloads.pause = async id => {
      await pause(id);
      if (changes) Object.assign(w.item, changes);
      else w.prefs.capture = false;
    };
    await w.emit();
    assert.deepEqual(w.actions(), ["pause", "resume"]);
    assert.equal(w.item.paused, false);
  }
});

test("rejected, malformed and missing replies resume Chrome and show a generic error", async () => {
  for (const reply of [null, undefined, {}, { ok: false, error: "private" }, { ok: 1 }, { ok: "true" }]) {
    const w = worker();
    w.chrome.runtime.sendNativeMessage = async () => reply;
    await w.emit();
    assert.deepEqual(w.actions(), ["pause", "resume"]);
    assert.deepEqual(w.badges, ["!"]);
    assert.equal(w.item.paused, false);
    assert.equal(w.timers.size, 0);
  }
});

test("API errors never cause a handoff without a confirmed pause or cancellation without success", async () => {
  for (const stage of ["read", "pause", "lookup", "native", "cancel"]) {
    const w = worker();
    const { storage, downloads, runtime } = w.chrome;
    if (stage === "read") storage.local.get = fail;
    if (stage === "pause") downloads.pause = fail;
    if (stage === "lookup") {
      const search = downloads.search;
      downloads.search = query => w.item.paused ? fail() : search(query);
    }
    if (stage === "native") runtime.sendNativeMessage = fail;
    if (stage === "cancel") downloads.cancel = fail;
    await w.emit();
    const expected = stage === "cancel" ? ["pause", "send", "resume"] :
      ["lookup", "native"].includes(stage) ? ["pause", "resume"] : [];
    assert.deepEqual(w.actions(), expected, stage);
    assert.deepEqual(w.badges, ["!"]);
    assert.equal(w.item.paused, false);
    assert.equal(w.timers.size, 0);
  }
});

test("a failing badge and a synchronous native error cannot strand the original", async () => {
  const w = worker();
  w.chrome.action.setBadgeText = fail;
  w.chrome.runtime.sendNativeMessage = () => { throw new Error("Host missing"); };
  await w.emit();
  assert.deepEqual(w.actions(), ["pause", "resume"]);
});

test("rechecks the same paused download after success and respects user actions during failure", async () => {
  for (const ok of [true, false]) {
    for (const changes of [
      { paused: false }, { state: "interrupted" }, { state: "complete" }, { id: 99 },
      { finalUrl: "https://example.org/changed" }, { danger: "uncommon" },
    ]) {
      const w = worker();
      w.chrome.runtime.sendNativeMessage = async () => {
        Object.assign(w.item, changes);
        return { ok };
      };
      await w.emit();
      const release = changes.finalUrl || changes.danger;
      assert.deepEqual(w.actions(), release ? ["pause", "resume"] : ["pause"]);
      assert.deepEqual(w.badges, ["!"]);
    }
  }
});

test("a resume followed by another pause hands control back to the user", async () => {
  for (const ok of [true, false]) {
    const w = worker();
    w.chrome.runtime.sendNativeMessage = async () => {
      w.change({ paused: { previous: true, current: false } });
      w.change({ paused: { previous: false, current: true } });
      return { ok };
    };
    await w.emit();
    assert.deepEqual(w.actions(), ["pause"]);
    assert.equal(w.item.paused, true);
  }
});

test("another download changing state and the worker's own pause do not veto the handoff", async () => {
  const w = worker();
  const pause = w.chrome.downloads.pause;
  w.chrome.downloads.pause = async id => {
    await pause(id);
    w.change({ id: id + 1, paused: { current: false } });
    w.change({ paused: { previous: false, current: true } });
    w.change({ filename: { current: w.item.filename } });
  };
  await w.emit();
  assert.deepEqual(w.actions(), ["pause", "send", "cancel"]);
});

test("coalesces duplicate events while busy and after an ambiguous native outcome", async () => {
  const w = worker();
  const event = { ...w.item };
  const reply = Promise.withResolvers();
  const send = w.chrome.runtime.sendNativeMessage;
  w.chrome.runtime.sendNativeMessage = async (...args) => {
    await send(...args);
    return reply.promise;
  };
  const done = w.emit(event);
  await w.emit(event);
  await turn();
  assert.deepEqual(w.actions(), ["pause", "send"]);
  await w.expire();
  await done;
  assert.deepEqual(w.actions(), ["pause", "send", "resume"]);
  assert.deepEqual(w.badges, ["!"]);
  assert.equal(w.timers.size, 0);
  reply.resolve({ ok: true });
  await turn();
  await w.emit(event);
  assert.deepEqual(w.actions(), ["pause", "send", "resume"]);

  // A deliberate second download of the same address gets its own transfer.
  w.item.id++;
  await w.emit();
  assert.deepEqual(w.actions().slice(3), ["pause", "send", "cancel"]);
  assert.deepEqual(w.badges, ["!", ""]);
});

test("interleaved downloads of the same URL keep their own outcomes and pause ownership", async () => {
  const w = worker();
  const items = Array.from({ length: 48 }, (_, id) => ({ ...w.item, id, filename: String(id) }));
  const replies = items.map(() => Promise.withResolvers());
  const sent = [];
  const cancelled = [];
  const resumed = [];
  const { downloads, runtime } = w.chrome;
  downloads.search = async ({ id }) => [{ ...items[id] }];
  downloads.pause = async id => { items[id].paused = true; };
  downloads.cancel = async id => { cancelled.push(id); };
  downloads.resume = async id => { resumed.push(id); };
  runtime.sendNativeMessage = async (_, { name }) => {
    sent.push(Number(name));
    return replies[Number(name)].promise;
  };
  const pending = items.flatMap(item => [w.emit(item), w.emit(item)]);
  await turn();
  const byId = (a, b) => a - b;
  assert.deepEqual(sent.sort(byId), items.map(item => item.id));
  for (let id = items.length - 1; id >= 0; id--) {
    if (id % 3 === 2) {
      items[id].paused = false;
      w.change({ id, paused: { previous: true, current: false } });
    }
    replies[id].resolve({ ok: id % 3 !== 1 });
  }
  await Promise.all(pending);
  assert.deepEqual(cancelled.sort(byId), sent.filter(id => id % 3 === 0));
  assert.deepEqual(resumed.sort(byId), sent.filter(id => id % 3 === 1));
  assert.equal(w.timers.size, 0);
});

test("bounds storage and lookup stalls without pausing Chrome", async () => {
  for (const stage of ["read", "search"]) {
    const w = worker();
    if (stage === "read") w.chrome.storage.local.get = never;
    else w.chrome.downloads.search = never;
    const done = w.emit();
    await w.expire();
    await done;
    assert.deepEqual(w.actions(), []);
    assert.deepEqual(w.badges, ["!"]);
    assert.equal(w.timers.size, 0);
  }
});

test("recovers both an unacknowledged pause and one that took effect after the deadline", async () => {
  for (const applied of [true, false]) {
    const w = worker();
    const paused = Promise.withResolvers();
    w.chrome.downloads.pause = () => {
      w.item.paused = applied;
      return paused.promise;
    };
    const done = w.emit();
    await w.expire();
    await done;
    assert.equal(w.item.paused, false);
    if (!applied) w.item.paused = true;
    paused.resolve();
    await turn();
    assert.equal(w.item.paused, false);
    assert.deepEqual(w.actions(), ["resume"]);
    assert.deepEqual(w.badges, ["!"]);
    assert.equal(w.timers.size, 0);
  }
});

test("bounds failed cancellation and recovery, preserving history even on an ambiguous result", async () => {
  for (const stage of ["cancel", "resume", "cancel-completed"]) {
    const w = worker();
    if (stage === "resume") {
      w.chrome.runtime.sendNativeMessage = fail;
      w.chrome.downloads.resume = never;
    } else {
      w.chrome.downloads.cancel = () => {
        if (stage === "cancel-completed") w.item.state = "complete";
        return never();
      };
    }
    const done = w.emit();
    await w.expire();
    await done;
    assert.deepEqual(w.actions(), stage === "resume" ? ["pause"] :
      stage === "cancel" ? ["pause", "send", "resume"] : ["pause", "send"]);
    assert.equal(w.badges.at(-1), "!");
    assert.equal(w.timers.size, 0);
  }
});

test("browser-only files resume without an error badge", async () => {
  const w = worker();
  w.chrome.runtime.sendNativeMessage = async () => ({ok:false,keep:true});
  await w.emit();
  assert.deepEqual(w.actions(), ["pause", "resume"]);
  assert.deepEqual(w.badges, []);
  assert.equal(w.item.paused,false);
});

test("a slow preflight explains Chrome's recovery without exposing the link or replaying it", async () => {
  for (const store of [false, true]) {
    const w = worker({}, { store });
    const send = w.chrome.runtime.sendNativeMessage;
    w.chrome.runtime.sendNativeMessage = async (...args) => {
      await send(...args);
      return { ok: false, keep: true, code: "capture-timeout", error: w.item.finalUrl };
    };
    await w.emit();
    await w.emit();
    assert.deepEqual(w.actions(), ["pause", "send", "resume"]);
    assert.equal(w.item.paused, false);
    assert.deepEqual(w.badges, ["!"]);
    assert.equal(w.titles.length, 1);
    assert.match(w.titles[0], /in time.*Chrome resumed/);
    assert.doesNotMatch(w.titles[0], /https|sig=|Video|example/);
    assert.deepEqual(w.session, {});

    w.item.id++;
    w.chrome.runtime.sendNativeMessage = send;
    await w.emit();
    assert.equal(w.titles.at(-1), "Rill");
    assert.equal(w.badges.at(-1), "");
  }
});

test("a failed resume or a user-owned pause never claims Chrome resumed", async () => {
  for (const takenBack of [true, false]) {
    const w = worker();
    w.chrome.runtime.sendNativeMessage = async () => {
      if (takenBack) w.change({ paused: { current: false } });
      return { ok: false, keep: true, code: "capture-timeout" };
    };
    w.chrome.downloads.resume = fail;
    await w.emit();
    assert.equal(w.titles.some(text => text.includes("resumed")), false);
  }
});

test("one exception is consumed once even when several downloads arrive together", async () => {
  const w = worker();
  await w.controls.oneShot(true);
  assert.equal(w.session.keepNext, true);
  const items = [1,2,3].map(id=>({...w.item,id}));
  w.chrome.downloads.search = async ({id}) => [{...items[id-1]}];
  w.chrome.downloads.pause = async id => { items[id-1].paused=true; };
  const canceled = [];
  w.chrome.downloads.cancel = async id => { canceled.push(id); };
  await Promise.all(items.map(item=>w.emit(item)));
  assert.deepEqual(canceled.sort(),[2,3]);
  assert.equal(w.session.keepNext, undefined);
  assert.equal(w.messages.length,2);
});

test("a one-shot exception can be canceled and does not affect ineligible files", async () => {
  const w = worker();
  await w.controls.oneShot(true);
  await w.emit({...w.item,incognito:true});
  assert.equal(w.session.keepNext,true);
  await w.controls.oneShot(false);
  await w.emit();
  assert.deepEqual(w.actions(),["pause","send","cancel"]);
});
