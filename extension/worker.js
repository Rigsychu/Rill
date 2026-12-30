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
let menuRequests = 0;

// Reuse the desktop ping on browser startup, focus and popup open. The
// desktop updater installs the files. Chrome only needs to reload them.
let updateTimer, updateTarget;
function scheduleLocalUpdate(desktop) {
  if (typeof RILL_STORE_BUILD !== "undefined" || chrome.extension?.inIncognitoContext) return;
  clearTimeout(updateTimer);
  updateTarget = desktop;
  if (desktop === chrome.runtime.getManifest().version) return;
  updateTimer = setTimeout(() => void reloadWhenIdle(desktop, 10), 1000);
}

async function reloadWhenIdle(desktop, attempts) {
  if (desktop !== updateTarget || !(await hasLocalUpdate(desktop))) return;
  try {
    // A reload clears session storage and disconnects native messages.
    // Check again after the last await, before yielding to another event.
    const changes = pageChanges;
    await changes;
    const [{ keepNext, pageGrantUntil }, views] = await Promise.all([
      chrome.storage.session.get(["keepNext", "pageGrantUntil"]),
      self.clients.matchAll({ type: "window", includeUncontrolled: true }),
    ]);
    if (desktop !== updateTarget || keepNext) return;
    if (pageGrantUntil > Date.now() || changes !== pageChanges || views.length || RillCapture.busy() ||
        menuRequests || pageRequests || pending.size) {
      // A long-lived view can outlast the worker. The next ping retries.
      if (attempts > 0) {
        clearTimeout(updateTimer);
        updateTimer = setTimeout(() => void reloadWhenIdle(desktop, attempts - 1), 2000);
      }
      return;
    }
    updateTarget = undefined;
    chrome.runtime.reload();
  } catch { /* Keep the current worker until a later successful check. */ }
}

chrome.runtime.onMessage.addListener((message, sender, reply) => {
  if (message?.type !== "rill-local-update" || sender.id !== chrome.runtime.id ||
      sender.url !== pagePopup || sender.tab?.incognito || typeof message.desktop !== "string") return;
  scheduleLocalUpdate(message.desktop);
  reply({ scheduled: true });
});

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
      id: "selection",
      title: "Send selected links to Rill",
      contexts: ["selection"],
      documentUrlPatterns: ["http://*/*", "https://*/*"],
    });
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
  if (area === "session" && changes.keepNext?.oldValue && !changes.keepNext.newValue && updateTarget)
    scheduleLocalUpdate(updateTarget);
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

// Chrome serializes this function into the isolated world of the clicked
// frame. Read the live range only. Never clone the DOM or click a link.
function selectionCandidates(expectedPage, plainText) {
  const urls = [];
  // Bound intermediate work before the worker applies the tighter native
  // request limits. Relative paths can expand substantially against a base.
  let unsupported = 0, budget = 1024 * 1024;
  const large = { notice: "selectionLarge" };
  function add(raw, base) {
    budget -= raw.length;
    if (budget < 0) return;
    const value = raw.trim();
    // Check before URL() can repair a missing host or discard empty credentials.
    const absolute = /^(?:https?:)?\/\//i.test(value);
    if (!value || value.startsWith("#") || /[\x00-\x1f\x7f-\x9f\\]/.test(value) ||
        (/^https?:/i.test(value) && !absolute) ||
        (absolute && !/^(?:https?:)?\/\/[^/@?#]+(?:[/?#]|$)/i.test(value))) {
      unsupported++;
      return;
    }
    try {
      const url = new URL(value, base);
      if (!["http:", "https:"].includes(url.protocol) || url.username || url.password) unsupported++;
      else {
        budget -= Math.max(0, url.href.length - raw.length);
        if (budget >= 0) urls.push(url.href);
      }
    } catch {
      unsupported++;
    }
  }
  function plain(text) {
    budget -= text.length;
    if (budget < 0) return;
    // Avoid interpreting an embedded redirect as another link. Keep signed
    // query strings intact and ignore surrounding prose punctuation.
    for (const match of text.matchAll(/\b(?:[\w+.-]{1,24}:\/\/|mailto:|magnet:|data:|blob:|javascript:)[^\s<>"“”]+/gi)) {
      const end = { "(": ")", "[": "]", "{": "}", "'": "'" }[text[match.index - 1]];
      let length = match[0].length;
      while (length && ".,;!".includes(match[0][length - 1])) length--;
      const token = match[0].slice(0, length);
      if (end && token.endsWith(end)) add(token.slice(0, -1));
      else add(match[0].includes("?") ? match[0] : token);
      if (budget < 0) break;
    }
  }
  // Editable controls expose their selected text in the context-menu event.
  // Do not inspect the rest of a form field.
  if (typeof plainText === "string") {
    plain(plainText);
    return budget < 0 ? large : { urls, unsupported };
  }
  const selection = document.getSelection();
  if (location.href !== expectedPage || !selection?.rangeCount || selection.isCollapsed)
    return { notice: "selectionUnavailable" };
  const range = selection.getRangeAt(0);
  let node = range.commonAncestorContainer, text = "";
  const anchors = new Set();
  const blocks = [];
  // Opacity applies to the entire subtree even though a child's computed
  // opacity can still be 1. TreeWalker does not filter its starting node.
  const transparent = n => n.nodeType === Node.ELEMENT_NODE && getComputedStyle(n).opacity === "0";
  for (let parent = node; parent; parent = parent.parentElement) {
    if (transparent(parent)) return { urls, unsupported };
  }
  const walker = document.createTreeWalker(node, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, {
    acceptNode: n => range.intersectsNode(n) && !transparent(n) ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_REJECT,
  });
  do {
    if (budget < 0 || text.length > budget) return large;
    const isText = node.nodeType === Node.TEXT_NODE;
    const element = isText ? node.parentElement : node;
    if (!element || element.nodeType !== Node.ELEMENT_NODE) continue;
    const style = getComputedStyle(element);
    if (style.visibility !== "visible" || style.userSelect === "none" ||
        (style.display !== "contents" && !element.getClientRects().length)) continue;
    const anchor = element.closest("a[href]");
    // A TreeWalker visits opening elements only. Detect closing blocks too,
    // so adjacent lines stay separate even when the HTML has no whitespace.
    const block = !isText && style.display !== "contents" && !style.display.startsWith("inline");
    let lineBreak = block || element.localName === "br";
    while (blocks.length && !blocks.at(-1).contains(node)) {
      blocks.pop();
      lineBreak = true;
    }
    if (block) blocks.push(element);
    if (text && (anchor || lineBreak)) {
      plain(text);
      text = "";
    }
    if (isText) {
      const part = node.data.slice(node === range.startContainer ? range.startOffset : 0,
        node === range.endContainer ? range.endOffset : undefined);
      if (!anchor) { text += part; continue; }
      if (!part.trim()) continue;
    } else if (!element.matches("img, svg, video, canvas, audio")) continue;
    if (anchor && !anchors.has(anchor)) {
      anchors.add(anchor);
      add(anchor.getAttribute("href"), document.baseURI);
    }
  } while ((node = walker.nextNode()));
  plain(text);
  return budget < 0 ? large : { urls, unsupported };
}

async function reviewSelection(info, tab) {
  const notice = (name) => showHandoff({ notice: name }, tab?.incognito ?? false);
  if (tab?.incognito !== false || chrome.extension?.inIncognitoContext) return notice("selectionPrivate");
  const page = info.frameUrl || info.pageUrl || tab.url;
  const frame = info.frameId ?? 0;
  if (!Number.isInteger(tab.id) || tab.id < 0 || !Number.isInteger(frame) || frame < 0 ||
      !validWebAddress(page) || [info.pageUrl, info.frameUrl, tab.url].some(excludedDownload))
    return notice("selectionUnavailable");
  let candidates;
  try {
    if (info.editable) candidates = selectionCandidates(null, info.selectionText ?? "");
    else {
      const [output] = await chrome.scripting.executeScript({
        target: { tabId: tab.id, frameIds: [frame] }, world: "ISOLATED",
        func: selectionCandidates, args: [page],
      });
      if (output?.frameId === frame) candidates = output.result;
    }
  } catch {
    // Restricted pages and cross-origin frames may not grant activeTab access.
  }
  if (candidates?.notice === "selectionLarge") return notice("selectionLarge");
  if (!Array.isArray(candidates?.urls)) return notice("selectionUnavailable");

  const bytes = new TextEncoder(), unique = new Set(), urls = [];
  let duplicates = 0, unsupported = candidates.unsupported || 0;
  for (const url of candidates.urls) {
    if (!validWebAddress(url) || excludedDownload(url)) { unsupported++; continue; }
    if (bytes.encode(url).length > maxLinkLength) return notice("selectionLarge");
    // Compare exactly as Rill does, ignoring fragments but preserving signed queries.
    const key = new URL(url);
    key.hash = "";
    if (unique.has(key.href)) { duplicates++; continue; }
    if (urls.length === 1000) return notice("selectionLarge");
    unique.add(key.href);
    urls.push(url);
  }
  if (!urls.length) return notice("selectionEmpty");
  const request = { action: "review_links", urls };
  if (duplicates) request.duplicates = duplicates;
  if (unsupported) request.unsupported = unsupported;
  if (bytes.encode(JSON.stringify(request)).length > 128 * 1024) return notice("selectionLarge");
  const response = await sendForReview(request);
  if (response?.ok !== true) return notice("selectionFailed");
}

// One native call per context-menu action. A lost response may still have
// opened the desktop editor, so never retry automatically.
async function sendForReview(message) {
  let timer;
  try {
    const request = chrome.runtime.sendNativeMessage("com.rill.downloads", message);
    return await Promise.race([
      request,
      new Promise((resolve) => { timer = setTimeout(resolve, 15_000); }),
    ]);
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
  }
}

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  menuRequests++;
  try {
    await handleMenu(info, tab);
  } finally {
    menuRequests--;
  }
});

async function handleMenu(info, tab) {
  if (info.menuItemId === "keep-next") {
    await RillCapture.oneShot(info.checked === true);
    return;
  }
  if (info.menuItemId === "selection") return reviewSelection(info, tab);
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

  // Add opens the desktop confirmation. Never send a magnet as a capture.
  const response = await sendForReview({ action: "add", url });
  if (response?.ok === true) return;
  const error = web && typeof response?.error === "string" ? response.error.trim().slice(0, 240) : undefined;

  // Neither a magnet nor a host error that may echo private trackers goes to the popup.
  return showHandoff(web ? { url, error } : { notice: "magnet" }, tab?.incognito ?? false);
}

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
      height: data.notice === "session" ? 372 : data.notice ? 264 : 438,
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
