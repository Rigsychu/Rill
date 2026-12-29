"use strict";

const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const { runInNewContext } = require("node:vm");

const window = {};
for (const name of ["filter.js", "stats.js"]) {
  const filename = join(__dirname, "../ui", name);
  runInNewContext(readFileSync(filename, "utf8"), { window, URL }, { filename });
}
const { history, breakdown } = window.RillStats;
const plain = (value) => JSON.parse(JSON.stringify(value));
const now = new Date(2026, 0, 3, 14, 30).getTime();
const ago = (days) => new Date(2026, 0, 3 - days).getTime();
const categories = Object.freeze({ documents: "Documents", video: "Videos", other: "Other" });
const job = (fields = {}) => Object.freeze({
  status: "completed", category: "documents", created: ago(120), finished: now,
  done: 1024, total: 1024, url: "https://example.test/report", ...fields,
});

test("the standalone script exposes a frozen API without requiring a DOM or native bridge", () => {
  assert.deepEqual(Object.keys(window), ["RillList", "RillStats"]);
  assert.ok(Object.isFrozen(window.RillStats));
  assert.equal(typeof window.RillStats.open, "function");
  assert.deepEqual(plain(breakdown([], categories)), { status: [], types: [], sources: [] });
  const empty = history([], 30, now);
  assert.equal(empty.days.length, 30);
  assert.ok(empty.days.every((d) => !d.count && !d.bytes && !d.missing));
});

test("the empty-state hint only suggests a wider period when that period can show a completion", () => {
  assert.equal(history([job({ finished: ago(89) })], 7, now).earlier, true);
  assert.equal(history([job({ finished: ago(90) })], 30, now).earlier, false);
  assert.equal(history([job({ finished: ago(7), status: "failed" })], 7, now).earlier, false);
  assert.equal(history([job({ finished: ago(89) })], 90, now).earlier, false);
});

test("each range includes today, starts at local midnight and uses finish times across the year boundary", () => {
  for (const period of [7, 30, 90]) {
    const start = ago(period - 1);
    const jobs = Object.freeze([
      job({ finished: start - 1 }), job({ finished: start }),
      job({ finished: ago(1) - 1 }), job({ finished: ago(1) }),
      job({ finished: ago(0) }), job({ finished: now }), job({ finished: now + 1 }),
      job({ status: "downloading", done: 800 }), job({ status: "failed" }),
    ]);
    const result = history(jobs, period, now);
    assert.equal(result.count, 5);
    assert.equal(result.bytes, 5 * 1024);
    assert.equal(result.undated, 1);
    assert.equal(result.days.length, period);
    assert.equal(result.days[0].date, start);
    assert.equal(result.days.at(-1).date, ago(0));
    assert.equal(result.days[0].count, 1);
    assert.deepEqual(Array.from(result.days.slice(-3), (d) => d.count), [1, 1, 2]);
    assert.equal(result.days.reduce((n, d) => n + d.bytes, 0), result.bytes);
  }
});

test("spring forward and fall back have one bucket per local date, including both repeated hours", () => {
  const saved = process.env.TZ;
  try {
    process.env.TZ = "America/New_York";
    for (const [month, day, hours] of [[2, 8, 23], [10, 1, 25]]) {
      const start = new Date(2026, month, day).getTime();
      const next = new Date(2026, month, day + 1).getTime();
      assert.equal((next - start) / 3600000, hours);
      const result = history([start - 1, start, start + 5400000, start + 9000000, next - 1, next]
        .map((finished) => job({ finished })), 7, next);
      assert.deepEqual(Array.from(result.days.slice(-3), (d) => d.count), [1, 4, 1]);
      assert.equal(new Set(result.days.map((d) => d.date)).size, 7);
    }
  } finally {
    if (saved === undefined) delete process.env.TZ;
    else process.env.TZ = saved;
  }
});

test("invalid dates, unknown sizes and empty downloads are distinct; stale partial data never contributes", () => {
  const invalid = [null, undefined, NaN, 0, -1, String(now), Infinity].map((finished) => job({ finished }));
  const result = history([
    ...invalid, job({ done: 0, total: 100 }), job({ done: undefined, total: 9 }),
    job({ done: NaN, total: null }), job({ done: -12, total: Infinity }),
    job({ done: 3, total: 90 }), job({ status: "paused", done: 1023 }),
    job({ status: "scheduled", finished: null }),
  ], 7, now);
  assert.equal(result.undated, invalid.length);
  assert.equal(result.count, 5);
  assert.equal(result.missing, 2);
  assert.equal(result.bytes, 12);
  assert.deepEqual(plain(result.days.at(-1)), { date: ago(0), count: 5, bytes: 12, missing: 2 });
});

test("breakdowns include all retained jobs, with the queue's same active states and category fallback", () => {
  const states = ["connecting", "downloading", "retrying", "verifying", "pausing",
    "completed", "failed", "paused", "queued", "scheduled"];
  const jobs = Object.freeze(states.map((status, i) => job({
    status, finished: ago(100), category: i < 6 ? "video" : i < 9 ? "documents" : "__proto__",
  })));
  const { status, types, sources } = breakdown(jobs, categories);
  assert.equal(history(jobs, 90, now).count, 0);
  assert.deepEqual(Object.fromEntries(status), { active: 5, completed: 1, failed: 1, paused: 1, queued: 1, scheduled: 1 });
  assert.deepEqual(plain(types), [["video", 6], ["documents", 3], ["other", 1]]);
  assert.deepEqual(plain(sources), [["example.test", 10]]);
});

test("source names exclude credentials, ports, paths, magnet data, tracker URLs and malformed links", () => {
  const jobs = [
    job({ url: "https://private:token@CDN.example.test:8443/secret?key=private#fragment" }),
    job({ url: "http://cdn.example.test./another" }),
    job({ url: "magnet:?xt=urn:btih:private&tr=https://tracker.test/secret" }),
    job({ url: "https://private.tracker.test/secret", torrent: { private: true } }),
    job({ url: "file://private.example.test/secret" }), job({ url: "bad-token" }),
    job({ url: "https://[::1]:1234/private" }),
  ];
  const report = breakdown(jobs, categories);
  assert.deepEqual(Object.fromEntries(report.sources), {
    "cdn.example.test": 2, BitTorrent: 2, "Unknown source": 2, "[::1]": 1,
  });
  assert.doesNotMatch(JSON.stringify(report), /secret|private|token|tracker|fragment|8443|1234/i);
});

test("many sources are ranked and rolled up without losing counts; cleared entries disappear", () => {
  const jobs = Array.from({ length: 2000 }, (_, i) => job({ url: "https://host" + i + ".test/private" }));
  jobs.push(job(), job(), job());
  const { sources } = breakdown(jobs, categories);
  assert.equal(sources.length, 5);
  assert.deepEqual(plain(sources[0]), ["example.test", 3]);
  assert.deepEqual(plain(sources.at(-1)), ["Other sources", 1997]);
  assert.equal(sources.reduce((n, [, count]) => n + count, 0), jobs.length);
  assert.equal(history(jobs, 30, now).count, 2003);
  assert.equal(history([], 30, now).count, 0);
  assert.equal(breakdown([], categories).sources.length, 0);
});
