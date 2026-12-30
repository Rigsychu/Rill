// Service worker only. The desktop reports just a preset or an active custom
// palette. Render the same colors the app uses once, independent of transfers.
(() => {
  "use strict";
  if (!globalThis.RillAppearance || !chrome.action?.setIcon || chrome.extension?.inIncognitoContext) return;
  const { key, colors } = RillAppearance;
  const popup = chrome.runtime.getURL("popup.html");
  let icon;
  let revision = 0;
  let pending;

  // The two original themes use hand-tuned colors in ui/app.css. Their
  // swatches only seed the editor, unlike the other presets.
  const builtin = {
    dark: {
      "--menu": "#151e2d", "--muted-bg": "#0d131f", "--rule": "#182131", "--field": "#090e17",
      "--muted": "#8696ae", "--flow-a": "#4f73ff", "--flow-b": "#43e0ff",
      "--accent": "#62dcff", "--focus": "#7ae4ff", "--button-hover": "#86e7ff",
    },
    light: {
      "--muted-bg": "#f5f9fd", "--rule": "#e6edf5", "--field": "#fafcff", "--muted": "#5b6b82",
      "--flow-a": "#3a5cf5", "--flow-b": "#00a3dd", "--accent": "#0a5ac4", "--focus": "#0a6fe0",
      "--button-hover": "#0a4dba", "--green": "#0d7a57",
    },
  };

  async function draw(values, version) {
    const signature = values["--button"] + values["--button-text"];
    if (icon === signature) return;
    const response = await fetch(chrome.runtime.getURL("mark.rgba"));
    if (!response.ok || version !== revision) return;
    const pixels = new Uint8ClampedArray(await response.arrayBuffer());
    if (pixels.length !== 64 * 64 * 4 || version !== revision) return;
    const rgb = value => value.slice(1).match(/../g).map(c => parseInt(c, 16));
    const body = rgb(values["--button"]), arrow = rgb(values["--button-text"]);
    // The same accent/ink/highlight mask as src/tray/mark.rs.
    for (let i = 0; i < pixels.length; i += 4) {
      const a = pixels[i], b = pixels[i+1], shine = pixels[i+2];
      for (let j = 0; j < 3; j++)
        pixels[i+j] = shine + Math.round((a * body[j] + b * arrow[j]) / 255);
    }
    const source = new OffscreenCanvas(64, 64);
    source.getContext("2d").putImageData(new ImageData(pixels, 64, 64), 0, 0);
    const imageData = {};
    for (const size of [16, 20, 24, 32, 40, 48]) {
      const ctx = new OffscreenCanvas(size, size).getContext("2d");
      ctx.imageSmoothingQuality = "high";
      ctx.drawImage(source, 0, 0, size, size);
      imageData[size] = ctx.getImageData(0, 0, size, size);
    }
    await chrome.action.setIcon({ imageData });
    if (version === revision) icon = signature;
  }

  async function save(appearance, version) {
    if (!appearance || version !== revision) return;
    const resolved = RillThemes.resolve(appearance.theme, appearance.palette);
    if (resolved.id !== appearance.theme) return;
    const values = colors({ ...RillThemes.tokens(resolved.palette), ...builtin[resolved.id] });
    if (!values) return;
    const next = { light: resolved.light, colors: values };
    const cached = (await chrome.storage.local.get(key))[key];
    if (version !== revision) return;
    if (cached?.light !== next.light || Object.keys(values).some(k => cached.colors?.[k] !== values[k]))
      await chrome.storage.local.set({ [key]: next });
    if (version === revision) await draw(values, version);
  }

  // No page views, transfer links or filenames are sent on a theme check.
  // Refresh on the return to Chrome, never on a timer or per page/hover.
  async function refresh() {
    const version = ++revision;
    try {
      const result = await chrome.runtime.sendNativeMessage("com.rill.downloads", { action: "ping" });
      if (result?.ok && result.version) globalThis.scheduleLocalUpdate?.(result.version);
      if (result?.ok && result.appearance) return await save(result.appearance, version);
    } catch { /* The desktop can be installed later. Keep the last good theme. */ }
    const local = (await chrome.storage.local.get(key))[key];
    const previous = colors(local?.colors);
    if (previous && version === revision) await draw(previous, version);
  }
  function sync() {
    clearTimeout(pending);
    pending = setTimeout(() => { void refresh().catch(() => {}); }, 350);
  }
  chrome.runtime.onInstalled.addListener(sync);
  chrome.runtime.onStartup.addListener(sync);
  chrome.windows.onFocusChanged.addListener(id => {
    if (id !== chrome.windows.WINDOW_ID_NONE) sync();
  });
  chrome.runtime.onMessage.addListener((message, sender) => {
    if (message?.type === "rill-appearance" && sender.id === chrome.runtime.id &&
        sender.url === popup && !sender.tab?.incognito) {
      clearTimeout(pending);
      void save(message.appearance, ++revision).catch(() => {});
    }
  });
})();
