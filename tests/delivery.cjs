"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { runInNewContext } = require("node:vm");

const script = readFileSync(join(__dirname, "../extension/delivery.js"), "utf8");
const media = { action: "media", url: "https://x.com/sample/status/100", quality: "best" };

// Native ports and one-shot calls take different paths in Chrome. The clock
// here fires only when a fixture explicitly simulates an unresponsive host.
function fixture(answers) {
  const calls = [], closed = [], timers = new Map();
  function deliver(channel, host, request, success, failure) {
    assert.equal(host, "com.rill.downloads");
    const next = answers.shift();
    calls.push({ channel, request: structuredClone(request) });
    assert.ok(next, "Unexpected native exchange");
    if (next === "stall") return [...timers.values()].at(-1)();
    if (next instanceof Error) return failure(next);
    success(next);
  }
  const runtime = {
    sendNativeMessage(host, request) {
      return new Promise((ok, fail) => deliver("once", host, request, ok, fail));
    },
    connectNative(host) {
      let ok, fail;
      return {
        onMessage: { addListener(cb) { ok = cb; } },
        onDisconnect: { addListener(cb) { fail = cb; } },
        postMessage(request) {
          deliver("port", host, request, ok, error => {
            runtime.lastError = error;
            fail();
            delete runtime.lastError;
          });
        },
        disconnect() { closed.push(true); },
      };
    },
  };
  const send = runInNewContext(script + "\n;deliverToRill", {
    chrome: { runtime }, crypto,
    setTimeout(cb, ms) { const key = {ms}; timers.set(key, cb); return key; },
    clearTimeout(id) { timers.delete(id); },
  });
  return { send, calls, verify(channels) {
    assert.deepEqual(calls.map(c => c.channel), channels);
    assert.equal(closed.length, channels.filter(c => c === "port").length);
    assert.equal(answers.length, 0);
    assert.equal(timers.size, 0);
  }};
}

test("a lost second reply performs a final read and never starts a third download", async () => {
  for (const received of [true, false]) {
    const f = fixture([new Error("Disconnected"), { ok:true, received:false },
                       new Error("Disconnected"), { ok:true, received }]);
    assert.equal((await f.send(media)).ok, received);
    f.verify(["once", "port", "port", "once"]);
    const [first, read, retry, final] = f.calls.map(c => c.request);
    assert.deepEqual(first, retry);
    assert.deepEqual(read, {action:"receipt", delivery:first.delivery});
    assert.deepEqual(final, read);
  }
});

test("a stalled or malformed receipt closes the port and leaves the original alone", async () => {
  for (const answer of ["stall", {ok:true, received:0}, new Error("Disconnected")]) {
    const f = fixture(["stall", answer]);
    assert.equal((await f.send(media)).code, "unconfirmed");
    f.verify(["once", "port"]);
    assert.equal(f.calls[1].request.action, "receipt");
  }
});

test("setup errors, denied connections and outdated hosts have actionable, bounded results", async () => {
  for (const [answer, code] of [
    [new Error("Specified native messaging host not found. PRIVATE"), "setup"],
    [new Error("Access to the specified native messaging host is forbidden. PRIVATE"), "blocked"],
    [{ok:false, error:"Invalid native request"}, "update"],
  ]) {
    const f = fixture([answer]);
    const result = await f.send(media);
    assert.equal(result.code, code);
    assert.doesNotMatch(result.error, /PRIVATE/);
    f.verify(["once"]);
  }
});

test("separate gestures use independent IDs and other actions stay outside retry logic", async () => {
  const f = fixture([{ok:true}, {ok:true}]);
  assert.ok((await f.send(media)).ok);
  assert.ok((await f.send(media)).ok);
  assert.notEqual(f.calls[0].request.delivery, f.calls[1].request.delivery);
  for (const action of ["capture", "add", "overview", "receipt", "inspect"])
    assert.equal((await f.send({action})).ok, false);
  f.verify(["once", "once"]);
});
