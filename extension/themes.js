// Themes: fourteen colors in, the full set of app.css tokens out.
//
// Dark and light live in app.css and are never restyled from here. Every other
// theme, including a custom one, sets the same tokens on <html>. Loading this
// file touches no DOM.
(typeof window === "undefined" ? globalThis : window).RillThemes = (() => {
  "use strict";
  // The order is the order shown in Palette Studio. src/ validates the same keys.
  const labels = Object.freeze({
    base: ["Base", "Window and list background"],
    surface: ["Surface", "Dialogs, menus and buttons"],
    text: ["Text", "File names, titles and readouts"],
    accent: ["Accent", "Logo, file icons, buttons, progress and the speed graph"],
    panel: ["Panel", "Sidebar, column header and footer"],
    hover: ["Surface hover", "Rows and buttons under the pointer"],
    hairline: ["Hairline", "Dividers and empty progress"],
    border: ["Strong border", "Outlines of fields, menus and dialogs"],
    muted: ["Muted text", "Sizes, speeds and sidebar items"],
    subtle: ["Subtle text", "Sites, hints and column names"],
    accentText: ["Accent text", "Logo arrow, selected text and main button labels"],
    success: ["Ready / OK", "Completed downloads"],
    caution: ["Caution", "Paused downloads and warnings"],
    error: ["Error", "Failed downloads and removal"],
  });
  const keys = Object.freeze(Object.keys(labels));
  const palette = (list) => {
    const colors = list.split(" ");
    return Object.freeze(Object.fromEntries(keys.map((key, i) => [key, "#" + colors[i]])));
  };
  const theme = (id, name, hint, list) => Object.freeze({ id, name, hint, palette: list && palette(list) });
  // base surface text accent · panel hover hairline border · muted subtle accentText · success caution error
  const themes = Object.freeze([
    // These two palettes only fill the swatches and seed a custom copy.
    theme("dark", "Dark", "Rill’s deep blue current",
      "090d15 141c2a eff5fd 4bd6ff 0c121d 1a2436 1f2a3c 35445d b0bed2 909eb4 04141e 5bdcae ffc164 ff8b8d"),
    theme("light", "Light", "Clean white and clear blue",
      "ffffff ffffff 0c1a2e 0b5bd8 edf3fb e8f0fa d8e2ee bccadb 42526a 57677d ffffff 0b7250 8f5800 bf2f3f"),
    theme("system", "Match Windows", "Follows your light or dark mode"),
    theme("blurple", "Blurple", "Soft slate and bright indigo",
      "1e1f26 282a33 f2f3f7 5762ec 17181e 333641 30323d 4c5061 bcc0cf a3a8bb ffffff 4fd08b f3b94f ff8b90"),
    theme("harbor", "Harbor", "Night harbor and signal blue",
      "131a24 1d2a3a e6eef6 62b8ee 0e141c 273a50 233244 3f5b78 b3c4d5 98aec4 06182a a2cf4e e9bd5b ff9488"),
    theme("vice", "Vice", "Midnight plum and sunset pink",
      "0c0814 1e142e fff3fa ff4f93 130d1f 2a1c40 2c1f42 5a3a80 cdb8de a893be 24020f 35e0b8 ffb454 ff7f78"),
    theme("inlet", "Inlet", "Bottle green and amber",
      "081512 132a25 f4ecdc f0ab3f 0c1c18 1c3931 1d3a33 3a6457 c3cdbd 98ada1 1f1302 62d69b f7dc6a ff8f7d"),
    theme("ember", "Ember", "Volcanic charcoal and orange",
      "100e0c 221e1a f7f1ea ff7a1f 171411 2e2823 2f2923 57493d cdc0b3 a39587 1f0d00 7ccf8a f5cf5b ff8585"),
    theme("paper", "Paper", "Warm pages and brick-red ink",
      "faf6ee fffdf8 2a231b 9c4221 f1ebdf e9e1d2 e0d7c6 bfb29c 574c3f 655a4b fffaf2 2a6237 744b00 a8262d"),
    theme("obsidian", "Obsidian", "Matte black and soft white",
      "0b0b0c 1a1a1c f3f3f4 e6e6ea 101011 262628 272729 4a4a4e c2c2c6 a0a0a6 111113 79cf9b e5c06a f58f8f"),
    theme("ocean", "Ocean", "Deep navy and neon aqua",
      "06131c 10293a eaf7fd 1fe0cc 091a26 17384d 173447 2e6480 b1cddb 90b1c2 02201d 6fe08f ffc76a ff9396"),
  ]);
  const byId = new Map(themes.map((item) => [item.id, item]));

  const channels = (hex) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));
  const mix = (from, to, amount) => {
    const b = channels(to);
    return "#" + channels(from).map((v, i) => Math.round(v + (b[i] - v) * amount).toString(16).padStart(2, "0")).join("");
  };
  const alpha = (hex, amount) => `rgba(${channels(hex).join(",")},${amount})`;
  const luminance = (hex) => {
    const [r, g, b] = channels(hex).map((v) => {
      v /= 255;
      return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const contrast = (a, b) => {
    const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p);
    return (x + 0.05) / (y + 0.05);
  };
  const lowest = (hex, grounds) => Math.min(...grounds.map((ground) => contrast(hex, ground)));
  // Black or white, whichever reads better on every one of these grounds.
  const pole = (grounds) => (lowest("#ffffff", grounds) >= lowest("#000000", grounds) ? "#ffffff" : "#000000");
  // The color itself when it already reads, otherwise the nearest step that does.
  function readable(hex, grounds, target) {
    if (lowest(hex, grounds) >= target) return hex;
    const end = pole(grounds);
    for (let amount = 0.04; amount < 1; amount += 0.04) {
      const next = mix(hex, end, amount);
      if (lowest(next, grounds) >= target) return next;
    }
    return end;
  }

  // "#1a2b3c", "1A2B3C" and "#abc" all name a color. Anything else is null.
  function color(raw) {
    const match = /^#?([0-9a-f]{6}|[0-9a-f]{3})$/i.exec(String(raw ?? "").trim());
    if (!match) return null;
    const hex = match[1].toLowerCase();
    return "#" + (hex.length === 3 ? hex.replace(/./g, "$&$&") : hex);
  }
  // A complete saved palette in lower case, or null. Extra or missing keys are refused.
  function normalize(value) {
    if (!value || typeof value !== "object" || Array.isArray(value)) return null;
    if (Object.keys(value).length !== keys.length) return null;
    const result = {};
    for (const key of keys) {
      if (!Object.hasOwn(value, key) || !/^#[0-9a-f]{6}$/i.test(value[key])) return null;
      result[key] = value[key].toLowerCase();
    }
    return result;
  }

  const isLight = (p) => luminance(p.base) > 0.18;
  const surfaces = (p) => [p.base, p.panel, p.surface, p.hover];
  // Selected rows and highlighted options sit on a wash of the accent.
  const grounds = (p) => [...surfaces(p), mix(p.base, p.accent, 0.14), mix(p.surface, p.accent, 0.14)];
  function inks(p) {
    const on = grounds(p),
      result = {};
    for (const key of ["text", "accent", "muted", "subtle", "success", "caution", "error"])
      result[key] = readable(p[key], on, 4.5);
    result.accentText = readable(p.accentText, [p.accent], 4.5);
    return result;
  }
  // adjusted: colors shown a little lighter or darker than chosen.
  // clash: no single text color can be read on all four backgrounds.
  function review(p) {
    const ink = inks(p),
      four = surfaces(p);
    return {
      adjusted: Object.keys(ink).filter((key) => ink[key] !== p[key]),
      clash: lowest(pole(four), four) < 4.5,
    };
  }

  function tokens(p) {
    const light = isLight(p),
      ink = inks(p),
      on = surfaces(p);
    // graph.js appends alpha to both flow colors, so they stay six-digit hex.
    const head = readable(p.accent, on, 3),
      tail = readable(mix(p.accent, p.base, 0.27), [p.base, p.panel], 2.4);
    const danger = readable(p.error, ["#ffffff"], 5);
    const result = {
      "--bg": p.base, "--side": p.panel, "--elev": p.surface, "--menu": p.surface, "--muted-bg": p.panel,
      "--field": p.base, "--hover": p.hover,
      "--border": p.hairline, "--rule": mix(p.hairline, p.base, 0.4), "--strong": p.border,
      "--text": ink.text, "--sub": ink.muted, "--muted": ink.subtle,
      "--flow-a": tail, "--flow-b": head, "--accent": ink.accent, "--focus": head,
      "--button": p.accent, "--button-text": ink.accentText,
      "--button-hover": mix(p.accent, luminance(ink.accentText) > luminance(p.accent) ? "#000000" : "#ffffff", 0.14),
      "--tint": alpha(p.accent, 0.14), "--tint-hover": alpha(p.accent, 0.23), "--ring": alpha(head, 0.14),
      "--green": ink.success, "--yellow": ink.caution, "--danger": ink.error,
      "--danger-bg": danger, "--danger-hover": mix(danger, "#000000", 0.12),
      "--backdrop": light ? alpha(ink.text, 0.38) : alpha(mix(p.base, "#000000", 0.6), 0.72),
      "--panel-shadow": light
        ? `0 18px 50px ${alpha(ink.text, 0.17)},0 3px 9px ${alpha(ink.text, 0.09)}`
        : "0 22px 60px #000a,0 3px 12px #0005",
    };
    return result;
  }

  // What a saved choice shows. An unknown id or a broken custom palette falls back to dark.
  function resolve(id, custom, systemLight = false) {
    if (id === "system") id = systemLight ? "light" : "dark";
    if (id === "custom") {
      const own = normalize(custom);
      if (own) return { id, palette: own, light: isLight(own), builtin: false };
    }
    const item = byId.get(id)?.palette ? byId.get(id) : byId.get("dark");
    const builtin = item.id === "dark" || item.id === "light";
    return { id: item.id, palette: item.palette, light: isLight(item.palette), builtin };
  }
  let applied = "";
  function apply(root, id, custom, systemLight) {
    const next = resolve(id, custom, systemLight);
    root.classList.toggle("light", next.light);
    // State arrives several times a second. Restyle only for a real change.
    const signature = next.builtin ? "" : next.id + JSON.stringify(next.palette);
    if (root.dataset.theme === next.id && applied === signature) return;
    applied = signature;
    root.dataset.theme = next.id;
    const values = tokens(next.palette);
    for (const name of Object.keys(values)) {
      if (next.builtin) root.style.removeProperty(name);
      else root.style.setProperty(name, values[name]);
    }
    return values;
  }
  return Object.freeze({ keys, labels, themes, color, normalize, contrast, review, tokens, resolve, apply });
})();
