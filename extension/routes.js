"use strict";
const maxLinkLength = 16 * 1024;

// Only the matching desktop package may supply a newer unpacked extension.
// Never use an address or code supplied by the host or a web page.
async function hasLocalUpdate(desktop) {
  if (typeof RILL_STORE_BUILD !== "undefined" || chrome.extension?.inIncognitoContext) return false;
  const current = chrome.runtime.getManifest();
  if (!current.key || current.update_url || current.version === desktop) return false;
  const valid = v => typeof v === "string" && /^(?:0|[1-9]\d{0,4})(?:\.(?:0|[1-9]\d{0,4})){1,3}$/.test(v) &&
    v.split(".").every(n => Number(n) <= 65535);
  if (!valid(desktop) || !valid(current.version)) return false;
  const previous = current.version.split(".").map(Number);
  const change = desktop.split(".").map((v, i) => Number(v) - (previous[i] || 0)).find(n => n);
  if (!(change > 0)) return false;
  try {
    const file = await fetch(chrome.runtime.getURL("manifest.json"), { cache: "no-store" });
    if (!file.ok) return false;
    const installed = await file.json();
    return installed.version === desktop && installed.key === current.key &&
      installed.name === current.name && !installed.update_url && installed.manifest_version === 3;
  } catch { return false; }
}

const slowCaptureNotice = "Rill couldn’t check a file in time. Chrome resumed the download.";
// The Web Store build removes the bundled YouTube routes at build time. The
// remaining exclusions also cover manually pasted links and CDN media.
function excludedDownload(value) {
  if (typeof RILL_STORE_BUILD === "undefined" || !value) return false;
  try {
    const url = new URL(value);
    return /(^|\.)(?:youtube\.com|youtube-nocookie\.com|youtu\.be|googlevideo\.com|ytimg\.com|youtubeeducation\.com)\.?$/i.test(url.hostname);
  } catch {
    return false;
  }
}

// Mirror the individual page routes and ID rules in src/quality.rs.
function mediaSite(url, authority) {
  if (url.port || /[^\x00-\x7f]|%/.test(authority)) return null;
  const host = url.hostname;
  const path = url.pathname.replace(/\/$/, "");
  if (typeof RILL_STORE_BUILD === "undefined") {
    const videoId = (id) => id && /^[\w-]{11}$/.test(id) && id !== "videoseries" && id !== "live_stream";
    if (/^(?:(?:www|m|music)\.)?youtube\.com$/.test(host)) {
      if (path === "/watch") {
        const ids = url.searchParams.getAll("v");
        if (ids.length === 1 && videoId(ids[0])) return "YouTube";
      }
      if (videoId(/^\/(?:shorts|live|embed)\/([^/]+)$/.exec(path)?.[1])) return "YouTube";
    }
    if (/^(?:www\.)?youtu\.be$/.test(host) && videoId(path.slice(1))) return "YouTube";
    if (/^(?:www\.)?youtube-nocookie\.com$/.test(host) && videoId(/^\/embed\/([^/]+)$/.exec(path)?.[1]))
      return "YouTube";
  }
  if (/^(?:(?:www|m|mobile)\.)?(?:x|twitter)\.com$/.test(host)) {
    const post = /^\/(?:(?:\w+|i\/web)\/status|statuses)\/(\d+)(?:\/(?:video|photo)\/(\d+))?$/.exec(path);
    const positiveId = (id) => {
      const n = BigInt(id);
      return n > 0n && n < 2n ** 64n;
    };
    if (post && positiveId(post[1]) && (!post[2] || positiveId(post[2]))) return "X";
  }
  return null;
}

function readLink(value) {
  if (typeof value !== "string") return null;
  const url = value.trim();
  if (url.length > maxLinkLength || excludedDownload(url)) return null;
  const authority = /^https?:\/\/([^/?#]+)/i.exec(url)?.[1];
  // Reject empty hosts and credentials before URL() can silently repair them.
  if (!authority || /[@\\]/.test(authority) || /[\x00-\x1f\x7f-\x9f]/.test(url)) return null;
  try {
    const parsed = new URL(url);
    // Keep the original query intact, including repeated keys and signed escapes.
    return { url, site: url.includes("\\") ? null : mediaSite(parsed, authority) };
  } catch {
    return null;
  }
}

function selectResolution(select, pick, heights) {
  select.value = pick;
  if (select.value || !pick.startsWith("height:")) return;
  const cap = Number(pick.slice(7));
  const lower = heights.find((h) => h <= cap);
  if (lower) {
    select.value = "height:" + lower;
  } else {
    const missing = new Option("Choose a quality · no match up to " + cap + "p", "");
    missing.disabled = true;
    select.prepend(missing);
    select.value = "";
  }
}
