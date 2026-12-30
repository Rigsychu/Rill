"use strict";

// Offline checks for the desktop's immediate feedback. Native destination
// validation and actual matching are covered in src/routing.rs.
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const { runInNewContext } = require("node:vm");

const window = {};
const filename = join(__dirname, "../ui/routing.js");
runInNewContext(readFileSync(filename, "utf8"), { window, URL, TextEncoder }, { filename });
const { issue } = window.RillRouting;
const categories = Object.freeze({
  video: "Videos", audio: "Audio", documents: "Documents", archives: "Archives",
  programs: "Programs", images: "Images", other: "Other",
});
const check = (rule) => issue({ host: "", category: "", folder: "D:\\Files", ...rule }, categories);

test("Linux and macOS accept exact Unix paths and enforce the native byte limit", () => {
  for (const rillPlatform of ["linux", "macos"]) {
    const window = { rillPlatform };
    runInNewContext(readFileSync(filename, "utf8"), { window, URL, TextEncoder }, { filename });
    const { issue, folderValue } = window.RillRouting;
    const check = folder => issue({ host: "example.test", folder: folderValue(folder) }, categories);
    for (const path of ["/", "/home/me/Downloads/", "/Users/Me/Work: NUL", "/tmp/abc. ", "/tmp/" + "雪".repeat(85)]) {
      assert.equal(folderValue(path), path);
      assert.equal(check(path), null, path);
    }
    for (const path of ["./x", "~/x", "C:\\Files", "//x", "/a//b", "/a/./b", "/a/../b",
      "/tmp/x\n", "/tmp/" + "📦".repeat(64)]) {
      assert.equal(check(path)[0], "folder", path);
      assert.doesNotMatch(check(path)[1], /C:\\/);
    }
  }
});

test("a rule needs at least one criterion, and accepts every existing file type", () => {
  assert.equal(check({})[0], "host");
  assert.equal(check({ enabled: false })[0], "host");
  assert.equal(check({ host: "example.com" }), null);
  for (const category of Object.keys(categories)) {
    assert.equal(check({ category }), null);
    assert.equal(check({ host: "example.com", category }), null);
  }
  for (const category of ["all", "zip", "Video", "constructor", "toString", "__proto__"])
    assert.equal(check({ category })[0], "category");
});

test("domains, international names, local hosts and exact addresses are accepted", () => {
  for (const host of [
    "cdn.EXAMPLE.test.", "files-2.example.com", "bücher.test", "xn--bcher-kva.test", "例子.测试",
    "localhost", "127.0.0.1", "[::1]", "[2001:db8:42::1]", "x".repeat(63) + ".test",
    "ab.".repeat(84) + "x",
  ]) assert.equal(check({ host }), null, host);
});

test("invalid sites cannot silently turn into a file-type-only rule", () => {
  for (const host of [
    "*", "*.test", "site.test/", "site.test\\a", "site.test?token=secret", "site.test#fragment",
    "https://site.test", "name@site.test", "site.test:80", "site.test:", "..site.test", "site..test",
    "site.test..", "-a.test", "a-.test", "a_b.test", "a b.test", "a\tb.test", "bad\x00",
    "%65xample.test", "[::1]:80", "::1", "[::1", "0x7f000001", "127.1", "127.000.000.001",
    "x".repeat(64) + ".test", "ab.".repeat(84) + "xx",
  ]) {
    const [field, message] = check({ host, category: "images" });
    assert.equal(field, "host", host);
    assert.doesNotMatch(message, /secret/);
  }
});

test("a destination can be a local root or an existing or new nested folder", () => {
  for (const folder of [
    "C:\\", "d:/", "D:\\Work & School\\Books", "c:/Movies/2026/", "C:\\Users/me/資料",
    "E:\\data\\.cache", "F:\\COM10", "C:\\" + "x".repeat(255),
  ]) assert.equal(check({ folder, category: "video" }), null, folder);
});

test("folders reject URLs, relative paths, bad components and Windows devices", () => {
  for (const folder of [
    "", " ", ".", "folder", "\\folder", "c:", "c:relative", "https://example.test", "file:///D:/",
    "//host/share", "\\\\host\\share", "\\\\?\\C:\\Docs", "C:/a/../b", "C:/a/./b", "C:/a//b",
    "C:/a/ b", "C:/a /b", "C:/a./b", "C:/file:stream", "C:/nul.txt", "C:/CON .log",
    "C:/LPT².tmp", "C:/conin$", "C:/clock$", "C:/a\x00", "C:/a?b", "C:/a|b", 'C:/a"b',
    "C:/" + "🗂".repeat(128),
  ]) assert.equal(check({ folder, host: "site.test" })[0], "folder", folder);
});
