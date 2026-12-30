"use strict";

// Release policy for the shipped extension source: static checks of the manifest,
// pages and script references. Runtime behavior is covered by the other suites.

const assert = require("node:assert/strict");
const { createHash } = require("node:crypto");
const { readFileSync, readdirSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");

const root = join(__dirname, "../extension");
const read = (name) => readFileSync(join(root, name), "utf8");
const files = readdirSync(root, { recursive: true }).map((name) => name.replaceAll("\\", "/"));
const manifest = JSON.parse(read("manifest.json"));
const pages = files.filter((name) => /\.html?$/i.test(name));
const scripts = files.filter((name) => /\.[cm]?js$/i.test(name));
const sites = [
  "https://www.youtube.com/*", "https://m.youtube.com/*", "https://youtube.com/*",
  "https://x.com/*", "https://www.x.com/*", "https://twitter.com/*", "https://www.twitter.com/*",
];
const sorted = (list) => [...list].sort();

// Only a plain relative name that is present in the extension folder counts as bundled.
const bundled = (name) => /^[\w-]+(?:[./][\w-]+)*$/.test(name) && files.includes(name);

// Enough HTML parsing for our own static pages, including quoted ">" characters.
function tags(html) {
  const source = html.replace(/<!--[\s\S]*?-->/g, "");
  return [...source.matchAll(/<([a-z][\w-]*)((?:"[^"]*"|'[^']*'|[^'">])*)>/gi)].map((match) => ({
    name: match[1].toLowerCase(),
    attributes: Object.fromEntries(
      [...match[2].matchAll(/([^\s"'<>\/=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+)))?/g)]
        .map((a) => [a[1].toLowerCase(), a[2] ?? a[3] ?? a[4] ?? ""]),
    ),
    // For scripts, whatever sits between the opening and closing tags.
    body: source.slice(match.index + match[0].length).split(/<\/script/i, 1)[0],
  }));
}

function pageProblems(html) {
  const problems = [];
  for (const { name, attributes, body } of tags(html)) {
    for (const [key, value] of Object.entries(attributes)) {
      if (key.startsWith("on")) problems.push(`inline handler ${key}`);
      if (/^\s*javascript:/i.test(value)) problems.push(`script URL in ${key}`);
    }
    if (name === "script") {
      if (!bundled(attributes.src ?? "")) problems.push(`script not bundled: ${attributes.src ?? "inline"}`);
      if (body.trim()) problems.push("inline script");
    }
    if (name === "link" && !bundled(attributes.href ?? "")) problems.push(`link not bundled: ${attributes.href}`);
    if (name === "img" && !bundled(attributes.src ?? "")) problems.push(`image not bundled: ${attributes.src}`);
    if (["base", "iframe", "frame", "object", "embed"].includes(name)) problems.push(`<${name}>`);
  }
  return problems;
}

test("manifest is MV3 and its worker, popup and icons are bundled", () => {
  assert.equal(manifest.manifest_version, 3);
  assert.deepEqual(manifest.background, { service_worker: "worker.js" });
  for (const name of [
    manifest.background.service_worker, manifest.action.default_popup,
    ...Object.values(manifest.icons), ...Object.values(manifest.action.default_icon),
  ]) assert.ok(bundled(name), `${name} is not bundled`);
});

test("the manifest key produces the extension ID that the app allows", () => {
  const id = createHash("sha256").update(Buffer.from(manifest.key, "base64")).digest("hex")
    .slice(0, 32).replace(/./g, (digit) => String.fromCharCode(97 + parseInt(digit, 16)));
  // Packaging compares the file exactly, so stray whitespace is a failure here too.
  assert.equal(readFileSync(join(__dirname, "../assets/extension-id.txt"), "utf8"), id);
});

test("websites and other extensions get no direct entry point", () => {
  assert.equal(manifest.externally_connectable, undefined);
  assert.equal(manifest.web_accessible_resources, undefined);
});

test("required permissions are exactly the reviewed set, without cookies or site access", () => {
  assert.deepEqual(sorted(manifest.permissions), [
    "activeTab", "contextMenus", "downloads", "nativeMessaging", "scripting", "storage",
  ]);
  assert.equal(manifest.host_permissions, undefined);
  assert.equal(manifest.optional_permissions, undefined);
  assert.equal(manifest.content_scripts, undefined);
});

test("optional site access is the seven named sites plus the HTTP(S) opt-in", () => {
  assert.deepEqual(sorted(manifest.optional_host_permissions), sorted([...sites, "https://*/*", "http://*/*"]));
});

test("extension pages keep the restrictive content security policy", () => {
  assert.deepEqual(Object.keys(manifest.content_security_policy), ["extension_pages"]);
  const directives = manifest.content_security_policy.extension_pages
    .split(";").map((part) => part.trim()).filter(Boolean);
  assert.deepEqual(sorted(directives), sorted([
    "default-src 'self'", "script-src 'self'", "object-src 'none'", "base-uri 'none'", "form-action 'none'",
  ]));
});

test("shipped pages use only bundled scripts and have no inline handlers", () => {
  assert.deepEqual(sorted(pages), ["handoff.html", "popup.html"]);
  for (const page of pages) {
    const html = read(page);
    assert.ok(tags(html).some((tag) => tag.name === "script"), `${page} has no script tag to check`);
    assert.deepEqual(pageProblems(html), [], page);
  }
});

test("the page check rejects what the policy forbids", () => {
  assert.deepEqual(pageProblems('<script defer src="popup.js"></script>'), []);
  for (const html of [
    '<script src="https://cdn.example/a.js"></script>',
    '<script src="//cdn.example/a.js"></script>',
    '<script src="missing.js"></script>',
    "<script>start()</script>",
    '<script src="popup.js">start()</script>',
    '<button title="a > b" onclick="start()">',
    "<button ONCLICK=start()>",
    '<a href="javascript:start()">',
    '<link rel="stylesheet" href="https://cdn.example/a.css">',
    '<base href="https://cdn.example/">',
  ]) assert.notDeepEqual(pageProblems(html), [], html);
});

test("script files named by the extension code are all bundled", () => {
  const imports = [...read("worker.js").matchAll(/importScripts\(([^)]*)\)/g)];
  assert.equal(imports.length, 1);
  assert.match(imports[0][1], /^\s*"[^"]+"(?:\s*,\s*"[^"]+")*\s*,?\s*$/, "importScripts takes literal names only");
  for (const script of scripts) {
    for (const [, name] of read(script).matchAll(/["'`]([^"'`\s]+\.js)["'`]/g)) {
      assert.ok(bundled(name), `${script} names ${name}, which is not bundled`);
    }
  }
});

test("no extension script uses a cookie API or sends credentialed requests", () => {
  assert.ok(scripts.length > 0);
  const cookies = /\bdocument\s*\??\.\s*cookie\b|\bcookieStore\b|\b(?:chrome|browser)\s*\??\.\s*cookies\b|\bcredentials\s*:\s*["'`]include\b|\bwithCredentials\b/;
  for (const script of scripts) assert.doesNotMatch(read(script), cookies, script);
});
