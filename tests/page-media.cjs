"use strict";

// Tiny isolated-world fixture. No browser, network, or dependencies. A trusted
// click here is a direct call to the extension's listener, not a DOM event.
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const { runInNewContext } = require("node:vm");
const filename = join(__dirname, "../extension/page-media.js");
const script = readFileSync(filename, "utf8");
const turn = () => new Promise(resolve => setImmediate(resolve));

class Element {
  nodeType = 1;
  children = [];
  dataset = {};
  style = {};
  listeners = {};
  constructor(tag, attrs = {}) {
    this.tag = tag;
    this.attrs = attrs;
    this.dataset.testid = attrs["data-testid"];
  }
  addEventListener(name, fn, { signal } = {}) {
    this.listeners[name] = fn;
    signal?.addEventListener("abort", () => delete this.listeners[name]);
  }
  append(el) { el.parentElement = this; this.children.push(el); }
  add(tag, attrs) { const el = new Element(tag, attrs); this.append(el); return el; }
  remove() {
    this.parentElement.children = this.parentElement.children.filter(el => el !== this);
    this.parentElement = null;
  }
  replaceChildren() { this.children = []; }
  get firstElementChild() { return this.children[0]; }
  get isConnected() { return this.tag === "html" || !!this.parentElement?.isConnected; }
  attachShadow({ mode }) { assert.equal(mode, "closed"); return this.root = new Element("shadow"); }
  getAttribute(key) { return this.attrs[key]; }
  setAttribute(key, value) { this.attrs[key] = value; }
  focus() {
    let root = this;
    while (root.parentElement) root = root.parentElement;
    root.activeElement = this;
  }
  contains(el) { return el === this || !!el?.parentElement && this.contains(el.parentElement); }
  matches(selector) {
    return selector.split(/,\s*/).some(part => {
      if (part === ":hover") return this.hovered;
      if (part === ":focus-within") return this.focusWithin;
      if (part.startsWith("#")) return (this.id || this.attrs.id) === part.slice(1);
      if (part.startsWith(".")) return (this.className || this.attrs.class || "").split(" ").includes(part.slice(1));
      if (part.endsWith(":not(a)") && this.tag === "a") return false;
      const [, tag, key, op, value] = /^([\w-]+)?(?:\[([\w-]+)(?:(\*?=)"([^"]+)")?\])?/.exec(part);
      if (tag && this.tag !== tag) return false;
      if (!key) return !!tag;
      if (!op) return key in this.attrs;
      return op === "=" ? this.attrs[key] === value : this.attrs[key]?.includes(value);
    });
  }
  closest(selector) { return this.matches(selector) ? this : this.parentElement?.closest(selector); }
  querySelectorAll(selector) {
    return this.children.flatMap(el => [...(el.matches(selector) ? [el] : []), ...el.querySelectorAll(selector)]);
  }
  querySelector(selector) { return this.querySelectorAll(selector)[0]; }
  getClientRects() { return this.rect === null ? [] : [this.getBoundingClientRect()]; }
  getBoundingClientRect() { return this.rect || { left: 80, top: 120, right: 520, bottom: 320 }; }
  get offsetHeight() { return 225; }
  get offsetWidth() { return 244; }
}

function page(url = "https://x.com/home") {
  const window = new Element("window");
  const document = new Element("document");
  document.createElement = tag => new Element(tag);
  document.elementsFromPoint = () => [];
  const html = document.documentElement = document.add("html");
  window.top = window;
  const messages = [], frames = new Map(), storage = new Set(), timers = new Map();
  let timerId = 0;
  const observers = {};
  function observer(name) {
    return class {
      nodes = new Set();
      constructor(fn) { this.fn = fn; observers[name] = this; }
      observe(el) { this.nodes.add(el); }
      unobserve(el) { this.nodes.delete(el); }
      disconnect() { this.nodes.clear(); }
    };
  }
  const runtime = {
    reply: { ok: true },
    sendMessage(msg) { messages.push(structuredClone(msg)); return this.reply; },
  };
  const context = {
    window, document, URL, location: new URL(url), innerWidth: 900, innerHeight: 700, AbortController,
    chrome: { runtime, storage: { local: { onChanged: {
      addListener(fn) { storage.add(fn); }, removeListener(fn) { storage.delete(fn); },
    } } } },
    IntersectionObserver: observer("view"), ResizeObserver: observer("size"), MutationObserver: observer("dom"),
    getComputedStyle: el => ({ visibility: el.visibility || "visible", objectFit: el.objectFit }),
    requestAnimationFrame(fn) { frames.set(1, fn); return 1; },
    cancelAnimationFrame(id) { frames.delete(id); },
    setTimeout(fn, ms) { timers.set(++timerId, { fn, ms }); return timerId; },
    clearTimeout(id) { timers.delete(id); },
  };
  function paint() {
    const fn = frames.get(1);
    frames.clear();
    fn?.();
  }
  function view(visible = true) {
    observers.view.fn([...observers.view.nodes].map(target => ({ target, isIntersecting: visible })));
    paint();
  }
  function run() { runInNewContext(script, context, { filename }); if (observers.view) view(); }
  function change(target, addedNodes = [], removedNodes = []) {
    observers.dom.fn([{ target, addedNodes, removedNodes, type: addedNodes.length || removedNodes.length ? "childList" : "attributes" }]);
    paint();
  }
  const root = () => html.querySelector("[data-rill-media]")?.root;
  const button = label => root()?.querySelectorAll("button").find(el => el.textContent === label && !el.hidden);
  const options = (index = 0) => root().querySelectorAll(".options").filter(el => !el.hidden)[index];
  function click(label, isTrusted = true) {
    const target = typeof label === "string" ? button(label) : label;
    assert.ok(target, "Missing button " + label);
    if (isTrusted) target.focus();
    root().listeners.click({ isTrusted, target, stopPropagation() {} });
  }
  return {
    html, context, observers, storage, messages, runtime, run, view, change, paint, root, button, options, click, timers,
    expire() {
      for (const [id, { fn }] of timers) { timers.delete(id); fn(); }
    },
    hover(target, active = true, relatedTarget) {
      for (let el = target; el; el = el.parentElement) el.hovered = active;
      document.listeners[active ? "pointerover" : "pointerout"]({ target, relatedTarget });
      paint();
    },
    focusPlayer(target, active = true) {
      for (let el = target; el; el = el.parentElement) el.focusWithin = active;
      document.listeners[active ? "focusin" : "focusout"]({ target });
      paint();
    },
    triggers: () => root().querySelectorAll("button").filter(el => el.className === "trigger" && !el.hidden),
    panel: () => root().querySelector("section"),
    navigate(href) { context.location.href = href; window.listeners.popstate(); paint(); },
  };
}

function post(parent, href, attrs) {
  const article = parent.add("article", attrs);
  if (href) article.add("a", { href }).add("time");
  const media = article.add("div", { "data-testid": "videoComponent" });
  media.add("div", { "data-testid": "videoPlayer" }).add("video", { src: "blob:https://x.com/local" });
  return { article, media };
}

test("Download sends best in one trusted click and guards the same URL through menu and cell changes", async () => {
  const p = page();
  const href = "/clip/status/47/video/2";
  const { article } = post(p.html, href + "?via=feed");
  const pending = Promise.withResolvers();
  p.runtime.reply = pending.promise;
  p.run();
  const main = p.button("Download");
  const arrow = p.options();
  assert.equal(main.parentElement, arrow.parentElement);
  assert.equal(main.getAttribute("aria-haspopup"), undefined);
  assert.match(main.getAttribute("aria-label"), /Download.*best/i);
  assert.equal(arrow.getAttribute("aria-label"), "Download options");
  assert.equal(arrow.getAttribute("aria-haspopup"), "dialog");
  assert.equal(arrow.getAttribute("aria-controls"), p.panel().id);
  assert.equal(arrow.getAttribute("aria-expanded"), "false");
  p.click(main, false);
  assert.deepEqual(p.messages, []);
  p.click(main);
  assert.ok(p.panel().hidden);
  assert.equal(main.textContent, "Sending…");
  assert.equal(main.getAttribute("aria-disabled"), "true");
  assert.deepEqual(p.messages, [{ type: "rill-media", action: "media", url: "https://x.com" + href, quality: "best" }]);
  p.click(main);
  p.click(arrow);
  assert.equal(arrow.getAttribute("aria-expanded"), "true");
  assert.equal(p.button("Best video").getAttribute("aria-disabled"), "true");
  p.click("Best video");
  p.click("Check qualities");
  p.click(arrow);
  assert.ok(p.panel().hidden);
  article.remove();
  const replacement = post(p.html, href);
  p.change(p.html, [replacement.article], [article]);
  p.view();
  const next = p.triggers()[0];
  assert.notEqual(next, main);
  assert.equal(next.textContent, "Sending…");
  p.click(next);
  pending.resolve({ ok: true });
  await turn();
  assert.equal(next.textContent, "Queued");
  assert.equal(next.title, "Added to queue");
  p.click(next);
  assert.equal(p.messages.length, 1);
  assert.equal(p.timers.size, 1);
  p.expire();
  assert.equal(next.textContent, "Download");
  assert.equal(next.getAttribute("aria-disabled"), "false");
  assert.equal(p.timers.size, 0);
});

test("a disconnected extension reports an inline error, allows an explicit retry and cancels timers on disable", async () => {
  const p = page();
  post(p.html, "/user/status/90");
  p.run();
  const main = p.button("Download");
  p.runtime.reply = Promise.reject(new Error("Disconnected"));
  p.click(main);
  await turn();
  assert.equal(main.textContent, "Try again");
  assert.match(main.parentElement.querySelector(".reason").textContent, /Check Rill/);
  assert.equal(main.parentElement.dataset.state, "error");
  assert.match(main.title, /Check Rill before retrying/);
  assert.equal(main.getAttribute("aria-disabled"), "false");
  assert.equal(p.messages.length, 1);
  assert.ok(p.panel().hidden);
  p.runtime.reply = { ok: false, error: "Unable to start" };
  p.click(main);
  assert.equal(p.timers.size, 0);
  await turn();
  assert.equal(main.title, "Unable to start");
  assert.equal(p.messages.length, 2);
  p.click(p.options());
  assert.equal(p.panel().querySelector(".status").textContent, "Unable to start");
  for (const listener of p.storage) listener({ pageButtons: { newValue: false } });
  assert.equal(p.timers.size, 0);
  assert.equal(p.root(), undefined);
  assert.deepEqual(Object.keys(p.context.document.listeners), []);
});

test("an old direct request cannot relabel a recycled X video or come back after opt-out", async () => {
  const p = page();
  const { article } = post(p.html, "/a/status/12");
  p.run();
  const main = p.button("Download");
  const link = article.querySelector("a");
  link.attrs.href = "/b/status/23";
  p.click(main); // A cell changed just before the mutation observer ran.
  assert.equal(p.messages.length, 0);
  p.paint();
  const first = Promise.withResolvers();
  p.runtime.reply = first.promise;
  p.click(main);
  assert.equal(p.messages[0].url, "https://x.com/b/status/23");
  link.attrs.href = "/c/status/34";
  p.change(link);
  assert.equal(main.textContent, "Download");
  first.resolve({ ok: true });
  await turn();
  assert.equal(main.textContent, "Download");
  const second = Promise.withResolvers();
  p.runtime.reply = second.promise;
  p.click(main);
  assert.equal(p.messages[1].url, "https://x.com/c/status/34");
  for (const listener of p.storage) listener({ pageButtons: { newValue: false } });
  second.resolve({ ok: true });
  await turn();
  assert.equal(p.timers.size, 0);
  assert.equal(p.root(), undefined);
});

test("a blob-backed feed post uses its timestamp and only trusted, explicit requests", async () => {
  const p = page();
  const { article } = post(p.html, "/clip/status/18446744073709551615?s=20#track");
  article.add("div", { "data-testid": "tweetText" }).add("a", { href: "/other/status/8/video/1" });
  article.add("a", { href: "/clip/status/18446744073709551615/analytics" });
  p.html.add("article").add("img");
  p.html.add("video");
  p.run();
  p.run();
  assert.equal(p.triggers().length, 1);
  assert.equal(p.storage.size, 1);
  p.click(p.options(), false);
  p.click("Download", false);
  assert.ok(p.panel().hidden);
  p.click(p.options());
  p.click("Animated GIF", false);
  p.click("Check qualities", false);
  assert.deepEqual(p.messages, []);
  assert.equal(p.root().activeElement, p.button("Best video"));
  p.runtime.reply = { ok: true, heights: [0, 144, 1080, "720", 1080, 720, -1, 2.5, 16385], title: "<img>" };
  p.click("Check qualities");
  p.click("Check qualities");
  await turn();
  const url = "https://x.com/clip/status/18446744073709551615";
  assert.deepEqual(p.messages, [{ type: "rill-media", action: "inspect", url }]);
  assert.deepEqual(p.panel().querySelectorAll("button").filter(el => el.dataset.quality?.startsWith("height:"))
    .map(el => el.textContent), ["1080p", "720p", "144p"]);
  assert.equal(p.root().activeElement, p.button("1080p"));
  p.click("720p");
  p.click("Best video");
  await turn();
  assert.equal(p.messages.length, 2);
  assert.deepEqual(p.messages[1], { type: "rill-media", action: "media", url, quality: "height:720" });
  assert.equal(p.panel().querySelector(".status").textContent, "Added to queue");
  p.root().listeners.keydown({ key: "Escape", stopPropagation() {}, preventDefault() {} });
  assert.ok(p.panel().hidden);
  assert.equal(p.root().activeElement, p.options());
});

test("verification hints follow only the canonical clip and checking again is always manual", async () => {
  const url = "https://www.youtube.com/watch?v=abCD12_34-x";
  const p = page(url + "&list=private&t=30"), copies = [];
  p.context.navigator = { clipboard: { async writeText(text) { copies.push(text); } } };
  p.html.add("video");
  p.run();
  p.click(p.options());
  const note = p.panel().querySelector(".public-note"), notice = p.panel().querySelector(".notice");
  assert.match(note.textContent, /Public videos only.*browser sign-in/);
  assert.equal(p.button("Copy link"), undefined);
  p.runtime.reply = { ok: false, code: "media-verification", error: "Untrusted details" };
  p.click("Check qualities");
  await turn();
  assert.equal(p.messages.length, 1);
  assert.equal(note.hidden, true);
  assert.equal(notice.hidden, false);
  assert.match(notice.textContent, /Likely blocked.*bot check.*browser sign-in.*download option/);
  assert.equal(p.button("Open in Rill"), undefined);
  assert.equal(p.triggers()[0].textContent, "Likely blocked");
  assert.equal(p.button("Best video").getAttribute("aria-disabled"), "false");
  assert.equal(p.button("Animated GIF").getAttribute("aria-describedby"), notice.id);
  p.click("Copy link", false);
  assert.deepEqual(copies, []);
  p.click("Copy link");
  await turn();
  assert.deepEqual(copies, [url]);
  assert.equal(p.panel().querySelector(".status").textContent, "Link copied.");
  p.navigate("https://www.youtube.com/watch?v=abcDef45_89");
  assert.equal(p.triggers()[0].textContent, "Download");
  p.click(p.options());
  assert.equal(notice.hidden, true);
  assert.equal(p.button("Retry check"), undefined);
  assert.equal(p.button("Copy link"), undefined);
  p.navigate(url + "&t=90");
  p.click(p.options());
  assert.equal(notice.hidden, false);
  assert.equal(p.messages.length, 1);
  const delayed = Promise.withResolvers();
  p.context.navigator.clipboard.writeText = () => delayed.promise;
  p.click("Copy link");
  p.runtime.reply = { ok: true, heights: [720] };
  p.click("Retry check");
  p.click("Retry check");
  await turn();
  delayed.resolve();
  await turn();
  assert.equal(p.panel().querySelector(".status").textContent, "Choose a resolution to download.");
  assert.equal(p.messages.length, 2);
  assert.ok(p.messages.every(m => m.action === "inspect" && m.url === url));
  assert.equal(p.timers.size, 0);
  assert.equal(notice.hidden, true);
  assert.equal(note.hidden, false);
  assert.equal(p.button("Copy link"), undefined);
  assert.equal(p.root().activeElement, p.button("720p"));
  assert.equal(p.triggers()[0].textContent, "Download");
});

test("sign-in hints expire without automatically retrying or blocking a deliberate queue request", async () => {
  const p = page();
  post(p.html, "/owner/status/312/?s=3");
  post(p.html, "/other/status/810");
  p.run();
  p.click(p.options());
  p.runtime.reply = { ok: false, code: "media-signin" };
  p.click("Check qualities");
  await turn();
  assert.match(p.panel().querySelector(".notice").textContent, /sign-in or verification/);
  assert.equal(p.triggers()[1].textContent, "Download");
  assert.equal(p.timers.size, 1);
  assert.equal([...p.timers.values()][0].ms, 180000);
  p.click("Copy link");
  await turn();
  assert.match(p.panel().querySelector(".status").textContent, /https:\/\/x.com\/owner\/status\/312$/);
  p.runtime.reply = { ok: true };
  p.click("Audio only");
  await turn();
  assert.equal(p.panel().querySelector(".status").textContent, "Added to queue");
  assert.equal(p.messages.length, 2);
  assert.equal(p.messages[1].quality, "audio");
  p.expire();
  assert.equal(p.messages.length, 2);
  assert.equal(p.button("Retry check"), undefined);
  assert.ok(p.button("Check qualities"));
  assert.equal(p.panel().querySelector(".notice").hidden, true);
  assert.equal(p.triggers()[0].textContent, "Download");
});

test("a rejected handoff shows only explicit recovery choices and drops its warning on disable", async () => {
  const p = page();
  post(p.html, "/owner/status/342");
  p.run();
  p.runtime.reply = { ok: false, code: "media-signin", error: "Sign in required" };
  p.click("Download");
  await turn();
  p.click(p.options());
  assert.equal(p.button("Open in Rill"), undefined);
  assert.ok(p.button("Retry check"));
  assert.ok(p.button("Copy link"));
  assert.equal(p.timers.size, 2);
  for (const listener of p.storage) listener({ pageButtons: { newValue: false } });
  assert.equal(p.timers.size, 0);
});

test("quoted, nested, and indexed links stay with their own players", () => {
  const p = page("https://mobile.twitter.com/reader/status/15");
  const { article } = post(p.html, "/original/status/101");
  article.add("a", { href: "/original/status/101/video/2?ref=abc" });
  const quote = article.add("div", { role: "link" });
  quote.add("a", { href: "https://x.com/quoted/status/123?s=20" }).add("time");
  quote.add("video");
  post(article, "/i/web/status/456");
  const other = p.html.add("article");
  other.add("a", { href: "/other/status/890/photo/3" }).add("video");
  p.run();
  assert.equal(p.triggers().length, 4);
  for (const [index] of p.triggers().entries()) {
    p.click(p.options(index));
    p.click("Animated GIF");
  }
  assert.deepEqual(p.messages.map(m => m.url), [
    "https://mobile.twitter.com/original/status/101/video/2",
    "https://x.com/quoted/status/123",
    "https://mobile.twitter.com/i/web/status/456",
    "https://mobile.twitter.com/other/status/890/photo/3",
  ]);
  assert.ok(p.messages.every(m => m.quality === "gif"));
});

test("dismisses stale targets during recycling and cleans up all observers on opt-out", async () => {
  const p = page();
  const { article } = post(p.html, "/old/status/1");
  p.run();
  p.click(p.options());
  const stamp = article.querySelector("a");
  stamp.attrs.href = "/new/status/2";
  p.click("Best video"); // React reused a cell before mutation delivery.
  p.paint();
  assert.ok(p.panel().hidden);
  assert.deepEqual(p.messages, []);
  const late = Promise.withResolvers();
  p.runtime.reply = late.promise;
  p.click(p.options());
  p.click("Check qualities");
  assert.equal(p.messages[0].url, "https://x.com/new/status/2");
  article.remove();
  p.change(p.html, [], [article]);
  assert.equal(p.triggers().length, 0);
  assert.equal(p.observers.view.nodes.size, 0);
  const added = post(p.html, "/second/status/3");
  p.change(p.html, [added.article]);
  p.view();
  p.click(p.options());
  late.resolve({ ok: true, heights: [1440] });
  await turn();
  assert.equal(p.button("1440p"), undefined);
  p.view(false);
  assert.ok(p.panel().hidden);
  assert.equal(p.triggers().length, 0);
  p.view();
  for (const listener of p.storage) listener({ pageButtons: { newValue: false } });
  assert.equal(p.root(), undefined);
  assert.equal(p.storage.size, 0);
  assert.ok(Object.values(p.observers).every(o => !o.nodes.size));
  assert.deepEqual(Object.keys(p.context.window.listeners), []);
  p.run();
  assert.equal(p.triggers().length, 1);
});

test("ignore hidden, ambiguous, unrelated and invalid links", () => {
  const p = page();
  post(p.html, "/a/status/123", { "aria-hidden": "true" });
  post(p.html, "/a/status/123").media.visibility = "hidden";
  for (const href of ["https://other.test/c/status/1", "https://x.com@x.com/c/status/1", "https://999.999.999.999/c/status/1",
    "/c/status/0", "/c/status/18446744073709551616", "/c/status/3/video/0", "/c/status/2/analytics"]) post(p.html, href);
  const { article } = post(p.html);
  article.add("a", { href: "/c/status/3" });
  article.add("a", { href: "/d/status/4" });
  p.run();
  assert.equal(p.triggers().length, 0);
  assert.deepEqual(p.messages, []);
  const elsewhere = page("https://youtube.com.example/watch?v=abCD12_34-x");
  elsewhere.run();
  assert.equal(elsewhere.root(), undefined);
});

test("a late inspection cannot cover up a subsequent send failure", async () => {
  const p = page("https://x.com/a/status/123/video/2?ref=hidden");
  post(p.html.add("div", { role: "dialog" }), "/a/status/123");
  post(p.html, "/b/status/456");
  p.run();
  p.click(p.options());
  const pending = Promise.withResolvers();
  p.runtime.reply = pending.promise;
  p.click("Check qualities");
  p.runtime.reply = { ok: false, error: "Could not send" };
  p.click("Animated GIF");
  await turn();
  pending.resolve({ ok: true, heights: [720] });
  await turn();
  assert.deepEqual(p.messages.map(m => m.url), Array(2).fill("https://x.com/a/status/123/video/2"));
  assert.equal(p.button("720p"), undefined);
  assert.equal(p.panel().querySelector(".status").textContent, "Could not send");
  p.click(p.options(1));
  p.click("Best video");
  assert.equal(p.messages.at(-1).url, "https://x.com/b/status/456");
});

test("feed churn leaves unrelated links alone and releases detached players", () => {
  const p = page();
  const feed = Array.from({ length: 100 }, (_, i) => post(p.html, "/demo/status/" + (i + 1)));
  p.run();
  const first = p.triggers()[0];
  let reads = 0;
  for (const { article } of feed) {
    const a = article.querySelector("a");
    a.getAttribute = key => { reads++; return a.attrs[key]; };
  }
  const text = { nodeType: 3 };
  p.change(feed[0].media, [text], [text]);
  p.context.window.listeners.scroll();
  p.paint();
  assert.equal(reads, 0);
  const link = feed[0].article.querySelector("a");
  link.attrs.href = "/different/status/987";
  p.change(link);
  assert.equal(reads, 1);
  assert.equal(first, p.triggers()[0]);
  const removed = feed.slice(1).map(item => item.article);
  for (const el of removed) el.remove();
  p.change(p.html, [], removed);
  assert.equal(p.observers.view.nodes.size, 1);
  assert.equal(p.triggers().length, 1);
  p.click(first);
  assert.equal(p.messages[0].url, "https://x.com/different/status/987");
});

test("show one control for duplicated players and stay clear of site overlays and fullscreen", () => {
  const p = page("https://x.com/sample/status/123/photo/2");
  const { article, media } = post(p.html);
  media.add("a", { href: "/sample/status/123/photo/2" });
  article.add("a", { href: "/sample/status/123/photo/2" }).add("video");
  p.run();
  assert.equal(p.triggers().length, 1);
  p.click(p.options());
  p.click("Animated GIF");
  assert.equal(p.messages[0].url, "https://x.com/sample/status/123/photo/2");
  const modal = p.html.add("div", { role: "dialog" });
  p.context.document.elementsFromPoint = () => [modal, article];
  p.change(p.html, [modal]);
  assert.equal(p.triggers().length, 0);
  assert.ok(p.panel().hidden);
  p.context.document.elementsFromPoint = () => [article];
  modal.remove();
  p.change(p.html, [], [modal]);
  assert.equal(p.triggers().length, 1);
  p.context.document.fullscreenElement = article;
  p.context.document.listeners.fullscreenchange();
  p.paint();
  assert.equal(p.triggers().length, 0);
});

test("each player in a mixed X post must have its own explicit media index, including intervening photos", () => {
  const p = page();
  const article = p.html.add("article");
  const base = "/artist/status/546";
  article.add("a", { href: base }).add("time");
  article.add("a", { href: base + "/photo/1" }).add("img");
  const wrap = article.add("a", { href: base });
  const second = wrap.add("div", { "data-testid": "videoComponent" });
  second.add("a", { href: base + "/video/2?source=home" });
  second.add("div", { "data-testid": "videoPlayer" }).add("video");
  article.add("a", { href: base + "/photo/3" }).add("img");
  article.add("a", { href: base + "/video/4" }).add("video");
  article.add("a", { href: base + "/video/2" }).add("video"); // A non-adjacent duplicate.
  article.add("video"); // No index, so the two other links cannot identify it.
  p.run();
  assert.equal(p.triggers().length, 2);
  for (const main of p.triggers()) p.click(main);
  assert.deepEqual(p.messages.map(m => m.url), ["https://x.com" + base + "/video/2", "https://x.com" + base + "/video/4"]);
});

test("an off-screen second X player makes a plain link or unrelated sibling index ambiguous", () => {
  for (const sibling of [false, true]) {
    const p = page("https://x.com/author/status/22/video/1");
    const article = p.html.add("article");
    const base = "/author/status/22";
    article.add("a", { href: base }).add("time");
    article.add("a", { href: base }).add("video");
    if (sibling) article.add("a", { href: base + "/video/1" });
    const offscreen = article.add("video");
    offscreen.rect = { top: 801, bottom: 1081, left: 30, right: 640 };
    p.run();
    p.observers.view.fn([{ target: offscreen, isIntersecting: false }]);
    p.paint();
    assert.equal(p.triggers().length, 0);
    assert.deepEqual(p.messages, []);
    offscreen.remove();
    p.change(article, [], [offscreen]);
    assert.equal(p.triggers().length, 1);
    // If another clip is inserted just before a click, re-check the whole post.
    article.append(offscreen);
    p.click("Download");
    assert.deepEqual(p.messages, []);
    p.paint();
    assert.equal(p.triggers().length, 0);
  }
});

test("a specific X link wins, then the matching modal URL, never an unrelated viewer or neighboring player", () => {
  const p = page("https://x.com/person/status/45/photo/4?ref=timeline");
  const dialog = p.html.add("div", { "aria-modal": "true" });
  const { article, media } = post(dialog, "/person/status/45");
  article.add("a", { href: "/person/status/45/video/1" });
  const explicit = media.add("a", { href: "/person/status/45/video/3" });
  post(dialog, "/reply/status/56");
  p.run();
  p.click(p.triggers()[0]);
  assert.equal(p.messages[0].url, "https://x.com/person/status/45/video/3");
  explicit.remove();
  p.change(media, [], [explicit]);
  p.click(p.triggers()[0]);
  assert.equal(p.messages[1].url, "https://x.com/person/status/45/photo/4");
  p.click(p.triggers()[1]);
  assert.equal(p.messages[2].url, "https://x.com/reply/status/56");
});

test("a separate X viewer only uses an explicit indexed permalink", () => {
  const p = page("https://x.com/home");
  p.html.add("div", { role: "dialog" }).add("video");
  p.run();
  assert.equal(p.triggers().length, 0);
  p.navigate("https://x.com/person/status/9/video/4?referrer=timeline");
  p.click(p.options());
  p.click("Animated GIF");
  assert.equal(p.messages[0].url, "https://x.com/person/status/9/video/4");
  p.navigate("https://x.com/person/status/9");
  assert.equal(p.triggers().length, 0);
});

test("a detached viewer gives a directly indexed link priority and rejects conflicting item indices", () => {
  const p = page("https://x.com/person/status/9/photo/4");
  const dialog = p.html.add("div", { role: "dialog" });
  const media = dialog.add("div", { "data-testid": "videoPlayer" });
  media.add("video");
  media.add("a", { href: "/person/status/9/video/3" });
  p.run();
  p.click("Download");
  assert.equal(p.messages[0].url, "https://x.com/person/status/9/video/3");
  const conflict = media.add("a", { href: "/person/status/9/video/2" });
  p.change(media, [conflict]);
  assert.equal(p.triggers().length, 0);
});

test("the nearest timestamp identifies an unmarked quote and opt-out discards a late reply", async () => {
  const p = page();
  const article = p.html.add("article");
  article.add("a", { href: "/author/status/100" }).add("time");
  const card = article.add("div");
  card.add("a", { href: "/quoted/status/200" }).add("time");
  card.add("video");
  p.run();
  const pending = Promise.withResolvers();
  p.runtime.reply = pending.promise;
  p.click(p.options());
  p.click("Check qualities");
  assert.equal(p.messages[0].url, "https://x.com/quoted/status/200");
  const oldRoot = p.root();
  for (const listener of p.storage) listener({ pageButtons: { newValue: false } });
  pending.resolve({ ok: true, title: "Late", heights: [720] });
  await turn();
  assert.equal(p.root(), undefined);
  assert.deepEqual(Object.keys(oldRoot.listeners), []);
  assert.equal(oldRoot.querySelectorAll("button").some(b => b.textContent === "720p"), false);
  assert.equal(p.messages.length, 1);
});

test("watch, Shorts and live replays retain only the public ID and reset on SPA navigation", async () => {
  const p = page("https://www.youtube.com/");
  p.html.add("main").add("video");
  p.run();
  for (const route of ["/watch?v=bad", "/watch?v=abCD12_34-x&v=abCD12_34-x", "/shorts/videoseries", "/feed",
    "/embed/abCD12_34-x", "/live/short", "/live/videoseries", "/live/live_stream", "/live/abCD12_34-x/extra"]) {
    p.navigate("https://www.youtube.com" + route);
    assert.equal(p.triggers().length, 0);
  }
  p.navigate("https://www.youtube.com/watch?list=private&v=abCD12_34-x&t=60");
  p.click(p.options());
  p.runtime.reply = { ok: false, error: "Unavailable" };
  p.click("Best video");
  await turn();
  assert.equal(p.panel().querySelector(".status").textContent, "Unavailable");
  p.navigate("https://www.youtube.com/shorts/abcDef45_89?si=extra");
  assert.ok(p.panel().hidden);
  p.click(p.options());
  p.click("Audio only");
  p.navigate("https://www.youtube.com/live/abCD12_34-x/?si=private#timeline");
  assert.ok(p.panel().hidden);
  p.click("Download");
  assert.deepEqual(p.messages, [
    { type: "rill-media", action: "media", url: "https://www.youtube.com/watch?v=abCD12_34-x", quality: "best" },
    { type: "rill-media", action: "media", url: "https://www.youtube.com/shorts/abcDef45_89", quality: "audio" },
    { type: "rill-media", action: "media", url: "https://www.youtube.com/live/abCD12_34-x", quality: "best" },
  ]);
});

test("YouTube waits for a real player, ignores previews and rejects navigation between paint and click", () => {
  const p = page("https://www.youtube.com/watch?v=abCD12_34-x");
  p.run();
  assert.equal(p.triggers().length, 0);
  const preview = p.html.add("ytd-video-preview");
  preview.add("video");
  p.change(p.html, [preview]);
  p.view();
  assert.equal(p.triggers().length, 0);
  const watch = p.html.add("ytd-watch-flexy", { "video-id": "abCD12_34-x" });
  const player = watch.add("div", { id: "movie_player" });
  const video = player.add("video");
  video.rect = { left: 100, top: 80, right: 800, bottom: 470 };
  p.change(p.html, [watch]);
  p.view();
  const main = p.button("Download");
  const group = main.parentElement;
  assert.equal(group.style.top, "90px");
  assert.equal(group.style.right, "110px");
  assert.equal(group.dataset.hover, "false");
  p.hover(video);
  assert.equal(group.dataset.hover, "true");
  p.hover(video, false);
  assert.equal(group.dataset.hover, "false");
  p.focusPlayer(player);
  assert.equal(group.dataset.hover, "true");
  p.focusPlayer(player, false);
  assert.equal(group.dataset.hover, "false");
  p.click(p.options());
  assert.equal(group.dataset.open, "true");
  p.hover(video, false);
  assert.equal(group.dataset.open, "true");
  p.context.document.listeners.pointerdown({ target: p.html });
  assert.ok(p.panel().hidden);
  assert.equal(group.dataset.open, undefined);
  p.context.location.href = "https://www.youtube.com/watch?v=abcDef45_89";
  p.click(main);
  p.paint();
  assert.deepEqual(p.messages, []);
  assert.equal(p.triggers().length, 0);
  watch.attrs["video-id"] = "abcDef45_89";
  p.change(watch);
  p.click("Download");
  assert.equal(p.messages[0].url, "https://www.youtube.com/watch?v=abcDef45_89");
  watch.remove();
  p.change(p.html, [], [watch]);
  assert.equal(p.triggers().length, 0);
  assert.equal(p.observers.view.nodes.has(video), false);
});

test("one split follows the current portrait Short and moves with scroll", () => {
  const p = page("https://www.youtube.com/shorts/abCD12_34-x");
  const first = p.html.add("ytd-reel-video-renderer", { "video-id": "abCD12_34-x", "is-active": "" });
  const video = first.add("video");
  video.rect = { left: 275, top: 68, right: 590, bottom: 628 };
  const second = p.html.add("ytd-reel-video-renderer", { "video-id": "abcDef45_89" });
  second.add("video").rect = { left: 250, top: 18, right: 620, bottom: 666 };
  p.run();
  assert.equal(p.triggers().length, 1);
  const group = p.button("Download").parentElement;
  assert.equal(group.style.top, "124px");
  assert.equal(group.style.right, "320px");
  video.rect.top = 41;
  video.rect.bottom = 601;
  p.context.window.listeners.scroll();
  p.click("Download"); // The video moved before the overlay's animation frame.
  assert.deepEqual(p.messages, []);
  p.paint();
  assert.equal(group.style.top, "97px");
  p.click(p.options());
  p.navigate("https://www.youtube.com/shorts/abcDef45_89");
  assert.ok(p.panel().hidden);
  assert.equal(p.triggers().length, 1);
  assert.equal(p.button("Download").parentElement.style.right, "290px");
  p.click("Download");
  assert.deepEqual(p.messages, [{ type: "rill-media", action: "media",
    url: "https://www.youtube.com/shorts/abcDef45_89", quality: "best" }]);
});

test("X uses portrait content bounds and yields to site controls, occlusion, and insufficient height", () => {
  const p = page();
  const { media } = post(p.html, "/artist/status/123");
  media.rect = { top: 100, left: 20, right: 820, bottom: 600 };
  const video = media.querySelector("video");
  video.rect = { top: 100, left: 150, right: 750, bottom: 580 };
  video.objectFit = "contain";
  video.videoWidth = 900;
  video.videoHeight = 1600;
  p.run();
  const main = p.button("Download");
  const group = main.parentElement;
  assert.equal(group.style.top, "110px");
  assert.equal(group.style.right, "325px");
  p.hover(video);
  assert.equal(group.dataset.hover, "true");
  const host = p.html.querySelector("[data-rill-media]");
  p.context.document.elementsFromPoint = () => [host, video];
  p.hover(video, false, host);
  p.click(p.options());
  assert.equal(group.dataset.open, "true");
  const mute = media.add("button");
  p.context.document.elementsFromPoint = x => x > 550 ? [host, mute, video] : [host, video];
  p.change(media, [mute]);
  assert.ok(p.panel().hidden);
  assert.equal(p.triggers().length, 0);
  p.context.document.elementsFromPoint = () => [video];
  video.rect = { left: 100, right: 450, top: 20, bottom: 100 };
  video.objectFit = "cover";
  p.context.window.listeners.resize();
  p.paint();
  assert.equal(p.triggers().length, 0);
  assert.deepEqual(p.messages, []);
});

test("narrow portrait controls stay inside the clip and a long quality list leaves the playback bar clear", async () => {
  const p = page();
  const { media } = post(p.html, "/artist/status/765");
  const video = media.querySelector("video");
  video.rect = { left: 210, top: 120, right: 345, bottom: 360 };
  p.run();
  const group = p.button("Download").parentElement;
  assert.equal(group.dataset.compact, "true");
  assert.equal(group.style.width, "120px");
  assert.equal(group.style.right, "565px");
  video.rect = { left: 60, top: 90, right: 700, bottom: 450 };
  p.context.window.listeners.resize();
  p.paint();
  assert.equal(group.style.width, "138px");
  assert.equal(group.dataset.compact, "false");
  p.click(p.options());
  const before = { ...p.panel().style };
  const bottom = parseFloat(before.top) + parseFloat(before.maxHeight);
  assert.ok(bottom <= video.rect.bottom - 50);
  p.runtime.reply = { ok: true, title: "A long title ".repeat(16), heights: [4320, 2160, 1440, 1080, 720, 480, 360, 240, 144] };
  p.click("Check qualities");
  await turn();
  assert.deepEqual(p.panel().style, before);
  assert.equal(p.root().activeElement, p.button("4320p"));
  p.click("4320p");
  assert.equal(p.messages.at(-1).quality, "height:4320");
});

test("a failed post can open the native confirmation only on an explicit fresh click", async () => {
  const p = page(), launched = [];
  p.context.location.assign = url => launched.push(url);
  post(p.html, "/user/status/134/video/1?s=20");
  p.run();
  p.runtime.reply = { ok: false, error: "Check your connection" };
  p.click("Download");
  await turn();
  const group = p.triggers()[0].parentElement;
  assert.equal(group.querySelector(".reason").textContent, "Check your connection");
  p.click(p.options());
  assert.equal(p.panel().querySelector(".status").textContent, "Check your connection");
  p.click("Open in Rill", false);
  assert.deepEqual(launched, []);
  p.click("Open in Rill");
  assert.deepEqual(launched, ["rill://add?url=" + encodeURIComponent("https://x.com/user/status/134/video/1")]);
  assert.equal(p.messages.length, 1);
  assert.equal(p.panel().querySelector(".manual").hidden, true);
});

test("a stale extension provides a refresh instruction without resending", async () => {
  const p = page();
  post(p.html, "/user/status/424");
  p.run();
  p.runtime.reply = Promise.reject(new Error("Extension context invalidated."));
  p.click("Download");
  await turn();
  assert.equal(p.messages.length, 1);
  assert.match(p.triggers()[0].title, /Refresh this tab/);
});
