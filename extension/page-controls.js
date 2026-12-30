"use strict";

// The two wildcard grants are a separate opt-in. Never expand the named-site
// script or a pre-0.2 preference when the manifest gains more permissions.
const pageManifest = chrome.runtime.getManifest();
const pageOrigins = pageManifest.optional_host_permissions;
const pageScopes = {
  sites: pageOrigins.filter((origin) =>
    /^https:\/\/(?:www\.)?(?:x|twitter)\.com\/\*$/.test(origin) ||
    (typeof RILL_STORE_BUILD === "undefined" && /^https:\/\/(?:www\.|m\.)?youtube\.com\/\*$/.test(origin))),
  all: ["https://*/*", "http://*/*"],
};
const pagePopup = chrome.runtime.getURL("popup.html");
const pageFilter = { ids: ["rill-page-media", "rill-hover"] };
const pageGrantKeys = ["pageGrantUntil", "pageGrantScope"];
const validPageScope = (scope) => scope === "sites" || scope === "all";
const hasPageAccess = (scope) => chrome.permissions.contains({ origins: pageScopes[scope] });

async function pagePreference() {
  const { pageButtons, pageScope = "sites" } = await chrome.storage.local.get(["pageButtons", "pageScope"]);
  return {
    enabled: pageButtons === true && validPageScope(pageScope),
    scope: validPageScope(pageScope) ? pageScope : "sites",
  };
}

async function removePageAccess() {
  // Removing even an ungranted wildcard can affect narrower host patterns.
  // Only pass active, optional origins to Chrome.
  const grants = await chrome.permissions.getAll();
  const origins = (grants.origins ?? []).filter((origin) =>
    pageOrigins.includes(origin) && !pageManifest.host_permissions?.includes(origin));
  if (origins.length && (await chrome.permissions.remove({ origins })) === false) {
    throw new Error("Could not remove optional access.");
  }
}

function pageScript(id, file, matches) {
  return {
    id, matches, js: ["appearance.js", file], persistAcrossSessions: true,
    ...(typeof RILL_STORE_BUILD !== "undefined" && matches.includes("https://*/*") ? {
      excludeMatches: ["youtube.com", "youtube-nocookie.com", "youtu.be", "googlevideo.com", "ytimg.com", "youtubeeducation.com"]
        .map(host => "*://*." + host + "/*"),
    } : {}),
    runAt: "document_idle", allFrames: false, world: "ISOLATED",
  };
}

function samePageScript(old, expected) {
  return old.id === expected.id && old.js?.length === expected.js.length &&
    expected.js.every((script, i) => old.js[i] === script) &&
    old.matches?.length === expected.matches.length && expected.matches.every((m) => old.matches.includes(m)) &&
    !old.allFrames && !old.matchOriginAsFallback && !old.css?.length &&
    (old.excludeMatches?.length ?? 0) === (expected.excludeMatches?.length ?? 0) &&
    (expected.excludeMatches ?? []).every(pattern => old.excludeMatches.includes(pattern)) &&
    old.persistAcrossSessions !== false && (old.runAt ?? "document_idle") === expected.runAt &&
    (old.world ?? "ISOLATED") === expected.world;
}

async function reconcileScripts(scope) {
  const expected = scope ? [
    pageScript(pageFilter.ids[0], "page-media.js", pageScopes.sites),
    pageScript(pageFilter.ids[1], "hover.js", pageScopes[scope]),
  ] : [];
  const scripts = await chrome.scripting.getRegisteredContentScripts(pageFilter);
  const stale = scripts.filter((old) => pageFilter.ids.includes(old.id) &&
    !expected.some((row) => samePageScript(old, row)));
  if (stale.length) await chrome.scripting.unregisterContentScripts({ ids: stale.map((row) => row.id) });
  const missing = expected.filter((row) => !scripts.some((old) => samePageScript(old, row)));
  if (missing.length) await chrome.scripting.registerContentScripts(missing);
}

async function reconcilePages(wanted, requestedScope) {
  const current = await pagePreference();
  let scope = requestedScope ?? current.scope;
  let enabled = wanted ?? current.enabled;
  const explicit = wanted !== undefined || requestedScope !== undefined;
  if (explicit) await chrome.storage.session.remove(pageGrantKeys);

  // Chrome can revoke matching exact grants along with a wildcard. The popup
  // removes broad access before requesting the named sites on a downgrade.
  if (enabled && !(await hasPageAccess(scope))) {
    // A denied upgrade must leave a previously authorized selection intact.
    scope = current.scope;
    enabled = current.enabled && current.scope === "sites" && requestedScope === "all" &&
      await hasPageAccess("sites");
  }

  if (enabled) {
    await reconcileScripts(scope);
    if (!(await hasPageAccess(scope))) throw new Error("Site access changed.");
    await chrome.storage.local.set({ pageButtons: true, pageScope: scope });
  } else {
    // Already injected scripts listen for this change to remove their UI.
    await chrome.storage.local.set({ pageButtons: false, pageScope: scope });
    await reconcileScripts();
    // A removal event may be the first half of a scope change. Leave the
    // pending grant and any newly approved narrower access alone in that case.
    if (wanted === false) await removePageAccess();
  }
  const ok = (wanted === undefined || wanted === enabled) &&
    (requestedScope === undefined || requestedScope === scope);
  return { ok, enabled, scope };
}

// Serialize popup actions and permission events, including events emitted by
// remove(). A prompt can close the popup before it gets the grant result.
let pageChanges = Promise.resolve();
function changePages(wanted, scope, added) {
  pageChanges = pageChanges.then(async () => {
    if (added) {
      const { pageGrantUntil, pageGrantScope } = await chrome.storage.session.get(pageGrantKeys);
      if (!Number.isFinite(pageGrantUntil) || pageGrantUntil <= Date.now() || !validPageScope(pageGrantScope)) {
        await chrome.storage.session.remove(pageGrantKeys);
        return;
      }
      if (!added.some((origin) => pageScopes[pageGrantScope].includes(origin)) ||
          !(await hasPageAccess(pageGrantScope))) return;
      return reconcilePages(true, pageGrantScope);
    }
    return reconcilePages(wanted, scope);
  }).catch(async () => {
    // Even if the registration list is unreadable, remove each owned ID
    // independently. A missing ID must not prevent cleanup of the other.
    await Promise.allSettled([
      chrome.storage.local.set({ pageButtons: false, pageScope: "sites" }),
      chrome.storage.session.remove(pageGrantKeys),
      ...pageFilter.ids.map((id) => chrome.scripting.unregisterContentScripts({ ids: [id] })),
      removePageAccess(),
    ]);
    return { ok: false, enabled: false, scope: "sites" };
  });
  return pageChanges;
}

chrome.runtime.onStartup.addListener(() => { void changePages(); });
chrome.runtime.onInstalled.addListener(() => { void changePages(); });
chrome.permissions.onAdded.addListener(({ origins }) => {
  if (origins?.some((origin) => pageOrigins.includes(origin))) void changePages(undefined, undefined, origins);
});
chrome.permissions.onRemoved.addListener(({ origins }) => {
  if (origins?.length) void changePages();
});

// URL canonicalizes numeric IPv4 spellings and IPv6 literals before this
// check. These are address checks only; a hostname does not prove DNS routing.
function publicPageHost(hostname) {
  const host = hostname.replace(/\.$/, "");
  if (host.startsWith("[")) {
    const [prefix, subnet] = host.slice(1, -1).split(":").map((n) => parseInt(n || "0", 16));
    return prefix >= 0x2000 && prefix < 0x4000 && prefix !== 0x2002 &&
      !(prefix === 0x2001 && (subnet < 0x200 || subnet === 0xdb8)) &&
      !(prefix === 0x3fff && subnet < 0x1000);
  }
  if (/^\d+\.\d+\.\d+\.\d+$/.test(host)) {
    const [a, b, c] = host.split(".").map(Number);
    return !(a === 0 || a === 10 || a === 127 || a >= 224 ||
      (a === 100 && b >= 64 && b < 128) || (a === 169 && b === 254) ||
      (a === 172 && b >= 16 && b <= 31) ||
      (a === 192 && (b === 168 || (b === 0 && [0, 2].includes(c)) || (b === 88 && c === 99))) ||
      (a === 198 && (b === 18 || b === 19 || (b === 51 && c === 100))) ||
      (a === 203 && b === 0 && c === 113));
  }
  return host.includes(".") && host.split(".").every((label) => /^[a-z0-9_-]+$/.test(label)) &&
    !/\.(?:localhost|local|localdomain|internal|lan|home|onion|arpa)$/.test(host);
}

function publicPageLink(value) {
  const link = readLink(value);
  if (!link || value !== link.url || /[\\\s]/.test(value)) return;
  const parsed = new URL(value);
  if (!publicPageHost(parsed.hostname) || parsed.href.length > maxLinkLength) return;
  return { ...link, parsed };
}

function checkedPageSender(sender) {
  if (sender?.id !== chrome.runtime.id || sender.frameId !== 0 || sender.tab?.incognito !== false ||
      chrome.extension?.inIncognitoContext ||
      (sender.documentLifecycle !== undefined && sender.documentLifecycle !== "active")) return;
  const page = publicPageLink(sender.url);
  if (!page || (sender.origin !== undefined && sender.origin !== page.parsed.origin)) return;
  if (sender.tab.url !== undefined && publicPageLink(sender.tab.url)?.parsed.origin !== page.parsed.origin) return;
  return page.parsed.origin;
}

function checkedPageRequest(input, origin) {
  const link = publicPageLink(input.url);
  if (!link) return;
  if (input.type === "rill-file") {
    if (link.site || (input.kind !== "image" && input.kind !== "video")) return;
    // Decode only ASCII for the manifest check. Signed paths may contain
    // non-UTF-8 bytes and must reach the native host unchanged.
    if (/%(?![\da-f]{2})/i.test(link.parsed.pathname)) return;
    const path = link.parsed.pathname.replace(/%([0-7][\da-f])/gi, (_, hex) => String.fromCharCode(parseInt(hex, 16)));
    if (/\.(?:m3u8?|mpd|isml?|f4m|pls|xspf|asx|smil)(?:[;/#?&]|$)/i.test(path)) return;
    for (const [key, value] of link.parsed.searchParams) {
      if (/^(?:type|format|ext|mime)$/i.test(key) &&
          /^(?:hls|dash|m3u8?|mpd|application\/(?:dash\+xml|(?:x-|vnd\.apple\.)?mpegurl))$/i.test(value)) return;
    }
    // Rill verifies the response MIME type and chooses its own safe filename.
    return { action: "asset", kind: input.kind, url: link.url };
  }
  if (!["inspect", "media"].includes(input.action) || !pageScopes.sites.includes(origin + "/*") ||
      !link.site || link.parsed.protocol !== "https:") return;
  // X timelines have many posts. YouTube buttons refer to this tab's site.
  if (typeof RILL_STORE_BUILD === "undefined" && origin.endsWith("youtube.com")) {
    if (link.site !== "YouTube" || link.parsed.origin !== origin) return;
  } else if (link.site !== "X") return;
  const message = { action: input.action, url: link.url };
  if (input.action === "media") {
    const q = input.quality;
    if (typeof q !== "string" || (!["gif", "audio", "best"].includes(q) &&
        (!/^height:[1-9]\d{0,4}$/.test(q) || Number(q.slice(7)) > 16384))) return;
    message.quality = q;
  }
  return message;
}

async function pageAllowed(origin) {
  // A page may still have an old script after the user narrows or revokes
  // access. Recheck current grants on every click without queuing native I/O.
  const settled = pageChanges;
  await settled;
  const { enabled, scope } = await pagePreference();
  return enabled && (scope === "all" || pageScopes.sites.includes(origin + "/*")) &&
    await hasPageAccess(scope) && pageChanges === settled;
}

async function sendPageMedia(message, origin) {
  const allowed = () => pageAllowed(origin).catch(() => false);
  const accessError = { ok: false, error: "Open the Rill extension and enable Download buttons for this site." };
  if (!(await allowed())) return accessError;
  const inspect = message.action === "inspect";
  if (typeof RILL_STORE_BUILD === "undefined") message = await RillSession.attach(message);
  const result = inspect
    ? await chrome.runtime.sendNativeMessage("com.rill.downloads", message)
    : await deliverToRill(message, allowed);
  if (result?.ok !== true) {
    // Only fixed UI strings leave the worker. Native error text may contain
    // local details and must never be forwarded to the content script.
    if (result?.code === "access") return accessError;
    const reason = {
      setup: "Open Rill → Browser extension and enable browser integration.",
      blocked: "The browser blocked Rill. Check its extension settings.",
      update: "Update the Rill desktop app to match the extension.",
      unconfirmed: "Check Rill’s queue first. If the file is missing, open the extension and check its connection.",
    };
    if (typeof result?.code === "string" && Object.hasOwn(reason, result.code))
      return { ok: false, error: reason[result.code] };
    // Rill 0.7.0 returned a fixed sign-in message without a code.
    const code = inspect && result?.error === "The site requires sign-in or verification. Rill only downloads publicly accessible media."
      ? "media-signin" : result?.code;
    const error = RillMediaFailure(code);
    if (error) return { ok: false, code, error };
    return { ok: false, error: message.action === "asset"
      ? "Rill couldn’t verify this file. It may require sign-in or use a streaming format."
      : "Rill couldn’t open this video. Check that it’s public and media tools are available." };
  }
  if (!inspect) return { ok: true };
  const title = typeof result.title === "string" ? result.title.replace(/[\x00-\x1f\x7f-\x9f]/g, " ").trim().slice(0, 180) : "";
  const heights = Array.isArray(result.heights)
    ? [...new Set(result.heights.filter((h) => Number.isInteger(h) && h > 0 && h <= 16384))] : [];
  return { ok: true, title, heights };
}

let pageRequests = 0;
chrome.runtime.onMessage.addListener((message, sender, reply) => {
  if (sender?.id !== chrome.runtime.id) return;
  if (message?.type === "rill-pages" && sender.url === pagePopup) {
    const { enabled, scope } = message;
    if ((enabled !== undefined && typeof enabled !== "boolean") ||
        (scope !== undefined && !validPageScope(scope)) ||
        (sender.frameId !== undefined && sender.frameId !== 0) || sender.tab?.incognito ||
        chrome.extension?.inIncognitoContext) {
      reply({ ok: false, enabled: false, scope: "sites" });
      return;
    }
    changePages(enabled, scope).then(reply);
    return true;
  }
  // The YouTube button asks to turn on the opt-in sign-in. Only open the
  // extension's own consent window. The grant itself needs a click there.
  if (typeof RILL_STORE_BUILD === "undefined" && message?.type === "rill-session") {
    const origin = checkedPageSender(sender);
    if (!origin || !/^https:\/\/(?:www\.|m\.)?youtube\.com$/.test(origin) || !RillSession.available) {
      reply({ ok: false });
      return;
    }
    RillSession.enabled().then(async (enabled) => {
      if (!enabled) await showHandoff({ notice: "session" }, false);
      reply({ ok: true, enabled });
    }, () => reply({ ok: false }));
    return true;
  }
  if (message?.type !== "rill-media" && message?.type !== "rill-file") return;
  const origin = checkedPageSender(sender);
  const request = origin && checkedPageRequest(message, origin);
  if (!request) {
    reply({ ok: false, error: "Choose a public image, video or post." });
    return;
  }
  pageRequests++;
  sendPageMedia(request, origin).then(reply, () =>
    reply({ ok: false, error: "No confirmation from Rill. Check the app before trying again." }),
  ).finally(() => { pageRequests--; });
  return true;
});
