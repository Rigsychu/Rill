"use strict";

// Run the real isolated-world script against a tiny DOM and a mock sender.
// "Trusted" events invoke the registered listeners directly in this fixture.
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const { runInNewContext } = require("node:vm");
const filename = join(__dirname, "../extension/hover.js");
const script = readFileSync(filename, "utf8");

class Element {
  children = [];
  listeners = new Map();
  dataset = {};
  style = {};
  rect = { left: 80, top: 120, right: 520, bottom: 360 };
  constructor(tag, attrs = {}) { this.tag = tag; this.attrs = attrs; }
  addEventListener(name, fn, { signal } = {}) {
    this.listeners.set(name, { fn, signal });
  }
  emit(name, props = {}) {
    const entry = this.listeners.get(name);
    if (entry && !entry.signal?.aborted) {
      return entry.fn({ target: this, isTrusted: true, stopPropagation() {}, ...props });
    }
  }
  append(...items) {
    for (const child of items) { this.children.push(child); child.parentElement = this; }
  }
  add(tag, attrs) { const child = new Element(tag, attrs); this.append(child); return child; }
  remove() {
    this.parentElement.children = this.parentElement.children.filter(item => item !== this);
    this.parentElement = null;
  }
  get childElementCount() { return this.children.length; }
  get isConnected() { return this.tag === "html" || !!this.parentElement?.isConnected; }
  get type() { return this.attrs.type; }
  set type(value) { this.attrs.type = value; }
  canPlayType(type) { return /^video\/(mp4|webm)$/.test(type) ? "probably" : ""; }
  getBoundingClientRect() { return this.rect; }
  attachShadow({ mode }) {
    assert.equal(mode, "closed");
    assert.equal(this.root, undefined);
    return this.root = new Element("shadow");
  }
  setAttribute(key, value) { this.attrs[key] = value; }
  hasAttribute(key) { return key in this.attrs; }
  getAttribute(key) { return this.attrs[key] ?? null; }
  contains(node) { return node === this || !!node?.parentElement && this.contains(node.parentElement); }
  matches(selector) {
    return selector.split(/,\s*/).some(part => {
      if (part.startsWith(".")) return this.attrs.class?.split(/\s+/).includes(part.slice(1));
      if (part.startsWith("#")) return this.attrs.id === part.slice(1);
      const [, tag, key, op, value, insensitive] =
        /^([\w-]+)?(?:\[([\w-]+)(?:(\*?=)"([^"]+)"( i)?)?\])?$/.exec(part);
      if (tag && tag !== this.tag) return false;
      if (!key) return true;
      if (!op) return this.hasAttribute(key);
      const actual = insensitive ? this.attrs[key]?.toLowerCase() : this.attrs[key];
      return op === "*=" ? actual?.includes(value) : actual === value;
    });
  }
  closest(selector) { return this.matches(selector) ? this : this.parentElement?.closest(selector); }
  querySelectorAll(selector) {
    assert.ok(this.matches('video, picture, .video-js, [data-testid="videoComponent"]'), "No page or gallery scans");
    return this.children.filter(child => child.matches(selector));
  }
  querySelector(selector) { return this.querySelectorAll(selector)[0]; }
}

function page(url = "https://news.test/articles/123", { frame = false, privateTab = false } = {}) {
  const window = new Element("window");
  window.top = frame ? {} : window;
  const document = new Element("document");
  document.baseURI = url;
  document.createElement = tag => new Element(tag);
  const html = document.documentElement = document.add("html");
  const body = document.body = html.add("body");
  const messages = [], observers = [], frames = new Map(), timers = new Map(), storage = new Set();
  let id = 0, stack = [];
  document.elementsFromPoint = () => [...stack, body, html];
  class Observer {
    constructor(fn) { this.fn = fn; observers.push(this); }
    observe(node) { this.node = node; }
    disconnect() { this.node = null; }
  }
  const runtime = {
    getManifest: () => ({ optional_host_permissions: ["https://x.com/*", "https://www.youtube.com/*", "https://*/*"] }),
    reply: { ok: true },
    sendMessage(message) {
      messages.push(structuredClone(message));
      if (this.reply instanceof Error) throw this.reply;
      return this.reply;
    },
  };
  const context = {
    window, document, URL, location: new URL(url), AbortController, innerWidth: 900, innerHeight: 700,
    chrome: { runtime, extension: { inIncognitoContext: privateTab }, storage: { local: { onChanged: {
      addListener(fn) { storage.add(fn); }, removeListener(fn) { storage.delete(fn); },
    } } } },
    ResizeObserver: Observer, MutationObserver: Observer,
    getComputedStyle(node) { return { visibility: node.visibility || "visible" }; },
    requestAnimationFrame(fn) { frames.set(++id, fn); return id; },
    cancelAnimationFrame(key) { frames.delete(key); },
    setTimeout(fn) { timers.set(++id, fn); return id; },
    clearTimeout(key) { timers.delete(key); },
  };
  function run() { runInNewContext(script, context, { filename }); }
  function paint() {
    const batch = [...frames.values()];
    frames.clear();
    for (const fn of batch) fn();
    assert.equal(frames.size, 0, "No idle animation loop");
  }
  function hover(node, props = {}) {
    stack = Array.isArray(node) ? node : [node];
    document.emit("pointerover", { target: stack[0], clientX: 175, clientY: 190, ...props });
    paint();
  }
  const hosts = () => html.children.filter(child => child.hasAttribute("data-rill-hover"));
  const root = () => hosts()[0]?.root;
  const button = () => root()?.children.find(child => child.className === "trigger");
  run();
  return {
    run, context, document, window, body, messages, runtime, storage, observers, frames, timers,
    paint, hover, hosts, root, button,
    visible: () => !!button() && !button().hidden,
    click: (props = {}) => root().emit("click", { target: button(), button: 0, detail: 1, ...props }),
    change: changed => { for (const fn of storage) fn(changed); },
    refresh: () => { for (const observer of observers) if (observer.node) observer.fn(); paint(); },
    expire: () => { for (const fn of timers.values()) fn(); timers.clear(); },
  };
}

test("lazy single pill follows picture.currentSrc and sends exactly one direct, unmodified address", async () => {
  const p = page();
  p.run();
  const picture = p.body.add("a", { href: "/wrong" }).add("picture");
  const image = picture.add("img", { src: "preview.jpg", srcset: "small.png 1x, big.png 2x" });
  const url = image.currentSrc = "https://cdn.test/files/a%20b?sig=a%2Bb+c&part=1&part=2&q=%7e#keep";
  assert.equal(p.storage.size, 1);
  assert.equal(p.frames.size + p.timers.size, 0);
  p.hover(p.body);
  p.hover(image, { isTrusted: false });
  p.hover(image, { pointerType: "touch" });
  assert.equal(p.hosts().length, 0);
  p.hover(image);
  assert.equal(p.hosts().length, 1);
  assert.equal(p.button().textContent, "Download");
  assert.equal(p.button().getAttribute("aria-label"), "Download image with Rill");
  assert.equal(p.button().style.top, "128px");
  assert.equal(p.button().style.left, "400px");
  p.hover([p.hosts()[0], image]);
  await p.click({ isTrusted: false });
  await p.click({ button: 1 });
  await p.click({ target: p.hosts()[0] });
  assert.deepEqual(p.messages, []);
  await p.click();
  await p.click();
  assert.deepEqual(p.messages, [{ type: "rill-file", kind: "image", url }]);
  assert.equal(p.button().textContent, "Sent");
  assert.equal(p.button().getAttribute("aria-disabled"), "true");
  p.hover(p.body);
  assert.equal(p.visible(), false);
  p.hover(image);
  await p.click();
  assert.equal(p.messages.length, 1);
  p.expire();
  p.hover(p.body);
  p.hover(image);
  assert.equal(p.button().textContent, "Download");
  assert.equal(p.hosts().length, 1);
});

test("selected video wins, and a non-preloaded player can fall back to a playable source", async () => {
  const p = page();
  const video = p.body.add("video", { src: "/fallback.mp4" });
  video.currentSrc = "https://video.test/play?sig=%2b+&repeat=1&repeat=2";
  p.hover(video);
  assert.equal(p.button().getAttribute("aria-label"), "Download video with Rill");
  await p.click();
  const second = p.body.add("video");
  second.add("source", { src: "/adaptive", type: "application/dash+xml" });
  second.add("source", { src: "/list.m3u8" });
  second.add("source", { src: "../movie.webm", type: "video/webm" });
  p.hover(second);
  await p.click();
  assert.deepEqual(p.messages, [
    { type: "rill-file", kind: "video", url: video.currentSrc },
    { type: "rill-file", kind: "video", url: "https://news.test/movie.webm" },
  ]);
});

test("private, embedded and non-web pages stay inactive, as do unsafe or streaming sources", () => {
  for (const [url, options] of [
    ["https://news.test/", { privateTab: true }], ["https://news.test/", { frame: true }],
    ["file:///document.html"], ["chrome://extensions/"], ["https://user:pass@example.test/"],
    ["http://127.1/"], ["http://store.local/"], ["http://[::1]/"], ["http://localhost/"],
  ]) {
    const p = page(url, options);
    p.hover(p.body.add("img", { src: "https://cdn.test/image.jpg" }));
    assert.equal(p.storage.size + p.hosts().length, 0, url);
  }
  const p = page();
  for (const src of ["", "blob:https://news.test/id", "file:///asset", "data:image/png,foo",
    "javascript:void(0)", "ftp://cdn.test/x", "https://user@example.test/test",
    "//@cdn.test/file", "http:///bad.url", "http://0x7f000001/", "http://192.168.1.2/file",
    "http://[fc00::1]/", "http://[::ffff:127.0.0.1]/", "http://internal/", "//localhost./",
    "https://a.test/" + "a".repeat(16384), "/movie.mpd?file=abc", "/playlist.M3U8#hash",
    "/play?format=hls", "/movie.ism/manifest"]) {
    p.hover(p.body.add("img", { src }));
    p.hover(p.body.add("video", { src }));
    assert.equal(p.visible(), false, src.slice(0, 80));
  }
  const video = p.body.add("video", { src: "/plausible.mp4" });
  const s = video.add("source", { src: "/plausible.mp4", type: "video/mp4" });
  video.currentSrc = "blob:https://news.test/do-not-fall-back";
  p.hover(video);
  video.currentSrc = s.src = "https://news.test/opaque";
  s.type = "application/vnd.apple.mpegURL";
  p.hover(video);
  video.srcObject = {};
  video.currentSrc = "https://cdn.test/file.mp4";
  p.hover(video);
  assert.equal(p.hosts().length, 0);
  assert.deepEqual(p.messages, []);
});

test("X post originals change only one safe size field, never signatures or lookalike hosts", async () => {
  const p = page("https://x.com/home");
  const tile = p.body.add("div", { "data-testid": "tweetPhoto" });
  const img = tile.add("img");
  const overlay = tile.add("a");
  const base = "https://pbs.twimg.com/media/";
  for (const [src, original = src] of [
    ["A?format=jpg&name=small&k=x%2By+z&k=%7E#frag", "A?format=jpg&name=orig&k=x%2By+z&k=%7E#frag"],
    ["B?name=4096x4096&format=png", "B?name=orig&format=png"],
    ["C?format=webp", "C?format=webp&name=orig"],
    ["D.jpg:large", "D.jpg:orig"], ["E.png", "E.png?name=orig"],
    ["F?sig=123&name=small"], ["G?name=small&name=tiny"], ["H?name=custom"], ["I?name=orig"],
  ]) {
    img.currentSrc = base + src;
    p.hover(overlay); // pointer-events:none on the actual img
    assert.ok(p.visible(), src);
    await p.click();
    assert.deepEqual(p.messages.at(-1), { type: "rill-file", kind: "image", url: base + original });
  }
  img.currentSrc = "https://pbs.twimg.com.example.test/media/x?name=small";
  p.hover(img);
  await p.click();
  assert.equal(p.messages.at(-1).url, img.currentSrc);
});

test("special video controls, posters, tiny icons and avatars never get a second trigger", () => {
  for (const domain of ["x.com", "mobile.twitter.com", "www.youtube.com", "m.youtube.com", "youtube-nocookie.com"]) {
    const p = page("https://" + domain + "/");
    p.hover(p.body.add("video", { src: "https://cdn.test/file.mp4" }));
    p.hover(p.body.add("div", { "data-testid": "videoComponent" }).add("img", { src: "/poster.jpg" }));
    p.hover(p.body.add("div", { id: "movie_player" }).add("img", { src: "/poster.jpg" }));
    for (const src of ["https://i.ytimg.com/vi/xyz/hqdefault.jpg", "https://i.ytimg.com/vi_webp/id/0.webp",
      "https://pbs.twimg.com/ext_tw_video_thumb/1/image.jpg", "https://pbs.twimg.com/amplify_video_thumb/1/image.jpg",
      "https://pbs.twimg.com/profile_images/1/name.jpg"]) p.hover(p.body.add("img", { src }));
    p.hover(p.body.add("div", { "data-testid": "UserAvatar-Container-jane" }).add("img", { src: "/pic.jpg" }));
    const icon = p.body.add("img", { src: "/icon.png" });
    icon.rect = { left: 5, top: 5, right: 53, bottom: 53 };
    p.hover(icon);
    assert.equal(p.hosts().length, 0, domain);
    p.hover(p.body.add("img", { src: "https://cdn.test/news.jpg" }));
    assert.ok(p.visible());
  }
});

test("same-tile controls work, unrelated overlays, hidden nodes and fullscreen do not", () => {
  const p = page();
  const tile = p.body.add("div");
  const media = tile.add("video", { src: "/video.mp4" });
  p.hover([tile.add("div").add("span"), media]);
  assert.ok(p.visible());
  p.hover([p.body.add("div"), media]);
  assert.equal(p.visible(), false);
  p.hover([tile.add("div", { role: "dialog" }), media]);
  assert.equal(p.visible(), false);
  media.visibility = "hidden";
  p.hover(media);
  assert.equal(p.visible(), false);
  media.visibility = "visible";
  p.hover(media);
  media.rect.top = -45;
  for (let i = 0; i < 20; i++) p.window.emit("scroll");
  assert.equal(p.frames.size, 1);
  p.paint();
  assert.equal(p.button().style.top, "8px");
  p.document.fullscreenElement = media;
  p.document.emit("fullscreenchange");
  assert.equal(p.visible(), false);
  assert.ok(p.observers.every(o => !o.node));
  p.document.fullscreenElement = null;
  p.hover(media);
  p.document.emit("pointerout", { relatedTarget: null });
  assert.equal(p.visible(), false);
});

test("the whole pill clears sibling controls and links without taking over a linked photo or right-click", async () => {
  const p = page();
  const tile = p.body.add("div");
  const link = tile.add("a", { href: "/article" });
  const image = tile.add("img", { src: "/photo.jpg" });
  const controls = [
    [405, tile.add("button").add("svg")],
    [456, tile.add("span", { role: "button" })],
    [507, tile.add("a", { href: "/save" })],
  ];
  const original = p.document.elementsFromPoint;
  p.hover(image);
  assert.equal(p.button().style.top, "128px");
  for (const [center, control] of controls) {
    p.document.elementsFromPoint = (x, y) => Math.abs(x - center) < 10 && y >= 128 && y < 162
      ? [control, image, tile] : original(x, y);
    p.hover(image);
    assert.ok(p.visible());
    assert.equal(p.button().style.top, "170px");
  }
  p.document.elementsFromPoint = (x, y) => x > 496 && y < 144 ? [controls[0][1], image, tile] : original();
  p.hover(image);
  assert.equal(p.button().style.top, "170px", "a small corner icon only overlaps the upper edge");
  p.document.elementsFromPoint = original;
  p.hover([p.hosts()[0], image]);
  assert.equal(p.button().style.top, "170px", "keep the button still when sibling :hover controls disappear");
  // A newly displayed full-height action strip must invalidate an old click.
  const strip = tile.add("button");
  p.document.elementsFromPoint = x => x > 500 ? [strip, image, tile] : original();
  await p.click();
  p.hover(image);
  assert.equal(p.visible(), false);
  p.document.elementsFromPoint = original;
  image.remove();
  link.append(image);
  p.hover(image);
  assert.ok(p.visible());
  await p.click({ button: 2 });
  assert.equal(p.messages.length, 0);
  assert.ok(!p.document.listeners.has("contextmenu") && !p.root().listeners.has("contextmenu"));
  await p.click();
  assert.deepEqual(p.messages, [{ type: "rill-file", kind: "image", url: "https://news.test/photo.jpg" }]);
});

test("player posters resolve only to the underlying video, including through a picture or a transparent player", async () => {
  const p = page();
  const player = p.body.add("div", { class: "video-js" });
  const video = player.add("video", { src: "/clip.webm" });
  const poster = player.add("div", { class: "vjs-poster" }).add("picture").add("img", { src: "/still.jpg" });
  p.hover([poster, video]);
  assert.equal(p.button().getAttribute("aria-label"), "Download video with Rill");
  await p.click();
  assert.deepEqual(p.messages, [{ type: "rill-file", kind: "video", url: "https://news.test/clip.webm" }]);
  for (const url of ["blob:https://news.test/test", "https://cdn.test/live.m3u8", "https://cdn.test/index.mpd"]) {
    video.currentSrc = url;
    p.hover([poster, video]);
    assert.equal(p.visible(), false);
    p.hover(poster); // video itself has pointer-events:none
    assert.equal(p.visible(), false);
  }
  const plain = p.body.add("div");
  const movie = plain.add("video", { src: "/actual.mp4" });
  const cover = plain.add("img", { src: "/cover.png" });
  p.hover([cover, movie]);
  assert.equal(p.button().getAttribute("aria-label"), "Download video with Rill");
  movie.currentSrc = "blob:https://news.test/lazy";
  await p.click();
  assert.equal(p.messages.length, 1);
  const linked = plain.add("a", { href: "/article" }).add("img", { src: "/separate.jpg" });
  p.hover([linked, movie]);
  assert.equal(p.button().getAttribute("aria-label"), "Download image with Rill");
  await p.click();
  assert.equal(p.messages.at(-1).url, "https://news.test/separate.jpg");
});

test("click revalidates a recycled feed cell, detached nodes and position before a paint", async () => {
  const p = page();
  const img = p.body.add("img", { src: "/one.jpg" });
  p.hover(img);
  img.currentSrc = "https://cdn.test/two.png";
  await p.click();
  assert.equal(p.visible(), false);
  p.hover(img);
  img.rect.top += 50;
  await p.click();
  p.hover(img);
  img.remove();
  await p.click();
  assert.deepEqual(p.messages, []);
  const next = p.body.add("img", { src: "/three.png" });
  p.hover(next);
  next.currentSrc = "https://cdn.test/new.jpg";
  p.refresh();
  await p.click();
  assert.equal(p.messages[0].url, next.currentSrc);
  assert.equal(p.hosts().length, 1);
});

test("pending requests survive re-hover, late replies do not overwrite another tile, errors need a manual retry", async () => {
  const p = page();
  const a = p.body.add("img", { src: "/one.jpg" });
  const b = p.body.add("img", { src: "/two.jpg" });
  const pending = Promise.withResolvers();
  p.runtime.reply = pending.promise;
  p.hover(a);
  const sent = p.click();
  assert.equal(p.button().textContent, "Sending…");
  p.hover(b);
  p.hover(a);
  await p.click();
  assert.equal(p.messages.length, 1);
  p.hover(b);
  pending.resolve({ ok: true });
  await sent;
  assert.equal(p.button().textContent, "Download");
  p.runtime.reply = { ok: false, error: "  Check <Rill>  " };
  await p.click();
  assert.equal(p.button().textContent, "Try again");
  assert.equal(p.root().children.at(-1).textContent, "Check <Rill>");
  p.expire();
  p.refresh();
  await p.click({ detail: 2 });
  assert.equal(p.messages.length, 2);
  p.runtime.reply = new Error("disconnected");
  await p.click();
  assert.match(p.root().children.at(-1).textContent, /Check Rill before retrying/);
  p.expire();
  assert.equal(p.messages.length, 3);
  p.runtime.reply = { ok: true };
  await p.click();
  assert.equal(p.messages.length, 4);
  assert.equal(p.button().textContent, "Sent");
});

test("scope downgrade and opt-out remove listeners, pending frames and the host; reinjection works", async () => {
  for (const domain of ["news.test", "x.com", "www.youtube.com"]) {
    const p = page("https://" + domain + "/");
    const image = p.body.add("img", { src: "https://pbs.twimg.com/media/example?format=png" });
    const pending = Promise.withResolvers();
    p.runtime.reply = pending.promise;
    p.hover(image);
    const root = p.root();
    const send = p.click();
    p.window.emit("scroll");
    p.change({ pageScope: { newValue: "all" } });
    assert.ok(p.visible());
    p.change({ pageScope: { newValue: "sites" } });
    assert.equal(p.visible(), domain !== "news.test");
    p.change({ pageButtons: { newValue: false } });
    assert.equal(p.hosts().length + p.storage.size + p.frames.size + p.timers.size, 0);
    assert.ok(p.observers.every(o => !o.node));
    for (const target of [p.document, p.window, root]) {
      assert.ok([...target.listeners.values()].every(listener => listener.signal.aborted));
    }
    pending.resolve({ ok: true });
    await send;
    p.hover(image);
    assert.equal(p.timers.size + p.hosts().length, 0);
    p.run();
    p.hover(image);
    assert.ok(p.visible());
    assert.equal(p.messages.length, 1);
  }
});
