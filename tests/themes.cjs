"use strict";

const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const { runInNewContext } = require("node:vm");

const window = {};
const filename = join(__dirname, "../extension/themes.js");
runInNewContext(readFileSync(filename, "utf8"), { window }, { filename });
const T = window.RillThemes;
const plain = (value) => JSON.parse(JSON.stringify(value));
const KEYS = ["base", "surface", "text", "accent", "panel", "hover", "hairline", "border",
  "muted", "subtle", "accentText", "success", "caution", "error"];
const paletteOf = (id) => T.themes.find((item) => item.id === id).palette;
const vice = () => ({ ...plain(paletteOf("vice")) });

function fakeRoot() {
  const classes = new Set(), props = new Map();
  let writes = 0;
  return {
    props, classes, dataset: {}, writes: () => writes,
    classList: { toggle: (name, on) => (on ? classes.add(name) : classes.delete(name)) },
    style: {
      setProperty: (name, value) => { writes++; props.set(name, value); },
      removeProperty: (name) => { writes++; props.delete(name); },
    },
  };
}

test("ids and palette keys match the native settings contract", () => {
  assert.deepEqual(Object.keys(window), ["RillThemes"]);
  assert.deepEqual(plain(T.keys), KEYS);
  assert.deepEqual(plain(T.themes.map((item) => item.id)), ["dark", "light", "system",
    "blurple", "harbor", "vice", "inlet", "ember", "paper", "obsidian", "ocean"]);
  for (const { id, palette } of T.themes) if (id !== "system") assert.ok(T.normalize(palette), id);
});

test("the tray-only launch, live window and sidebar use the same swatches", () => {
  const rust = readFileSync(join(__dirname, "../src/model.rs"), "utf8");
  const root = fakeRoot();
  for (const { id, palette } of T.themes) {
    if (!palette) continue;
    const triple = [palette.base, palette.accent, palette.accentText].map(v => v.replace("#", "0x"));
    assert.ok(rust.includes('"' + id + '" => ThemeColors::new(' + triple.join(", ") + ')'), id);
    const colors = T.apply(root, id);
    assert.equal(colors["--button"], palette.accent, id);
    assert.equal(colors["--button-text"], palette.accentText, id);
    assert.equal(T.apply(root, id), undefined, "ordinary queue updates do not repaint icons");
  }
});

test("every shipped palette is readable as designed", () => {
  for (const { id, palette: p } of T.themes) {
    if (!p) continue;
    const { adjusted, clash } = T.review(p);
    assert.equal(clash, false, id);
    // An accent may be tuned for small text. Buttons keep the exact color.
    assert.deepEqual(plain(adjusted).filter((key) => key !== "accent"), [], id);
    for (const ground of [p.base, p.panel, p.surface, p.hover]) {
      assert.ok(T.contrast(p.text, ground) >= 7, `${id} text on ${ground}`);
    }
    const v = T.tokens(p);
    assert.ok(T.contrast(v["--button-text"], v["--button"]) >= 4.5, id);
    assert.ok(T.contrast(v["--button-text"], v["--button-hover"]) >= 4.5, id);
    assert.ok(T.contrast("#ffffff", v["--danger-bg"]) >= 4.5, id);
    assert.ok(T.contrast("#ffffff", v["--danger-hover"]) >= 4.5, id);
  }
});

test("graph colors are six-digit hex, and tokens exist in app.css", () => {
  const css = readFileSync(join(__dirname, "../ui/app.css"), "utf8");
  for (const { palette } of T.themes) {
    if (!palette) continue;
    const v = T.tokens(palette);
    for (const name of ["--flow-a", "--flow-b"]) assert.match(v[name], /^#[0-9a-f]{6}$/);
    for (const name of Object.keys(v)) assert.ok(css.includes(name + ":"), name);
  }
});

test("poor custom colors are corrected, and impossible backgrounds are reported", () => {
  const p = { ...vice(), text: "#0c0814", subtle: "#130d1f", error: "#200000", accentText: "#ff4f93" };
  const { adjusted, clash } = T.review(p);
  assert.equal(clash, false);
  for (const key of ["text", "subtle", "error", "accentText"]) assert.ok(adjusted.includes(key), key);
  const v = T.tokens(p);
  for (const name of ["--text", "--muted", "--danger"]) assert.ok(T.contrast(v[name], p.surface) >= 4.5, name);
  assert.equal(T.review({ ...vice(), base: "#ffffff" }).clash, true);
});

test("saved palettes must be complete and exact", () => {
  assert.equal(T.normalize({ ...vice(), base: "#0C0814" }).base, "#0c0814");
  const missing = vice();
  delete missing.error;
  for (const bad of [null, undefined, {}, [], "vice", missing, { ...missing, other: "#000000" },
    { ...vice(), extra: "#000000" }, { ...vice(), base: "#fff" }, { ...vice(), base: "red" },
    { ...vice(), base: "#0c0814;}" }]) assert.equal(T.normalize(bad), null);
});

test("typed colors accept short and unprefixed hex only", () => {
  assert.equal(T.color(" 4BD6FF "), "#4bd6ff");
  assert.equal(T.color("#fA0"), "#ffaa00");
  for (const bad of ["", null, "#12", "#12345", "#1234567", "blue", "#gggggg"]) assert.equal(T.color(bad), null);
});

test("system, unknown and broken choices resolve safely", () => {
  assert.equal(T.resolve("system", {}, true).id, "light");
  assert.equal(T.resolve("system", {}, false).id, "dark");
  for (const id of ["custom", "nope", "__proto__", undefined]) assert.equal(T.resolve(id, {}).id, "dark");
  assert.equal(T.resolve("custom", vice()).id, "custom");
  assert.equal(T.resolve("paper", {}).light, true);
});

test("built-in dark and light leave no overrides, and repeats do no work", () => {
  const root = fakeRoot();
  T.apply(root, "vice", {}, false);
  assert.equal(root.props.get("--bg"), paletteOf("vice").base);
  const before = root.writes();
  T.apply(root, "vice", {}, false);
  assert.equal(root.writes(), before);
  T.apply(root, "light", {}, false);
  assert.equal(root.props.size, 0);
  assert.ok(root.classes.has("light"));
  T.apply(root, "custom", vice(), false);
  assert.equal(root.dataset.theme, "custom");
  assert.ok(root.props.size > 20 && !root.classes.has("light"));
  T.apply(root, "dark", vice(), false);
  assert.equal(root.props.size, 0);
});
