"use strict";

const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const { runInNewContext } = require("node:vm");

const window = {};
const filename = join(__dirname, "../ui/filter.js");
runInNewContext(readFileSync(filename, "utf8"), { window, URL }, { filename });
const { filter, counts } = window.RillList;

function job(id, fields = {}) {
  return Object.freeze({
    id, name: id, url: "https://example.org/file", category: "Files", folder: "Downloads",
    status: "queued", done: 0, speed: 0, created: 0, ...fields,
  });
}

const ids = (jobs, options) => Array.from(filter(jobs, options), item => item.id);

test("classic script exposes only the frozen list API", () => {
  assert.deepEqual(Object.keys(window), ["RillList"]);
  assert.ok(Object.isFrozen(window.RillList));
  assert.deepEqual(Object.keys(window.RillList), ["filter", "counts"]);
});

test("queue returns a fresh array in source order and keeps job identities", () => {
  const jobs = Object.freeze([job("z"), job("a"), job("m")]);
  const copy = filter(jobs);
  assert.notEqual(copy, jobs);
  copy.forEach((item, i) => assert.equal(item, jobs[i]));
  assert.deepEqual(ids(jobs, { sort: "name" }), ["a", "m", "z"]);
  assert.deepEqual(ids(jobs, { sort: "queue", desc: true }), ["z", "a", "m"]);
  assert.deepEqual(ids(jobs, { search: " \t\n " }), ["z", "a", "m"]);
});

test("views and counts agree for every transfer state, including empty lists", () => {
  const active = ["connecting", "downloading", "retrying", "verifying", "pausing"];
  const other = ["queued", "scheduled", "paused", "failed", "completed"];
  const statuses = [...active, ...other, "queued"];
  const jobs = Object.freeze(statuses.map((status, i) => job(String(i), { status })));
  assert.deepEqual({ ...counts([]) }, {
    all: 0, active: 0, queued: 0, scheduled: 0, paused: 0, failed: 0, completed: 0,
  });
  assert.deepEqual({ ...counts(jobs) }, {
    all: 11, active: 5, queued: 2, scheduled: 1, paused: 1, failed: 1, completed: 1,
  });
  assert.deepEqual(filter(jobs, { view: "all" }), jobs);
  assert.deepEqual(ids(jobs, { view: "active" }), ["0", "1", "2", "3", "4"]);
  for (const view of other) {
    assert.deepEqual(filter(jobs, { view }), jobs.filter(item => item.status === view));
  }
});

test("all search terms must match across the name, hostname and folder", () => {
  const fields = {
    name: "Résumé.zip", url: "https://CDN.example.org/file", folder: "C:\\Cafe\u0301\\Books",
    category: "Books", status: "downloading",
  };
  const jobs = [
    job("10", fields),
    job("2", { ...fields, status: "paused" }),
    job("3", { ...fields, category: "books" }),
    job("4", { ...fields, url: "https://example.org/cdn" }),
  ];
  const search = "  CAFE\tcdN.Example  \nrésuME ";
  assert.deepEqual(ids(jobs, { search }), ["10", "2", "3"]);
  assert.deepEqual(ids(jobs, { search, category: "Books", view: "active" }), ["10"]);
  assert.deepEqual(ids(jobs, { search: "résumé absent" }), []);
});

test("search excludes credentials, ports, paths, queries, fragments and malformed URLs", () => {
  const jobs = [
    job("first", { url: "https://alice:pass@cdn.example:8443/private?token=secret#marker" }),
    job("second", { url: "broken?token=secret" }),
  ];
  assert.deepEqual(ids(jobs, { search: "CDN" }), ["first"]);
  assert.deepEqual(ids(jobs, { search: "second" }), ["second"]);
  for (const search of ["alice", "pass", "8443", "private", "token", "secret", "marker", "broken"]) {
    assert.deepEqual(ids(jobs, { search }), [], search);
  }
});

test("international hostnames match their original spelling, folded text and ASCII form", () => {
  const jobs = [job("item", { url: "https://alice:pass@École.example:8443/file?token=secret" })];
  for (const search of ["École", "ecole.example", "xn--cole-9oa.example"]) {
    assert.deepEqual(ids(jobs, { search }), ["item"], search);
  }
  for (const search of ["alice", "pass", "8443", "file", "token", "secret"]) {
    assert.deepEqual(ids(jobs, { search }), [], search);
  }
});

test("name uses natural order, status sorts alphabetically and ties keep queue order", () => {
  const jobs = Object.freeze([
    job("x", { name: "Part 10", status: "downloading" }),
    job("b", { name: "Part 2", status: "queued" }),
    job("a", { name: "Part 2", status: "completed" }),
  ]);
  assert.deepEqual(ids(jobs, { sort: "name" }), ["b", "a", "x"]);
  assert.deepEqual(ids(jobs, { sort: "name", desc: true }), ["x", "b", "a"]);
  assert.deepEqual(ids(jobs, { sort: "status" }), ["a", "x", "b"]);
  assert.deepEqual(ids(jobs, { sort: "status", desc: true }), ["b", "x", "a"]);
});

test("numeric sorts use bytes, exact fractions, rates and creation times with unknowns last", () => {
  const jobs = Object.freeze([
    job("missing", { speed: NaN, created: undefined }),
    job("big", { total: 1000, done: 501, speed: 0, created: 20, finished: 40 }),
    job("empty", { total: 0, speed: 8, created: 0, finished: 50 }),
    job("invalid", { total: Infinity, speed: -1, created: NaN }),
    job("small", { total: 2, done: 1, speed: 10, created: 10, finished: 30 }),
    job("start", { total: 50, done: 0, speed: 9, created: 15 }),
  ]);
  for (const [sort, ordered] of Object.entries({
    size: ["empty", "small", "start", "big"],
    progress: ["start", "small", "big"],
    speed: ["big", "empty", "start", "small"],
    added: ["empty", "small", "start", "big"],
  })) {
    const unknown = sort === "progress" ? ["missing", "empty", "invalid"] : ["missing", "invalid"];
    assert.deepEqual(ids(jobs, { sort }), [...ordered, ...unknown], sort);
    assert.deepEqual(ids(jobs, { sort, desc: true }), [...ordered.toReversed(), ...unknown], sort);
  }
});
