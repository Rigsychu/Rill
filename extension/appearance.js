// Used on Rill pages and in the isolated worlds of optional media buttons.
// Share one sheet per document. Keep the variables inside each closed shadow
// tree, off the site and off its host element. A repeated injection is a no-op.
(() => {
  "use strict";
  if (globalThis.RillAppearance || chrome.extension?.inIncognitoContext) return;
  const key = "rillAppearance";
  const names = [
    "bg", "side", "elev", "menu", "muted-bg", "field", "hover", "border", "rule", "strong",
    "text", "sub", "muted", "flow-a", "flow-b", "accent", "focus", "button", "button-text",
    "button-hover", "green", "yellow", "danger",
  ];
  const hex = /^#[0-9a-f]{6}$/i;
  function colors(values) {
    const result = {};
    for (const name of names) {
      const value = values?.["--" + name];
      if (typeof value !== "string" || !hex.test(value)) return null;
      result["--" + name] = value;
    }
    return result;
  }

  // Nothing outside this list is ever accepted as a CSS value.
  function declarations(snapshot) {
    const tokens = colors(snapshot?.colors);
    if (!tokens || typeof snapshot.light !== "boolean") return "";
    const button = tokens["--button"];
    tokens["--tint"] = button + "24";
    tokens["--tint-hover"] = button + "3b";
    tokens["--ring"] = tokens["--flow-b"] + "24";
    return "color-scheme:" + (snapshot.light ? "light" : "dark") + ";" +
      Object.entries(tokens).map(([k,v]) => k + ":" + v).join(";");
  }

  let sheet;
  function attach(root) {
    const page = root === document.documentElement;
    if (!sheet) {
      const selector = page ? ":root" : ":host > *";
      sheet = new CSSStyleSheet();
      // Shadow trees still inherit custom properties from the page. Reset ours
      // while loading and when storage is cleared so local fallbacks win.
      const reset = page ? "" : [...names, "ring", "tint", "tint-hover"]
        .map(name => "--" + name + ":initial").join(";") + ";color-scheme:dark";
      const apply = snapshot => sheet.replaceSync(selector + "{" + (declarations(snapshot) || reset) + "}");
      apply(null);
      let changed = false;
      chrome.storage.local.onChanged.addListener(changes => {
        if (!changes[key]) return;
        changed = true;
        apply(changes[key].newValue);
      });
      chrome.storage.local.get(key).then(state => {
        if (!changed) apply(state[key]);
      }).catch(() => {});
    }
    const target = page ? document : root;
    if (!target.adoptedStyleSheets.includes(sheet))
      target.adoptedStyleSheets = [...target.adoptedStyleSheets, sheet];
  }

  globalThis.RillAppearance = Object.freeze({ key, colors, attach });
  if (typeof document !== "undefined" && location.protocol === "chrome-extension:")
    attach(document.documentElement);
})();
