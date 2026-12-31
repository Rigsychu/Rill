"use strict";

const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const { runInNewContext } = require("node:vm");

const window = {};
const filename = join(__dirname, "../ui/format.js");
runInNewContext(readFileSync(filename, "utf8"), { window, URL }, { filename });
const fmt = window.fmt;

test("classic script exposes just the frozen formatter API without a DOM", () => {
  assert.deepEqual(Object.keys(window), ["fmt"]);
  assert.ok(Object.isFrozen(fmt));
  assert.deepEqual(Object.keys(fmt), [
    "bytes", "speed", "phase", "duration", "etaRange", "percent", "date", "host", "extension",
  ]);
});

test("Finishing covers disk saves and extraction, Verifying covers the checksum", () => {
  const job = { status: "verifying", expected: "a".repeat(64), note: "Saving file to disk…" };
  for (const labels of [undefined, { paused: "Paused" }]) {
    assert.equal(fmt.phase(job, labels), "Finishing");
    assert.equal(fmt.phase({ ...job, note: null }, labels), "Verifying");
    assert.equal(fmt.phase({ ...job, note: null, expected: null }, labels), "Finishing");
    assert.equal(fmt.phase({ ...job, note: "Extracting verified ZIP" }, labels), "Finishing");
    assert.equal(fmt.phase({ ...job, status: "paused" }, labels), labels ? "Paused" : "paused");
  }
});

test("sizes and rates use compact binary units with no trailing zeroes", () => {
  assert.equal(fmt.bytes(0), "0 B");
  assert.equal(fmt.bytes(1023), "1023 B");
  assert.equal(fmt.bytes(1024), "1 KB");
  assert.equal(fmt.bytes(1024 ** 2 - 1), "1 MB");
  assert.equal(fmt.bytes(12.5 * 1024 ** 2), "12.5 MB");
  assert.equal(fmt.bytes(1.25 * 1024 ** 3), "1.25 GB");
  assert.equal(fmt.bytes(1024 ** 4), "1 TB");
  assert.equal(fmt.speed(0), "0 B/s");
  assert.equal(fmt.speed(1536), "1.5 KB/s");
});

test("missing measurements stay distinct from zero", () => {
  for (const n of [null, undefined, NaN, Infinity, -1, "", "0", false]) {
    assert.equal(fmt.bytes(n), "—");
    assert.equal(fmt.speed(n), "—");
    assert.equal(fmt.duration(n), "—");
    assert.equal(fmt.percent(n, 10), "—");
    assert.equal(fmt.percent(10, n), "—");
  }
});

test("duration shows at most two units, including short positive ETAs", () => {
  assert.equal(fmt.duration(0), "0s");
  assert.equal(fmt.duration(0.1), "1s");
  assert.equal(fmt.duration(59), "59s");
  assert.equal(fmt.duration(60), "1m 00s");
  assert.equal(fmt.duration(62), "1m 02s");
  assert.equal(fmt.duration(3720), "1h 02m");
  assert.equal(fmt.duration(26 * 3600), "1d 02h");
});

test("progress reserves 100% for complete transfers", () => {
  assert.equal(fmt.percent(0, 0), "—");
  assert.equal(fmt.percent(0, 10), "0%");
  assert.equal(fmt.percent(5, 12), "42%");
  assert.equal(fmt.percent(9999, 10000), "99%");
  assert.equal(fmt.percent(10000, 10000), "100%");
  assert.equal(fmt.percent(10001, 10000), "100%");
});

test("ETA ranges are compact and only accompany the matching live estimate", () => {
  const job = { status: "downloading", id: "x", eta: 60 };
  const perf = (fast, slow) => ({ eta_ranges: { x: { fast, slow } } });
  assert.equal(fmt.etaRange(job, perf(45, 90)), "45s–1m 30s");
  assert.equal(fmt.etaRange(job, perf(50, 60)), "50s–1m");
  assert.equal(fmt.etaRange({ ...job, eta: 4000 }, perf(3600, 5400)), "1h–1h 30m");
  assert.equal(fmt.etaRange({ ...job, status: "paused" }, perf(45, 90)), "");
  assert.equal(fmt.etaRange({ ...job, id: "other" }, perf(45, 90)), "");
  for (const p of [null, {}, perf(61, 90), perf(45, 59), perf(0, 80), perf(60, 60), perf(30, NaN)]) {
    assert.equal(fmt.etaRange(job, p), "");
  }
});

test("dates follow the local time zone and locale, including epoch zero", () => {
  const local = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
  for (const ms of [0, Date.UTC(2026, 11, 28, 23, 30)]) {
    assert.equal(fmt.date(ms), local.format(ms));
  }
  for (const ms of [null, undefined, NaN, Infinity, 1e16]) assert.equal(fmt.date(ms), "—");
});

test("hosts omit credentials, paths and queries, even when parsing fails", () => {
  assert.equal(fmt.host("https://user:pass@Example.org:8443/a?k=v#frag"), "example.org:8443");
  assert.equal(fmt.host("http://[::1]:8080/download"), "[::1]:8080");
  for (const url of [null, "", "https://user:pass@", "bad?key=private", "data:,private"]) {
    assert.equal(fmt.host(url), "—");
  }
});

test("type labels use a short uppercase suffix from the final path component", () => {
  assert.equal(fmt.extension("setup.Msi"), "MSI");
  assert.equal(fmt.extension("payload.7z"), "7Z");
  assert.equal(fmt.extension("archive.tar.gz"), "GZ");
  for (const name of [null, "README", ".env", "a.", "dir.zip/file", "dir\\.env",
    "f.<img>", "f.a\u202eb", "f.verylongextension"]) {
    assert.equal(fmt.extension(name), "FILE");
  }
});
