importScripts("capture.js", "routes.js", "delivery.js", "page-controls.js", "themes.js", "appearance.js", "theme-sync.js");

const contexts = ["link", "image", "video", "audio"];
// Match the desktop app's media routes. Rill validates the actual video/post ID.
const mediaPages = [
  ...(typeof RILL_STORE_BUILD === "undefined" ? [{
    hosts: ["youtube.com", "www.youtube.com", "m.youtube.com", "music.youtube.com"],
    paths: ["watch*", "shorts/*", "live/*", "embed/*"],
  },
  { hosts: ["youtube-nocookie.com", "www.youtube-nocookie.com"], paths: ["embed/*"] },
  { hosts: ["youtu.be", "www.youtu.be"], paths: ["*"] }] : []),
  {
    hosts: ["x.com", "twitter.com"].flatMap((site) => [site, `www.${site}`, `mobile.${site}`, `m.${site}`]),
    paths: ["*/status/*", "statuses/*"],
  },
];
const handoffPage = chrome.runtime.getURL("handoff.html");
const pending = new Map();

chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create(
      {
        id: "keep-next",
        title: "Keep next download in Chrome",
        type: "checkbox",
        contexts: ["action"],
      },
      () => void syncException(),
    );
    for (const context of contexts) {
      const item = {
        id: context,
        title: `Download ${context} with Rill`,
        contexts: [context],
      };
      // Chrome's match patterns cannot express magnet: links. Check linkUrl on click.
      if (context !== "link") item.targetUrlPatterns = ["http://*/*", "https://*/*"];
      chrome.contextMenus.create(item);
    }
    chrome.contextMenus.create({
      id: "page",
      title: "Save media with Rill",
      contexts: ["page"],
      documentUrlPatterns: mediaPages.flatMap(({ hosts, paths }) =>
        hosts.flatMap((host) => paths.map((path) => `*://${host}/${path}`)),
      ),
    });
  });
});

async function syncException() {
  const { capture = true } = await chrome.storage.local.get("capture");
  const { keepNext = false } = await chrome.storage.session.get("keepNext");
  const checked = capture === true && keepNext === true;
  if (!checked && keepNext) await RillCapture.oneShot(false);
  chrome.contextMenus.update(
    "keep-next",
    { checked, enabled: capture === true },
    () => void chrome.runtime.lastError,
  );
}

chrome.runtime.onStartup.addListener(() => void syncException());
chrome.storage.onChanged.addListener((changes, area) => {
  if (area === "local" && changes.capture) void syncException();
});

function selectedAddress(info) {
  const context = info.menuItemId;
  // Linked images can have both addresses. Only use the one the menu names.
  if (context === "link") return info.linkUrl;
  if (context === "page") return info.pageUrl;
  if (contexts.includes(context) && context === info.mediaType) return info.srcUrl;
}

function validWebAddress(url, context) {
  // Check the raw authority too. URL parsing can silently repair malformed input.
  const authority = /^https?:\/\/([^/?#]+)/i.exec(url)?.[1];
  if (!authority || /[@\\]/.test(authority) || /[\x00-\x1f\x7f-\x9f]/.test(url)) return false;
  try {
    const { hostname, port } = new URL(url);
    return context !== "page" || (!port && mediaPages.some((site) => site.hosts.includes(hostname)));
  } catch {
    return false;
  }
}

// Match the desktop tracker's scheme, authority and port checks before handoff.
function validTracker(value) {
  const authority = /^(?:https?|udp):\/\/([^/?#]+)/i.exec(value)?.[1];
  if (!authority || authority.includes("@") || /[\s#\\]/.test(value) ||
      new TextEncoder().encode(value).length > 4096) return false;
  const { hostname, protocol, port } = new URL(value);
  return !!hostname && port !== "0" && (protocol !== "udp:" || !!port);
}

function validMagnet(url) {
  if (url.length > maxLinkLength || !/^magnet:\?/i.test(url) || /[\s#\\]/.test(url) ||
      new TextEncoder().encode(url).length > maxLinkLength) return false;

  // Decode fields strictly for validation only. Keep signed tracker URLs intact.
  let found = false;
  try {
    for (const field of url.slice("magnet:?".length).split("&")) {
      const separator = field.indexOf("=");
      if (separator < 1) return false;
      const name = decodeURIComponent(field.slice(0, separator)).toLowerCase();
      const value = decodeURIComponent(field.slice(separator + 1).replaceAll("+", " "));
      if (/[\x00-\x1f\x7f-\x9f]/.test(name + value)) return false;
      if (name === "tr" && value && !validTracker(value)) return false;
      if (name !== "xt") continue;
      // Hybrid links can include a v2 hash alongside the required v1 hash.
      if (/^urn:btmh:1220[a-f0-9]{64}$/i.test(value)) continue;
      if (found || !/^urn:btih:(?:[a-f0-9]{40}|[a-z2-7]{32})$/i.test(value)) return false;
      found = true;
    }
  } catch {
    return false;
  }
  return found;
}

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  if (info.menuItemId === "keep-next") {
    await RillCapture.oneShot(info.checked === true);
    return;
  }
  const url = selectedAddress(info);
  if (typeof url !== "string") return;
  if (typeof RILL_STORE_BUILD !== "undefined" &&
      [url, info.pageUrl, info.frameUrl, tab?.url].some(excludedDownload)) return;
  const web = validWebAddress(url, info.menuItemId);
  if (!web) {
    if (info.menuItemId !== "link" || tab?.incognito !== false || chrome.extension?.inIncognitoContext)
      return;
    if (!validMagnet(url)) return showHandoff({ notice: "unsupported" }, false);
  }

  let error, timer;
  try {
    // Add opens the desktop confirmation. Never send a magnet as a capture.
    const request = chrome.runtime.sendNativeMessage("com.rill.downloads", {
      action: "add",
      url,
    });
    const response = await Promise.race([
      request,
      new Promise((resolve) => {
        timer = setTimeout(resolve, 15_000);
      }),
    ]);
    if (response?.ok === true) return;
    if (web && typeof response?.error === "string") error = response.error.trim().slice(0, 240);
  } catch {
    // The host may not be registered. Never retry automatically.
  } finally {
    clearTimeout(timer);
  }

  // Neither a magnet nor a host error that may echo private trackers goes to the popup.
  return showHandoff(web ? { url, error } : { notice: "magnet" }, tab?.incognito ?? false);
});

async function showHandoff(data, incognito) {
  // Keep signed addresses out of the popup URL and browser history.
  const ticket = crypto.randomUUID();
  pending.set(ticket, data);
  setTimeout(() => pending.delete(ticket), 30_000);
  await chrome.windows
    .create({
      url: `${handoffPage}#${ticket}`,
      type: "popup",
      focused: true,
      incognito,
      width: 464,
      height: data.notice ? 264 : 438,
    })
    .catch(() => {
      pending.delete(ticket);
      console.warn("Rill could not open the link preview.");
    });
}

chrome.runtime.onMessage.addListener((message, sender, reply) => {
  if (!message?.ticket || sender.id !== chrome.runtime.id || sender.url?.split("#")[0] !== handoffPage)
    return;
  const data = pending.get(message.ticket);
  pending.delete(message.ticket);
  reply(data ?? null);
});
