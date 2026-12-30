"use strict";

// Run the real desktop scripts against a small local DOM and a recorded native
// bridge. Theme math, extension policy and handoff rules have their own suites.

const assert = require("node:assert/strict");
const { readFileSync, readdirSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const { createContext, runInContext } = require("node:vm");

const root = join(__dirname, "..");
const read = (name) => readFileSync(join(root, name), "utf8");
const page = read("ui/index.html");
const native = read("src/desktop.rs");
const plain = (value) => JSON.parse(JSON.stringify(value));
const turn = () => new Promise((resolve) => setImmediate(resolve));

// ---- Just enough DOM for ui/. HTML is parsed, so unescaped markup becomes elements.
const VOID = new Set(["input", "img", "hr", "br", "meta", "link"]);
const entities = { amp: "&", lt: "<", gt: ">", quot: '"', "#39": "'" };
const decode = (s) => s.replace(/&(amp|lt|gt|quot|#39);/g, (_, name) => entities[name]);
const kebab = (s) => s.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase());

class Text {
  constructor(data) { this.data = data; }
  get textContent() { return this.data; }
  set textContent(value) { this.data = String(value); }
}

class Element {
  constructor(tag, doc) {
    Object.assign(this, { tag, doc, attrs: new Map(), nodes: [], parentElement: null, listeners: {} });
    Object.assign(this, { checked: false, open: false, scrollTop: 0, clientHeight: 600, offsetWidth: 0, offsetHeight: 0 });
    const props = new Map();
    this.style = {
      props,
      setProperty: (name, value) => props.set(name, String(value)),
      getPropertyValue: (name) => props.get(name) ?? "",
      removeProperty: (name) => props.delete(name),
    };
    this.dataset = new Proxy({}, {
      get: (_, key) => this.attrs.get("data-" + kebab(String(key))),
      set: (_, key, value) => (this.attrs.set("data-" + kebab(key), String(value)), true),
      deleteProperty: (_, key) => (this.attrs.delete("data-" + kebab(key)), true),
    });
    const names = () => new Set((this.className || "").split(/\s+/).filter(Boolean));
    this.classList = {
      contains: (name) => names().has(name),
      toggle: (name, on = !names().has(name)) => {
        const next = names();
        if (on) next.add(name); else next.delete(name);
        this.className = [...next].join(" ");
      },
    };
  }
  setAttribute(name, value) { this.attrs.set(name, String(value)); }
  getAttribute(name) { return this.attrs.get(name) ?? null; }
  hasAttribute(name) { return this.attrs.has(name); }
  removeAttribute(name) { this.attrs.delete(name); }
  get children() { return this.nodes.filter((n) => n instanceof Element); }
  get childElementCount() { return this.children.length; }
  get firstElementChild() { return this.children[0] ?? null; }
  get lastChild() { return this.nodes.at(-1) ?? null; }
  get previousElementSibling() {
    const all = this.parentElement.children;
    return all[all.indexOf(this) - 1] ?? null;
  }
  get isConnected() { return this === this.doc.documentElement || !!this.parentElement?.isConnected; }
  get textContent() { return this.nodes.map((n) => n.textContent).join(""); }
  set textContent(value) { this.replaceChildren(new Text(String(value))); }
  get innerHTML() { return this.html ?? ""; }
  set innerHTML(html) { this.replaceChildren(...parse(html, this.doc)); this.html = html; }
  replaceChildren(...nodes) {
    for (const n of this.children) n.parentElement = null;
    this.nodes = [];
    this.append(...nodes);
  }
  append(...nodes) { for (const n of nodes) this.insertBefore(n, null); }
  insertBefore(node, before) {
    if (typeof node === "string") node = new Text(node);
    if (node instanceof Element) { node.remove(); node.parentElement = this; }
    const at = before ? this.nodes.indexOf(before) : this.nodes.length;
    this.nodes.splice(at, 0, node);
  }
  after(node) {
    const { nodes } = this.parentElement;
    this.parentElement.insertBefore(node, nodes[nodes.indexOf(this) + 1] ?? null);
  }
  remove() {
    if (!this.parentElement) return;
    const { nodes } = this.parentElement;
    nodes.splice(nodes.indexOf(this), 1);
    this.parentElement = null;
  }
  *walk() { for (const child of this.children) { yield child; yield* child.walk(); } }
  matches(selector) { return selector.split(/,(?![^(]*\))/).some((s) => compound(this, s.trim())); }
  closest(selector) {
    for (let at = this; at; at = at.parentElement) if (at.matches(selector)) return at;
    return null;
  }
  querySelectorAll(selector) {
    return [...this.walk()].filter((el) => {
      const parts = selector.trim().split(/\s+/);
      if (!compound(el, parts.pop())) return false;
      let at = el.parentElement;
      for (const part of parts.reverse()) {
        while (at && !compound(at, part)) at = at.parentElement;
        if (!at) return false;
        at = at.parentElement;
      }
      return true;
    });
  }
  querySelector(selector) { return this.querySelectorAll(selector)[0] ?? null; }
  contains(node) {
    for (let at = node; at; at = at.parentElement) if (at === this) return true;
    return false;
  }
  addEventListener(name, fn) { (this.listeners[name] ??= []).push(fn); }
  fire(name, detail = {}) {
    const event = { target: this, preventDefault() {}, ...detail };
    this["on" + name]?.(event);
    for (const fn of this.listeners[name] ?? []) fn(event);
  }
  // A disabled control ignores the user, as it does in WebView2.
  click(detail) {
    assert.ok(!this.disabled, "clicked a disabled control: " + this.textContent);
    for (let at = this; at; at = at.parentElement) {
      if (at.onclick) return at.onclick({ target: this, preventDefault() {}, ...detail });
    }
  }
  focus() { this.doc.activeElement = this; }
  getBoundingClientRect() { return { left: 0, right: 0, top: 0, bottom: 0, width: 0, height: 0 }; }
  checkValidity() { return true; }
  select() {}
  setSelectionRange() {}
  scrollIntoView() {}
  showModal() { this.open = true; }
  close() { this.open = false; this.fire("close"); }
  get value() {
    if (this.tag === "select") {
      const options = this.querySelectorAll("option");
      const chosen = options.find((o) => o.value === this.current) ??
        (this.current === undefined ? options.find((o) => o.hasAttribute("selected")) ?? options[0] : null);
      return chosen?.value ?? "";
    }
    return this.current ?? this.attrs.get("value") ?? (this.tag === "option" ? this.textContent : "");
  }
  set value(value) { this.current = String(value); }
}
for (const name of ["hidden", "disabled"]) {
  Object.defineProperty(Element.prototype, name, {
    get() { return this.attrs.has(name); },
    set(on) { if (on) this.attrs.set(name, ""); else this.attrs.delete(name); },
  });
}
for (const [name, attribute] of Object.entries({ id: "id", className: "class", title: "title", ariaLabel: "aria-label" })) {
  Object.defineProperty(Element.prototype, name, {
    get() { return this.attrs.get(attribute) ?? ""; },
    set(value) { this.attrs.set(attribute, String(value)); },
  });
}

function compound(el, selector) {
  const pattern = /:not\(([^)]*)\)|:(checked|enabled)|#([\w-]+)|\.([\w-]+)|\[([\w-]+)(?:=["']?([^"'\]]*)["']?)?\]|([a-z][\w-]*)/gy;
  let end = 0;
  for (const m of selector.matchAll(pattern)) {
    end = m.index + m[0].length;
    const [, not, state, id, name, attribute, value, tag] = m;
    const ok = not ? !compound(el, not)
      : state ? (state === "checked" ? el.checked : !el.disabled)
      : id ? el.id === id
      : name ? el.classList.contains(name)
      : attribute ? el.hasAttribute(attribute) && (value === undefined || el.getAttribute(attribute) === value)
      : el.tag === tag;
    if (!ok) return false;
  }
  assert.equal(end, selector.length, "selector not supported by this fixture: " + selector);
  return true;
}

function parse(html, doc) {
  const top = { nodes: [], append(n) { this.nodes.push(n); } };
  const stack = [top];
  const source = html.replace(/<!--[\s\S]*?-->|<!doctype[^>]*>/gi, "");
  for (const [, close, tag, attributes, slash, text] of
    source.matchAll(/<(\/?)([a-z][\w-]*)((?:"[^"]*"|'[^']*'|[^'">])*?)(\/?)>|([^<]+|<)/gi)) {
    if (text !== undefined) { stack.at(-1).append(new Text(decode(text))); continue; }
    if (close) {
      const at = stack.findLastIndex((el) => el.tag === tag.toLowerCase());
      if (at > 0) stack.length = at;
      continue;
    }
    const el = new Element(tag.toLowerCase(), doc);
    for (const [, name, a, b, c] of attributes.matchAll(/([^\s"'=\/]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"']+)))?/g)) {
      el.setAttribute(name, decode(a ?? b ?? c ?? ""));
    }
    el.checked = el.hasAttribute("checked");
    stack.at(-1).append(el);
    if (!slash && !VOID.has(el.tag)) stack.push(el);
  }
  return top.nodes;
}

// ---- The app, with every native call recorded and answered locally.
const settings = (more) => ({
  folder: "C:\\Downloads", concurrent: 3, connections: 8, retries: 3, limit: 0, auto_resume: true,
  tray: true, keep_awake: false, torrent_upload: false, torrent_limit: 262144, theme: "vice", palette: {}, ...more,
});
const job = (more) => ({
  id: "job-1", name: "report.pdf", url: "https://example.test/report.pdf", folder: "C:\\Downloads",
  status: "completed", category: "documents", done: 10, total: 10, speed: 0, eta: null, connections: 0,
  parts: [], created: 0, finished: 0, note: null, error: null, quality: null, torrent: null, ...more,
});

async function app({ jobs = [], saved, answers = {}, platform = "windows", ...state } = {}) {
  const doc = { listeners: {}, hidden: false };
  doc.documentElement = parse(page, doc).find((n) => n.tag === "html");
  doc.body = doc.documentElement.querySelector("body");
  doc.activeElement = doc.body;
  doc.createElement = (tag) => new Element(tag, doc);
  doc.addEventListener = Element.prototype.addEventListener;
  doc.getElementById = (id) => doc.documentElement.querySelector("#" + id);
  doc.querySelectorAll = (selector) => doc.documentElement.querySelectorAll(selector);

  const calls = [];
  const current = { revision: 1, version: "0.0.0", free: 1024, jobs, settings: settings(saved), ...state };
  const replies = {
    snapshot: () => current,
    integrations: () => ({ native: false, connected: false, protocol: false, media: true, extension: "C:\\Rill\\extension" }),
    ...answers,
  };
  class Observer { observe() {} }
  const window = {
    rillPlatform: platform,
    listeners: {}, addEventListener: Element.prototype.addEventListener,
    ipc: {
      postMessage(raw) {
        const { id, ...message } = JSON.parse(raw);
        calls.push(message);
        if (!id) return;
        const reply = (value) => window.rill.reply({ id, value });
        Promise.resolve().then(() => replies[message.cmd]?.(message) ?? null)
          .then((v) => reply(plain(v)), (e) => window.rill.reply({ id, error: e.message }));
      },
    },
  };
  const context = createContext({
    window, document: doc, URL, console, queueMicrotask, TextEncoder,
    setTimeout: () => 0, clearTimeout() {}, requestAnimationFrame: () => 0,
    matchMedia: () => ({ matches: false }), CSS: { supports: () => true },
    getComputedStyle: (el) => el.style, ResizeObserver: Observer, MutationObserver: Observer,
    innerWidth: 1200, innerHeight: 800,
    Option: function (label, value) {
      const el = new Element("option", doc);
      el.textContent = label;
      el.setAttribute("value", value);
      return el;
    },
  });
  // Browser globals are also bare names, as the classic scripts expect.
  const expose = () => { for (const [k, v] of Object.entries(window)) if (!(k in context)) context[k] = v; };
  for (const [, name] of page.matchAll(/<script src="([^"]+)" defer>/g)) {
    runInContext(read((["routes.js", "themes.js"].includes(name) ? "extension/" : "ui/") + name), context, { filename: name });
    expose();
  }
  const get = (id) => doc.getElementById(id);
  const sent = (cmd) => calls.filter((c) => c.cmd === cmd);
  async function push(next) {
    Object.assign(current, next, { revision: current.revision + 1 });
    window.rill.state(plain(current));
    await turn();
  }
  window.rill.state(plain(current));
  await turn();
  const style = () => Object.fromEntries(doc.documentElement.style.props);
  return {
    doc, get, sent, push, calls, current, style, rill: window.rill, themes: window.RillThemes,
    tick: (updates) => window.rill.state({ revision: current.revision, free: 1, updates }),
    async click(id) { get(id).click(); await turn(); },
    async edit(key, value) {
      const el = doc.documentElement.querySelector(`[data-hex=${key}]`);
      el.value = value;
      el.fire("input");
      el.fire("change");
      await turn();
    },
    menu: (name) => doc.querySelectorAll("#menu button").find((b) => b.textContent === name),
  };
}
async function appearance(options) {
  const a = await app(options);
  await a.click("settings");
  await a.click("tab-appearance");
  return a;
}

test("the fixture turns unescaped markup into elements, so the text checks below mean something", () => {
  const [el] = parse('<p title="a &gt; b">x<b class="mark">y</b>&lt;b&gt;</p>', {});
  assert.equal(el.querySelector("b.mark").textContent, "y");
  assert.equal(el.textContent, "xy<b>");
  assert.equal(el.title, "a > b");
});

test("names, folders, notes, errors and warnings are shown literally on every desktop surface", async () => {
  const label = (what) => `<mark class="${what}">${what}</mark> & 'more'.zip`;
  const literal = (a) => assert.equal(a.doc.querySelectorAll("mark").length, 0);
  const item = job({ name: label("name"), folder: label("folder"), note: label("note"), error: label("error") });
  const a = await app({ jobs: [item], focus: item.id, warning: label("warning"), version: label("version"),
    saved: { folder: label("saved") } });
  const row = a.doc.querySelectorAll(".item")[0];
  assert.equal(row.querySelector(".file-name").textContent, label("name"));
  assert.equal(row.querySelector("input").ariaLabel, "Select " + label("name"));
  assert.equal(a.get("priority-name").textContent, label("name"));
  assert.equal(a.get("warning").textContent, label("warning"));
  literal(a);

  row.querySelector(".file").click();
  assert.equal(a.get("inspect-name").textContent, label("name"));
  assert.equal(a.get("inspect-note").textContent, label("error"));
  assert.equal(a.get("inspect-to").textContent, label("folder"));
  assert.equal(a.get("dialog").open, false);
  await a.click("inspect-details");
  assert.equal(a.get("detail-name").textContent, label("name"));
  assert.equal(a.get("detail-error").textContent, label("error"));
  assert.ok(a.get("dialog").textContent.includes(label("folder")));
  literal(a);
  await a.click("detail-main");
  assert.ok(a.get("dialog").textContent.includes(label("name")) && a.get("dialog").textContent.includes(label("note")));
  literal(a);
  await a.click("cancel");
  await a.click("inspect-remove");
  assert.ok(a.get("dialog").textContent.includes(label("name")));
  literal(a);
  await a.click("cancel");
  await a.click("settings");
  assert.equal(a.get("save-to").value, label("saved"));
  assert.ok(a.get("dialog").textContent.includes(label("version")));
  literal(a);
  await a.click("cancel");
  a.rill.notice(label("notice"));
  a.rill.torrent({ ticket: "t", name: label("torrent"), size: 1, files: 1 });
  assert.equal(a.get("toast").textContent, label("notice"));
  assert.equal(a.get("torrent-name").textContent, label("torrent"));
  literal(a);
});

test("overview uses active file estimates and never extrapolates a burst or a queued file", async () => {
  const file = job({ status: "downloading", done: 0, total: 1024, speed: 1024, eta: null });
  const queued = job({ id: "waiting", status: "queued", done: 0, total: 1e9, eta: 3000 });
  const a = await app({ jobs: [file, queued] });
  const summary = () => a.get("summary").textContent;
  assert.equal(summary(), "1 KB left");
  file.eta = 120;
  a.tick([file]);
  assert.equal(summary(), "1 KB left, about 2m 00s");
  const other = { ...file, id: "other", speed: 10, eta: 180 };
  await a.push({ jobs: [other, file, queued] });
  assert.equal(summary(), "2 KB left, about 3m 00s");
  a.tick([{ ...other, speed: 0, eta: null }, file]);
  assert.equal(summary(), "2 KB left");
  await a.push({ jobs: [file, { ...other, status: "retrying" }] });
  assert.equal(summary(), "2 KB left");
  await a.push({ jobs: [file, { ...other, total: null }] });
  assert.equal(summary(), "2 active downloads · Size unknown");
});

test("an unsaved theme survives both kinds of live update, then Cancel restores the saved one", async () => {
  const a = await appearance({ jobs: [job({ status: "downloading", done: 1 })] });
  const saved = a.style();
  await a.edit("base", "#101010");
  assert.equal(a.style()["--bg"], "#101010");
  a.tick([{ id: "job-1", status: "downloading", name: "report.pdf", category: "documents", done: 5, speed: 9 }]);
  await a.push({ jobs: [job({ status: "completed" })] });
  assert.equal(a.style()["--bg"], "#101010");
  assert.equal(a.doc.documentElement.querySelector("[data-hex=base]").value, "#101010");
  assert.ok(a.get("dialog").open);
  await a.click("cancel");
  assert.deepEqual(a.style(), saved);
  assert.equal(a.sent("settings").length, 0);
  await a.push({});
  assert.deepEqual(a.style(), saved);
});

test("typed settings and an open download form are not reset by live updates", async () => {
  const a = await app({ jobs: [job({ status: "downloading", done: 1 })] });
  await a.click("settings");
  a.get("save-to").value = "D:\\New";
  a.get("tray-setting").checked = false;
  await a.push({ jobs: [job()] });
  assert.equal(a.get("save-to").value, "D:\\New");
  assert.equal(a.get("tray-setting").checked, false);
  await a.click("cancel");
  await a.click("new");
  a.get("urls").value = "https://example.test/a";
  a.get("filename").value = "mine.zip";
  await a.push({ jobs: [] });
  assert.equal(a.get("urls").value, "https://example.test/a");
  assert.equal(a.get("filename").value, "mine.zip");
});

test("automatic mirrors default on for older installations and can be switched off independently", async () => {
  const a = await app();
  await a.click("settings");
  assert.equal(a.get("auto-mirrors").checked, true);
  a.get("auto-mirrors").checked = false;
  await a.click("accept");
  const { settings: next } = a.sent("settings")[0];
  assert.equal(next.auto_mirrors, false);
  assert.equal(next.connections, 8);
  assert.equal(next.auto_resume, true);
  const restored = await app({ saved: next });
  await restored.click("settings");
  assert.equal(restored.get("auto-mirrors").checked, false);
});

test("Save sends fourteen plain hex colors and leaves unrelated preferences alone", async () => {
  const a = await appearance({ saved: { concurrent: 5, retries: 7 } });
  await a.edit("accent", "#ABCDEF");
  a.current.settings = settings({ concurrent: 5, retries: 7, theme: "custom" });
  await a.click("accept");
  assert.equal(a.sent("settings").length, 1);
  const { settings: next } = a.sent("settings")[0];
  assert.equal(next.theme, "custom");
  assert.deepEqual(Object.keys(next.palette).sort(), [...a.themes.keys].sort());
  for (const value of Object.values(next.palette)) assert.match(value, /^#[0-9a-f]{6}$/);
  assert.equal(next.palette.accent, "#abcdef");
  assert.deepEqual([next.folder, next.concurrent, next.retries, next.torrent_limit], ["C:\\Downloads", 5, 7, 262144]);
  assert.equal(a.get("dialog").open, false);
});

test("a rejected save keeps the draft, shows the reason as text and can still be canceled", async () => {
  const message = "Could not save <em>settings</em>";
  const a = await appearance({ answers: { settings() { throw new Error(message); } } });
  const saved = a.style();
  await a.edit("base", "#101010");
  await a.click("accept");
  assert.ok(a.get("dialog").open);
  assert.equal(a.get("dialog-error").textContent, message);
  assert.equal(a.doc.querySelectorAll("em").length, 0);
  assert.equal(a.style()["--bg"], "#101010");
  assert.equal(a.get("accept").disabled, false);
  await a.click("cancel");
  assert.deepEqual(a.style(), saved);
});

test("incomplete colors and unreadable backgrounds are never previewed or saved", async () => {
  const a = await appearance();
  const saved = a.style();
  await a.edit("text", "url(x)");
  assert.deepEqual(a.style(), saved);
  await a.click("accept");
  assert.match(a.get("dialog-error").textContent, /hex code/);
  await a.edit("text", "#fff3fa");
  await a.edit("base", "#ffffff");
  assert.notEqual(a.style()["--bg"], "#ffffff");
  await a.click("accept");
  assert.match(a.get("dialog-error").textContent, /can’t be read/);
  assert.equal(a.sent("settings").length, 0);
});

test("a damaged saved palette is ignored by the page and by Palette Studio", async () => {
  const a = await appearance({ saved: { theme: "custom", palette: { base: "red;--x:1", other: "#000000" } } });
  assert.equal(a.doc.documentElement.dataset.theme, "dark");
  assert.deepEqual(a.style(), {});
  for (const el of a.doc.querySelectorAll("[data-hex]")) assert.match(el.value, /^#[0-9A-F]{6}$/);
  assert.ok(!a.get("dialog").innerHTML.includes("--x"));
});

test("the macOS Edit menu can paste links without intercepting text field edits", async () => {
  const a = await app({ platform: "macos", saved: { folder: "/Users/Me/Downloads" } });
  assert.match(a.get("new").title, /⌘N/);
  assert.match(a.get("empty-button").textContent, /⌘ V/);
  const send = target => Element.prototype.fire.call(a.doc, "paste", {
    target, clipboardData: { getData: () => "https://example.test/a" },
  });
  send(a.get("search"));
  assert.equal(a.get("dialog").open, false);
  send(a.doc.body);
  await turn();
  assert.equal(a.get("urls").value, "https://example.test/a");
  assert.deepEqual(a.sent("paste"), []);
  assert.deepEqual(a.sent("add"), []);
});

test("macOS Command-click makes a multiple selection and the app prompt is native", async () => {
  const a = await app({ platform: "macos", jobs: [job(), job({ id: "job-2" })] });
  const [one, two] = a.doc.querySelectorAll(".item");
  for (const row of [one, two]) row.click({ metaKey: true });
  assert.ok(one.querySelector("input").checked && two.querySelector("input").checked);
  two.click({ metaKey: true });
  assert.ok(one.querySelector("input").checked && !two.querySelector("input").checked);
  one.querySelector(".more").click();
  a.menu("Open file").click();
  await turn();
  assert.match(a.get("open-prompt").textContent, /its default app/);
  assert.doesNotMatch(a.get("open-prompt").textContent, /Windows|MPC-HC/);
});

test("a missing Linux tray does not erase the preference and native folder paths survive saving", async () => {
  const folder = "/tmp/Test: reports. ";
  const a = await app({ platform: "linux", saved: { folder, tray: true } });
  a.rill.tray(false);
  await a.click("settings");
  assert.equal(a.get("tray-setting").disabled, true);
  assert.equal(a.get("tray-setting").checked, false);
  await a.click("accept");
  const next = a.sent("settings")[0].settings;
  assert.equal(next.tray, true);
  assert.equal(next.folder, folder);
});

test("a file opens only after its confirmation, once, and Cancel opens nothing", async () => {
  const a = await app({ jobs: [job()] });
  const ask = async () => {
    a.doc.querySelectorAll(".more")[0].click();
    a.menu("Open file").click();
    await turn();
  };
  await ask();
  assert.match(a.get("open-prompt").textContent, /default Windows app/);
  assert.match(a.get("dialog").textContent, /report\.pdf.*Only open files from sources you trust/s);
  assert.equal(a.doc.activeElement, a.get("cancel"));
  await a.click("cancel");
  assert.equal(a.sent("open").length, 0);
  await ask();
  await a.click("accept");
  assert.deepEqual(a.sent("open"), [{ cmd: "open", job: "job-1", confirmed: true, choose: false }]);
  assert.equal(a.get("dialog").open, false);
});

test("Open file names MPC-HC before consent and sends only a job and fixed choices", async () => {
  const a = await app({
    jobs: [job({ name: "clip.mp4", note: "Internet download" })],
    answers: { open_app: () => ({ mpcHc: true }) },
  });
  a.doc.querySelectorAll(".more")[0].click();
  a.menu("Open file").click();
  await turn();
  assert.deepEqual(a.sent("open_app"), [{ cmd: "open_app", job: "job-1" }]);
  assert.match(a.get("open-prompt").textContent, /clip\.mp4.*MPC-HC.*Internet download.*sources you trust/s);
  assert.equal(a.sent("open").length, 0);
  await a.click("accept");
  assert.deepEqual(a.sent("open"), [{ cmd: "open", job: "job-1", confirmed: true, choose: false, mpcHc: true }]);
});

test("Open with… stays available during app lookup and a late result cannot change another dialog", async () => {
  let finish;
  const a = await app({
    jobs: [job()],
    answers: { open_app: () => new Promise((resolve) => { finish = resolve; }) },
  });
  a.doc.querySelectorAll(".more")[0].click();
  a.menu("Open file").click();
  await turn();
  assert.equal(a.get("accept").disabled, true);
  await a.click("choose-app");
  assert.deepEqual(a.sent("open"), [{ cmd: "open", job: "job-1", confirmed: true, choose: true }]);
  await a.click("settings");
  finish({ mpcHc: true });
  await turn();
  assert.equal(a.get("dialog-title").textContent, "Settings");
  assert.equal(a.get("dialog-error").hidden, true);
  assert.equal(a.sent("open").length, 1);
});

test("a stalled open allows one confirmed chooser and no automatic retry", async () => {
  const finish = [];
  const a = await app({
    jobs: [job()],
    answers: { open: () => new Promise((resolve) => finish.push(resolve)) },
  });
  const ask = async (name) => {
    a.doc.querySelectorAll(".more")[0].click();
    a.menu(name).click();
    await turn();
  };
  await ask("Open file");
  await a.click("accept");
  await ask("Open file");
  assert.match(a.get("open-prompt").textContent, /may still open/);
  await a.click("cancel");
  await ask("Open with…");
  assert.equal(a.sent("open").length, 1);
  await a.click("accept");
  await ask("Open file");
  assert.match(a.get("toast").textContent, /chooser is already open/);
  assert.deepEqual(a.sent("open").map((m) => m.choose), [false, true]);
  finish[0]({ missingHandler: true });
  finish[1](null);
  await turn();
  assert.equal(a.get("dialog").open, false);
  assert.equal(a.sent("open").length, 2);
});

test("removing downloads needs confirmation and names exactly the selected items", async () => {
  const a = await app({ jobs: [job(), job({ id: "job-2", name: "other.pdf" })] });
  a.doc.querySelectorAll(".item")[1].querySelector(".checkcell").click();
  await a.click("remove");
  assert.equal(a.sent("action").length, 0);
  await a.click("cancel");
  assert.equal(a.sent("action").length, 0);
  await a.click("remove");
  await a.click("accept");
  assert.deepEqual(a.sent("action"), [{ cmd: "action", action: "remove", ids: ["job-2"] }]);
});

test("fresh links open only the saved page for a confirmed job", async () => {
  const j = job({ status: "failed", done: 128, total: 1024, expired: true, source_page: "https://files.example.test/original" });
  const a = await app({ jobs: [j] });
  a.doc.querySelectorAll(".item")[0].querySelector(".file").click();
  await a.click("inspect-details");
  await a.click("renew-link");
  assert.equal(a.get("dialog-title").textContent, "Get a fresh link");
  assert.match(a.get("dialog").textContent, /files\.example\.test/);
  assert.equal(a.sent("open_source").length, 0);
  await a.click("open-source");
  assert.deepEqual(a.sent("open_source"), [{ cmd: "open_source", job: j.id, confirmed: true }]);
  assert.ok(a.get("dialog").open);
  assert.equal(a.sent("renew_link").length, 0);
});

test("links handed over by the browser wait in the form until the user downloads them", async () => {
  const a = await app({ answers: { add: () => ["job-9"] } });
  a.rill.prefill("https://example.test/one");
  await turn();
  assert.equal(a.get("urls").value, "https://example.test/one");
  assert.equal(a.sent("add").length, 0);
  a.rill.prefill("https://example.test/two");
  assert.equal(a.get("urls").value, "https://example.test/one\nhttps://example.test/two");
  await a.click("cancel");
  assert.equal(a.sent("add").length, 0);
  a.rill.prefill("https://example.test/three");
  await turn();
  await a.click("accept");
  assert.equal(a.sent("add").length, 1);
  assert.equal(a.sent("add")[0].input.urls, "https://example.test/three");
});

test("a link that arrives during another dialog waits without replacing unsaved work", async () => {
  const a = await appearance();
  await a.edit("base", "#101010");
  a.rill.prefill("https://example.test/later");
  await turn();
  assert.equal(a.get("dialog").dataset.modal, "settings");
  assert.equal(a.style()["--bg"], "#101010");
  assert.equal(a.get("dialog-wait").hidden, false);
  await a.click("cancel");
  await turn();
  assert.equal(a.get("dialog").dataset.modal, "add");
  assert.equal(a.get("urls").value, "https://example.test/later");
  assert.equal(a.sent("add").length, 0);
});

test("oversized UTF-8 requests stay local and leave the settings dialog usable", async () => {
  const a = await app();
  await a.click("settings");
  a.get("save-to").value = "海".repeat(6 * 1024 * 1024);
  await a.click("accept");
  assert.equal(a.sent("settings").length, 0);
  assert.match(a.get("dialog-error").textContent, /too large/);
  assert.equal(a.get("accept").disabled, false);
  await a.click("cancel");
  assert.equal(a.get("dialog").open, false);
});

test("the installer can show setup once without connecting the browser", async () => {
  const a = await app({ answers: { integrations: () => ({ welcome: true, extension: "C:\\Rill\\extension" }) } });
  assert.equal(a.get("dialog").open, true);
  assert.equal(a.get("dialog-title").textContent, "Browser extension");
  assert.deepEqual([...a.sent("setup_browser"), ...a.sent("integration")], []);
  await a.click("cancel");
  assert.equal(a.get("dialog").open, false);
});

test("browser setup changes nothing until its button or switch is used", async () => {
  const a = await app();
  await a.click("integrations");
  assert.deepEqual([...a.sent("setup_browser"), ...a.sent("integration")], []);
  assert.equal(a.get("bridge").checked, false);
  await a.click("setup-chrome");
  assert.deepEqual(a.sent("setup_browser"), [{ cmd: "setup_browser", edge: false }]);
  assert.equal(a.sent("integration").length, 0);
});

test("Store setup sends one fixed action and the manual fallback remains usable", async () => {
  const links = { store: true, native: false, extension: "C:\\Rill\\extension" };
  const a = await app({ answers: {
    integrations: () => links,
    install_extension: () => { links.native = true; },
  } });
  await a.click("integrations");
  assert.equal(a.sent("install_extension").length, 0);
  assert.equal(a.get("bridge").checked, false);
  await a.click("install-extension");
  assert.deepEqual(a.sent("install_extension"), [{ cmd: "install_extension" }]);
  assert.equal(a.get("bridge").checked, true);
  assert.equal(a.sent("copy").length, 0);
  assert.equal(a.get("setup-chrome").disabled, false);
  await a.click("setup-edge");
  assert.deepEqual(a.sent("setup_browser"), [{ cmd: "setup_browser", edge: true }]);
});

test("refreshing a partial keeps errors in the form and uses only the selected job", async () => {
  let attempts = 0;
  const a = await app({
    jobs: [job({ status: "failed", done: 6, expired: true, name: "<b>file</b>.pdf" })],
    answers: { renew_link: () => { if (++attempts === 1) throw new Error("Version changed"); } },
  });
  a.doc.querySelectorAll(".file")[0].click();
  await a.click("inspect-details");
  assert.equal(a.get("renew-link").hidden, false);
  await a.click("renew-link");
  assert.equal(a.get("dialog").dataset.modal, "renew");
  assert.equal(a.get("fresh-url").value, "");
  await a.click("accept");
  assert.equal(a.sent("renew_link").length, 0);
  const url = "https://example.test/report.pdf?token=fresh";
  a.get("fresh-url").value = url;
  await a.click("accept");
  assert.equal(a.get("dialog-error").textContent, "Version changed");
  assert.equal(a.get("fresh-url").value, url);
  assert.equal(a.get("fresh-url").readOnly, false);
  await a.click("accept");
  assert.equal(a.get("dialog").open, false);
  assert.deepEqual(a.sent("renew_link"), Array(2).fill({ cmd: "renew_link", job: "job-1", url }));
  assert.equal(a.sent("add").length, 0);
});

test("refresh link is available for incomplete direct downloads only", async () => {
  for (const [more, visible] of [
    [{}, true], [{ status: "failed" }, true], [{ done: 0 }, false], [{ total: null }, false],
    [{ status: "downloading" }, false], [{ status: "completed" }, false],
    [{ quality: "best" }, false], [{ zip: { name: "report.pdf" } }, false],
    [{ torrent: { hash: "a".repeat(40), files: 1 } }, false],
  ]) {
    const a = await app({ jobs: [job({ status: "paused", done: 1, ...more })] });
    a.doc.querySelectorAll(".more")[0].click();
    assert.equal(!!a.menu("Refresh download link"), visible);
  }
});

test("private torrent links and internal file identifiers are not offered for copying", async () => {
  const magnet = "magnet:?xt=urn:btih:" + "a".repeat(40);
  const torrent = { hash: "a".repeat(40), files: 1, uploaded: 0 };
  for (const [more, offered] of [[{}, true], [{ private: true }, false], [{ from_file: true }, false]]) {
    const a = await app({ jobs: [job({ url: magnet, torrent: { ...torrent, ...more } })] });
    a.doc.querySelectorAll(".file")[0].click();
    await a.click("inspect-details");
    assert.equal(!!a.get("copy-link"), offered);
    await a.click("cancel");
    a.doc.querySelectorAll(".more")[0].click();
    assert.equal(!!a.menu("Copy magnet link"), offered);
  }
});

test("the desktop page is self-contained and every file it names is served by the app", () => {
  assert.doesNotMatch(page, /\son\w+\s*=|javascript:|https?:\/\//i);
  const names = [...page.matchAll(/<(?:script|link|img)\b[^>]*?\b(?:src|href)="([^"]+)"/g)].map((m) => m[1]);
  assert.ok(names.includes("app.js") && names.includes("themes.js"));
  for (const name of names) assert.ok(native.includes(`"/${name}"`), name);
  assert.equal([...page.matchAll(/<script\b[^>]*>([^<]*)/g)].filter((m) => m[1].trim()).length, 0);
});

test("the webview keeps its page policy, single destination and release settings", () => {
  const policy = /"Content-Security-Policy","([^"]+)"/.exec(native)[1].split(";").map((s) => s.trim());
  for (const rule of ["default-src 'none'", "script-src 'self'", "style-src 'self'", "frame-ancestors 'none'", "base-uri 'none'",
    "form-action 'none'", "object-src 'none'"]) assert.ok(policy.includes(rule), rule);
  assert.ok(native.includes('matches!(url.as_str(), APP | BASE | "about:blank")'));
  assert.ok(native.includes("wry::NewWindowResponse::Deny"));
  assert.ok(native.includes(".with_download_started_handler(|_, _| false)"));
  assert.ok(native.includes(".with_devtools(cfg!(debug_assertions))"));
  assert.match(native, /#\[cfg\(all\(windows, debug_assertions\)\)\]\s*let flags = if let[\s\S]{0,400}remote-debugging-port/);
  assert.match(native, /ensure!\(arg\["confirmed"\] == true/);
});

test("extension scripts build their interface without parsing strings as HTML", () => {
  const scripts = readdirSync(join(root, "extension")).filter((name) => name.endsWith(".js"));
  assert.ok(scripts.includes("popup.js") && scripts.includes("hover.js"));
  for (const name of scripts) {
    assert.doesNotMatch(read("extension/" + name),
      /\b(?:innerHTML|outerHTML|insertAdjacentHTML|setHTMLUnsafe|createContextualFragment|DOMParser)\b|document\.write/, name);
  }
});
