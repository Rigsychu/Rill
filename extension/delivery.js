"use strict";

// The overlay and the private popup share a fixed vocabulary. Never use
// helper output, account details or a file path as an on-page error.
function RillMediaFailure(code) {
  // Only the bundled extension offers the opt-in sign-in (see routes.js).
  const session = typeof RillSession !== "undefined" && RillSession?.available ? RillSession.hint : "";
  switch (code) {
    case "media-tools": return "Install Rill’s optional media tools to save videos from posts.";
    case "media-verification": return session ? "The site requested a bot check." + session
      : "The site requested a bot check. Rill doesn’t use your browser sign-in. Try later or use the site’s download option if available.";
    case "media-signin": return session ? "The site requires sign-in or verification." + session
      : "The site requires sign-in or verification. Rill doesn’t use your browser sign-in.";
    case "media-refused": return "The site refused the media request. Try again later.";
    case "media-unavailable": return "This video is unavailable or the post has no accessible video.";
    case "media-format": return "That format is unavailable. Check qualities or try Best video.";
    case "media-network": return "Rill couldn’t reach the site. Check your connection and try again.";
    case "media-disk": return "There isn’t enough disk space. Free some space and try again.";
    case "media-protected": return "Rill can’t download protected media.";
    case "media-error": return "The media tool couldn’t process this video. Check the link and your media tools.";
    default: return "";
  }
}

// One ID per gesture, generated here in the extension, never by a web page.
// Only media / assets support receipts. Add, magnets and automatic Chrome
// takeover have different consent or fallback behavior and are never replayed.
const deliverToRill = (() => {
  const host = "com.rill.downloads";
  const unknown = { ok: false, code: "unconfirmed",
    error: "Check Rill’s queue before retrying. Open the extension to check its connection." };

  function disconnected(error) {
    // Browser messages vary, and may contain private paths. Return fixed copy.
    const reason = String(error?.message || "");
    if (/host (?:not found|is not registered)|failed to start native messaging host/i.test(reason))
      return { ok: false, code: "setup", error: "Open Rill → Browser extension and enable browser integration." };
    if (/forbidden|disabled by|not allowed|blocked by/i.test(reason))
      return { ok: false, code: "blocked", error: "This browser blocked Rill’s connection. Check its extension settings." };
    return unknown;
  }

  // A one-shot port lets a worker reconnect if the original messaging channel
  // closed. Close it on every path, including a hung native host.
  async function exchange(message, usePort = false) {
    const ms = message.action === "receipt" ? 4500 : message.action === "asset" ? 22000 : 14000;
    let timer, port;
    try {
      const timeout = new Promise(resolve => { timer = setTimeout(() => resolve(null), ms); });
      const call = usePort && chrome.runtime.connectNative ? new Promise((resolve, reject) => {
        port = chrome.runtime.connectNative(host);
        port.onMessage.addListener(resolve);
        port.onDisconnect.addListener(() => reject(chrome.runtime.lastError || new Error("Disconnected")));
        port.postMessage(message);
      }) : chrome.runtime.sendNativeMessage(host, message);
      const result = await Promise.race([call, timeout]);
      return typeof result?.ok === "boolean" ? result : unknown;
    } catch (error) {
      return disconnected(error);
    } finally {
      clearTimeout(timer);
      try { port?.disconnect(); } catch { /* already disconnected */ }
    }
  }

  return async (message, stillAllowed = async () => true) => {
    if (!["media", "asset"].includes(message.action)) return unknown;
    const delivery = crypto.randomUUID();
    const request = { ...message, delivery };
    const first = await exchange(request);
    if (first.ok || !["unconfirmed", "queue"].includes(first.code)) {
      if (first.ok === false && first.error === "Invalid native request")
        return { ok: false, code: "update", error: "Update the Rill desktop app to match this extension." };
      return first;
    }

    // A lost reply doesn't mean the write failed. Only an explicit negative
    // receipt from a compatible host permits one retry with the SAME ID.
    const check = await exchange({ action: "receipt", delivery }, true);
    if (check.ok && check.received === true) return { ok: true };
    if (!check.ok || check.received !== false) return unknown;
    if (!(await stillAllowed())) return { ok: false, code: "access" };
    const second = await exchange(request, true);
    if (second.ok || !["unconfirmed", "queue"].includes(second.code)) return second;
    const final = await exchange({ action: "receipt", delivery });
    return final.ok && final.received === true ? { ok: true } : unknown;
  };
})();
