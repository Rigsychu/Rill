"use strict";

const byId = (id) => document.getElementById(id);
const address = byId("url");
const quality = byId("quality");
const capture = byId("capture");
const submit = byId("submit");
const presets = [4320, 2160, 1440, 1080, 720, 480, 360, 240, 144];
const icons = {
  open: "M5 12h14m-6-6 6 6-6 6",
  download: "M12 3v12m-5-5 5 5 5-5M4 15v4a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-4",
  copy: "M9 9h11v12H9zM15 6V3H4v12h2",
  done: "m4 12 5 5L20 6",
};

let tab = null;
let source = null;
let connection = "checking";
let hasMedia = false;
let hasQueue = false;
let hasControls = false;
let hasSourcePages = false;
let viewingQueue = false;
let inspection = null;
let blockedReason = "";
let sessionOffer = false;
let sending = false;
let sent = false;

async function native(message, timeout = 15000) {
  let timer;
  try {
    return await Promise.race([
      chrome.runtime.sendNativeMessage("com.rill.downloads", message),
      new Promise((resolve) => {
        timer = setTimeout(() => resolve(null), timeout);
      }),
    ]);
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
  }
}

function feedback(text = "", tone = "error") {
  byId("feedback").dataset.tone = tone;
  updateText("feedback", text);
}

// Don't make screen readers repeat an unchanged status on every keystroke.
function updateText(id, text) {
  const node = byId(id);
  if (node.textContent !== text) node.textContent = text;
}

function failure(reply, fallback) {
  const message = typeof reply?.error === "string" && reply.error.trim();
  feedback(message ? message.slice(0, 240) : fallback);
}

function showTitle(value) {
  const title = byId("title");
  title.textContent = title.title = value;
  title.hidden = !value;
}

let requestedQuality = "best";
function videoOptions(heights = presets) {
  // A missing resolution has an empty value to prevent accidental downloads.
  // Keep its cap if the user checks again before choosing another option.
  if (heights === presets) requestedQuality = "best";
  else if (quality.value) requestedQuality = quality.value;
  const prefix = heights === presets ? "Up to " : "";
  byId("video").replaceChildren(
    new Option("Best available", "best"),
    ...heights.map((h) => new Option(prefix + h + "p", "height:" + h)),
  );
  quality.querySelector('option[value=""]')?.remove();
  selectResolution(quality, requestedQuality, heights);
}

function copyOnly() {
  return connection === "offline" || (connection === "online" && !!source?.site && !hasMedia);
}

function render() {
  const site = source?.site;
  const fromTab = tab && source === tab;
  const offline = connection === "offline";
  const copy = copyOnly();
  const status = byId("connection");
  status.dataset.state = connection;
  byId("open-queue").hidden = connection !== "online" || !hasQueue;
  byId("queue-toggle").hidden = connection !== "online" || !hasControls;
  byId("queue-toggle").disabled = sending;
  if (connection !== "online" || viewingQueue) byId("activity").hidden = true;
  updateText("connection", { checking: "Connecting…", online: "Connected", offline: "Offline" }[connection]);
  byId("notice").hidden = !copy;
  updateText(
    "notice-text",
    offline
      ? "Can’t reach Rill. Enable browser integration in Rill’s Browser extension panel, then retry."
      : "Media tools are unavailable. Check Rill’s media setup or use a direct file link.",
  );
  byId("retry").disabled = sending;
  byId("source").textContent = fromTab ? site : site ? site + " link" : "Download link";
  byId("source").toggleAttribute("data-site", !!site);
  byId("switch").hidden = !tab;
  byId("switch").textContent = fromTab ? "Use a link" : "Use current tab";
  byId("switch").disabled = sending;
  byId("link-field").hidden = !!fromTab;
  address.readOnly = sending;
  byId("clear").hidden = !address.value || sending;
  byId("media").hidden = !site || copy;
  byId("inspect").disabled = !!inspection || sending || sent || connection !== "online";
  const blocked = !!blockedReason && !sent && !copy;
  byId("inspect-label").textContent = inspection ? "Checking…" : blocked ? "Retry check" : "Check qualities";
  byId("copy-media").hidden = !blocked || sending || !!inspection;
  byId("enable-session").hidden = typeof RILL_STORE_BUILD !== "undefined" ||
    !(blocked && sessionOffer && site === "YouTube") || sending || !!inspection;
  quality.disabled = sending;

  const action = sent ? "done" : copy ? "copy" : site ? "download" : "open";
  byId("action-icon").setAttribute("d", icons[action]);
  updateText(
    "action-label",
    sending
      ? copy
        ? "Copying…"
        : "Sending…"
      : {
          done: site ? "Added to queue" : "Sent to Rill",
          copy: "Copy link",
          download: blocked ? "Queue anyway" : "Download in Rill",
          open: "Open in Rill",
        }[action],
  );
  submit.disabled = sending || sent || connection === "checking" || (!source && !address.value.trim())
    || (!!site && !copy && !quality.value);
  submit.toggleAttribute("data-sent", sent);
  const video = quality.value !== "gif" && quality.value !== "audio";
  let hint;
  if (sent && site) hint = hasControls
    ? "Choose Downloads to check progress or see why a transfer failed."
    : "Check progress in Rill’s desktop queue.";
  else if (blocked) hint = "All formats are likely blocked for this link.";
  else if (copy) hint = offline
    ? "Paste the link into the desktop app."
    : "Install Rill’s optional media tools to save videos.";
  else if (!site) hint = "Choose the file name and folder in Rill.";
  else if (quality.value === "gif") hint = "For clips up to 2 minutes · Saves to your default folder.";
  else hint = (video ? "MP4 preferred · " : "") + "Saves to your default folder.";
  updateText("hint", hint);
}

function useSource(next) {
  source = next;
  inspection = null;
  blockedReason = "";
  sent = false;
  address.removeAttribute("aria-invalid");
  feedback();
  showTitle(source?.title || "");
  if (source?.site) videoOptions();
  render();
}

async function connect() {
  connection = "checking";
  render();
  const reply = await native({ action: "ping" }, 7000);
  if (reply?.ok && reply.appearance && !chrome.extension?.inIncognitoContext) {
    void chrome.runtime.sendMessage({ type: "rill-appearance", appearance: reply.appearance }).catch(() => {});
  }
  connection = reply?.ok === true ? "online" : "offline";
  hasMedia = reply?.media === true;
  hasQueue = reply?.queue === true;
  hasControls = hasQueue && reply?.controls === true && chrome.extension?.inIncognitoContext === false;
  hasSourcePages = connection === "online" && reply.source_pages === true;
  updateCapture();
  byId("connection").title = reply?.version ? "Rill " + reply.version : "";
  if (reply?.ok && reply.version) void checkLocalUpdate(reply.version);
  render();
  if (reply?.running) void observeQueue();
}

// The worker can wait for this popup and pending handoffs to finish. Keep
// the original button for a browser still running a pre-auto-update worker.
async function checkLocalUpdate(desktop) {
  if (!(await hasLocalUpdate(desktop))) return;
  try {
    const request = { type: "rill-local-update", desktop };
    const reply = await chrome.runtime.sendMessage(request);
    if (reply?.scheduled) {
      // The popup can stay open longer than the worker's idle lifetime.
      window.addEventListener("pagehide", () => {
        void chrome.runtime.sendMessage(request).catch(() => {});
      }, { once: true });
      return;
    }
  } catch { /* An older worker may have no listener. */ }
  byId("update").hidden = false;
}

byId("apply-update").addEventListener("click", event => {
  if (!event.isTrusted || byId("update").hidden || sending || inspection) return;
  chrome.runtime.reload();
});

// One timer and one generation for the two views. Ignore late reads after
// switching views, hiding the popup or changing a download.
let observation;
let generation = 0;
// Retry reads only. A manual refresh, a control or a view change invalidates
// the outstanding retry just like an in-flight native response.
function retryRead(attempt, readAgain) {
  if (attempt >= 2) return false;
  const current = generation;
  observation = setTimeout(() => {
    if (current === generation && !document.hidden) return readAgain(attempt + 1);
  }, 1000 * 2 ** attempt);
  return true;
}

async function observeQueue(attempt = 0) {
  clearTimeout(observation);
  if (!hasQueue || document.hidden || viewingQueue || connection !== "online") return;
  const read = ++generation;
  const reply = await native({ action: "overview" }, 4500);
  if (read !== generation || document.hidden || connection !== "online") return;
  if (reply?.ok !== true) {
    if (!retryRead(attempt, observeQueue)) byId("activity").hidden = true;
    return;
  }
  const state = reply?.activity;
  const active = state?.active;
  const show = Number.isSafeInteger(active) && active > 0 && connection === "online";
  byId("activity").hidden = !show;
  if (!show) return;
  const progress = byId("active-progress");
  const percent = Number.isInteger(state.percent) ? Math.min(100, Math.max(0, state.percent)) : null;
  if (percent === null) progress.removeAttribute("value");
  else progress.value = percent;
  const bytes = Math.max(0, Number(state.speed) || 0);
  const rate = bytes >= 1048576 ? (bytes / 1048576).toFixed(1) + " MB/s"
    : bytes >= 1024 ? Math.round(bytes / 1024) + " KB/s" : bytes + " B/s";
  updateText("active-count", active === 1 ? "1 active download" : active + " active downloads");
  updateText("active-rate", (percent === null ? "" : percent + "% · ") + rate);
  if (!document.hidden) observation = setTimeout(observeQueue, 2000);
}

// Only this extension page receives rows, directly from the local host.
// Nothing from this view goes to storage, the worker or a content script.
const queueStates = {
  queued: ["Queued", "Pause"],
  connecting: ["Connecting", "Pause"],
  downloading: ["Downloading", "Pause"],
  retrying: ["Retrying", "Pause"],
  verifying: ["Finishing", "Pause"],
  pausing: ["Pausing", null],
  paused: ["Paused", "Resume"],
  failed: ["Failed", "Retry"],
};
const rows = new Map();
const queueToggle = byId("queue-toggle");
const queueRefresh = byId("queue-refresh");
let changing = false;

function validRow(job) {
  const bytes = n => Number.isInteger(n) && n >= 0;
  return typeof job?.id === "string" &&
    /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/.test(job.id) &&
    typeof job.name === "string" && job.name.trim() && job.name.length <= 180 &&
    !/[\\/:*?"<>|\x00-\x1f\x7f-\x9f\u2028-\u202e\u2060-\u206f]/.test(job.name) &&
    typeof job.status === "string" && Object.hasOwn(queueStates, job.status) &&
    bytes(job.done) && (job.total === null || bytes(job.total)) && bytes(job.speed);
}

function sizeLabel(bytes) {
  const units = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
  let i = 0;
  while (bytes >= 1024 && i < units.length - 1) {
    bytes /= 1024;
    i++;
  }
  return Number(bytes.toFixed(i && bytes < 100 ? 1 : 0)) + " " + units[i];
}

function queueNote(text, error = false) {
  byId("queue-note").dataset.tone = error ? "error" : "info";
  updateText("queue-note", text);
}

function newRow(id) {
  const item = byId("queue-row").content.firstElementChild.cloneNode(true);
  const row = {
    item,
    name: item.querySelector(".queue-name"),
    button: item.querySelector("button"),
    progress: item.querySelector("progress"),
    state: item.querySelector(".queue-state"),
    stats: item.querySelector(".queue-stats"),
    reason: item.querySelector(".queue-reason"),
  };
  row.button.addEventListener("click", event => {
    if (event.isTrusted && rows.get(id) === row) void controlDownload(id, row);
  });
  rows.set(id, row);
  byId("queue-list").append(item);
  return row;
}

function displayRows(items, more = false) {
  // Keep focus, scroll position and button identity across progress updates.
  const ids = new Set(items.map(job => job.id));
  for (const [id, row] of rows) {
    if (ids.has(id)) continue;
    row.item.remove();
    rows.delete(id);
  }
  const list = byId("queue-list");
  let index = 0;
  for (const job of items) {
    const row = rows.get(job.id) || newRow(job.id);
    // The desktop puts active transfers first. Move only out-of-order
    // rows, since reinserting a focused control makes Chrome blur it.
    const current = list.children[index++];
    if (current !== row.item) {
      const focused = document.activeElement === row.button;
      list.insertBefore(row.item, current);
      if (focused) row.button.focus({ preventScroll: true });
    }
    const [status, action] = queueStates[job.status];
    row.item.dataset.state = job.status;
    row.name.textContent = row.name.title = job.name;
    row.state.textContent = status;
    const reason = job.status === "failed" ? RillMediaFailure(job.reason) : "";
    row.reason.textContent = reason;
    row.reason.hidden = !reason;
    row.operation = action?.toLowerCase();
    row.button.textContent = action || "Wait…";
    row.button.disabled = !action;
    row.button.setAttribute("aria-label", (action || status) + " " + job.name);
    row.progress.setAttribute("aria-label", "Progress for " + job.name);
    const stats = [];
    if (job.total) {
      const percent = Math.min(100, Math.floor(100 * job.done / job.total));
      row.progress.value = percent;
      stats.push(percent + "%", sizeLabel(job.done) + " of " + sizeLabel(job.total));
    } else {
      row.progress.removeAttribute("value");
      stats.push(sizeLabel(job.done));
    }
    if (job.speed) stats.push(sizeLabel(job.speed) + "/s");
    row.stats.textContent = stats.join(" · ");
  }
  byId("queue-more").hidden = !more;
}

async function readDownloads(warning = "", attempt = 0) {
  if (!viewingQueue || document.hidden) return;
  clearTimeout(observation);
  const read = ++generation;
  queueRefresh.disabled = true;
  const reply = await native({ action: "queue" }, 4500);
  if (read !== generation || document.hidden) return;
  queueRefresh.disabled = changing = false;
  if (!reply || reply.ok === false) {
    // Show the last good rows, but don't act on stale job states. A valid
    // response will restore each button from the current desktop state.
    for (const row of rows.values()) {
      row.button.disabled = true;
      row.operation = undefined;
    }
    const retrying = retryRead(attempt, next => readDownloads(warning, next));
    const detail = rows.size ? "Showing the last update." : "Couldn’t read downloads.";
    queueNote([warning, detail, retrying ? "Retrying…" : "Try Refresh."].filter(Boolean).join(" "), true);
    if (!retrying) byId("queue-more").hidden = false;
    return;
  }
  const view = reply?.queue;
  if (reply?.ok === true && view === null) {
    displayRows([], true);
    queueNote("Rill is closed. Open it to manage downloads.");
    return;
  }
  if (reply?.ok !== true || !Array.isArray(view?.items) || view.items.length > 24 ||
      !view.items.every(validRow) || new Set(view.items.map(job => job.id)).size !== view.items.length ||
      typeof view.more !== "boolean") {
    displayRows([], true);
    queueNote(warning || "Couldn’t read downloads. Try Refresh.", true);
    return;
  }
  displayRows(view.items, view.more);
  queueNote(warning || (view.items.length ? "" : "No active, paused or failed downloads."), !!warning);
  if (view.items.some(job => !["paused", "failed"].includes(job.status))) {
    observation = setTimeout(readDownloads, 2000);
  }
}

async function controlDownload(id, row) {
  if (!viewingQueue || document.hidden || changing || !row.operation) return;
  clearTimeout(observation);
  const request = ++generation;
  const focused = document.activeElement === row.button;
  changing = queueRefresh.disabled = true;
  for (const entry of rows.values()) entry.button.disabled = true;
  row.button.textContent = "Wait…";
  queueNote("");
  const reply = await native({ action: "control", id, operation: row.operation });
  if (request !== generation || document.hidden) return;
  // Never replay an unconfirmed command. Read the actual state, even when
  // the target finished, changed or was removed while this view was open.
  await readDownloads(reply?.ok !== true || typeof reply.changed !== "boolean"
    ? "Rill didn’t confirm the change. Check the desktop queue."
    : reply.changed ? "" : "This download already changed in Rill.");
  if (focused && viewingQueue && document.activeElement === document.body) {
    (rows.get(id) === row && !row.button.disabled ? row.button : queueToggle).focus();
  }
}

function showDownloads(open) {
  clearTimeout(observation);
  generation++;
  viewingQueue = open;
  changing = false;
  queueToggle.setAttribute("aria-expanded", String(open));
  updateText("queue-label", open ? "Back" : "Downloads");
  updateText("desktop-label", open ? "Desktop" : "Open queue");
  byId("compose").hidden = byId("preferences").hidden = open;
  byId("queue").hidden = !open;
  byId("activity").hidden = true;
  displayRows([]);
  queueNote(open ? "Reading downloads…" : "");
  if (open) void readDownloads();
  else if (!document.hidden) void observeQueue();
}

queueToggle.addEventListener("click", event => {
  if (event.isTrusted && hasControls && !queueToggle.hidden && !queueToggle.disabled && !document.hidden) {
    showDownloads(!viewingQueue);
  }
});
queueRefresh.addEventListener("click", event => {
  if (event.isTrusted && !queueRefresh.disabled) void readDownloads();
});
document.addEventListener("visibilitychange", () => {
  if (document.hidden) showDownloads(false);
  else void observeQueue();
});

async function openDesktopQueue(event) {
  const button = event.currentTarget;
  if (!event.isTrusted || !hasQueue || button.hidden || button.disabled || document.hidden) return;
  byId("open-queue").disabled = byId("queue-more").disabled = true;
  const reply = await native({ action: "show" }, 7000);
  byId("open-queue").disabled = byId("queue-more").disabled = false;
  if (reply?.ok !== true) {
    const message = "Couldn’t open the queue. Open Rill from the Start menu.";
    if (viewingQueue) queueNote(message, true);
    else feedback(message);
  }
}
byId("open-queue").addEventListener("click", openDesktopQueue);
byId("queue-more").addEventListener("click", openDesktopQueue);

async function inspect() {
  if (byId("inspect").disabled || !source?.site || copyOnly()) return;
  const focused = document.activeElement === byId("inspect");
  const request = { action: "inspect", url: source.url };
  inspection = request;
  feedback();
  render();
  const reply = await native(typeof RILL_STORE_BUILD === "undefined" ? await RillSession.attach(request) : request, 60000);
  // The user can edit the link or start a download while this is in flight.
  if (inspection !== request) return;
  inspection = null;
  blockedReason = "";
  if (reply?.ok !== true) {
    // Older native hosts returned this one fixed sign-in message with no code.
    const code = reply?.error === "The site requires sign-in or verification. Rill only downloads publicly accessible media."
      ? "media-signin" : reply?.code;
    const reason = RillMediaFailure(code);
    if (code === "media-verification" || code === "media-signin") blockedReason = reason;
    feedback(reason || "Couldn’t check qualities. Check your connection to Rill and try again.");
  } else {
    if (typeof reply.title === "string" && reply.title.trim()) showTitle(reply.title.trim());
    const heights = Array.isArray(reply.heights)
      ? [...new Set(reply.heights)]
          .filter((h) => Number.isInteger(h) && h > 0 && h <= 16384)
          .sort((a, b) => b - a)
      : [];
    const previous = quality.value;
    videoOptions(heights);
    if (!heights.length) {
      feedback("No video resolutions found. Try Best available or Audio only.");
    } else if (!quality.value || previous !== quality.value) {
      feedback("That quality isn’t available. Review the new selection.", "info");
    } else {
      feedback(heights.length === 1 ? "1 resolution found." : heights.length + " resolutions found.", "info");
    }
  }
  render();
  if (focused && document.activeElement === document.body) quality.focus();
}

async function copyLink(url) {
  try {
    await navigator.clipboard.writeText(url);
    if (source?.url !== url) return;
    feedback("Link copied.", "success");
  } catch {
    if (source?.url !== url) return;
    address.value = url;
    useSource(readLink(url));
    address.focus();
    address.select();
    feedback("Copy the selected link with Ctrl+C or ⌘C.", "info");
  }
}

async function send(event) {
  event.preventDefault();
  if (submit.disabled) return;
  if (!source) {
    address.setAttribute("aria-invalid", "true");
    if (typeof RILL_STORE_BUILD !== "undefined" && excludedDownload(address.value.trim())) {
      feedback("This site is unsupported in the Chrome Web Store edition.");
      address.focus();
      return;
    }
    feedback(
      address.value.trim().length > maxLinkLength
        ? "This link is too long for Rill."
        : "Enter an HTTP or HTTPS link without a username or password.",
    );
    address.focus();
    return;
  }
  inspection = null;
  sending = true;
  feedback();
  render();
  const { url, site } = source;
  if (copyOnly()) {
    await copyLink(url);
  } else {
    const media = { action: "media", url, quality: quality.value };
    const reply = site
      ? await deliverToRill(typeof RILL_STORE_BUILD === "undefined" ? await RillSession.attach(media) : media)
      : await native({ action: "add", url });
    if (reply?.ok === true) {
      sent = true;
      if (site) void observeQueue();
    } else if (!reply) {
      connection = "offline";
      byId("connection").title = "";
      feedback("No confirmation from Rill. Check the app before trying again.");
    } else {
      failure(reply, "Rill couldn’t accept this link. Check the address and try again.");
    }
  }
  sending = false;
  render();
}

async function loadTab() {
  try {
    const [active] = await chrome.tabs.query({ active: true, currentWindow: true });
    const link = readLink(active?.url);
    if (link?.site)
      tab = { ...link, title: active.title?.trim() ||
        (typeof RILL_STORE_BUILD !== "undefined" || link.site === "X" ? "X post" : "YouTube video") };
  } catch {
    // Restricted tabs still support pasting a link.
  }
  if (tab && !address.value && !sending) useSource(tab);
  else {
    render();
    if (document.activeElement === document.body) address.focus();
  }
}

const captureSize = byId("capture-size");
const remember = byId("rememberSourcePages");
const sourceHint = byId("source-pages-hint").textContent;
let savedMinimum = "0";
let savedRemember = false;
function updateCapture() {
  captureSize.hidden = !capture.checked;
  captureSize.disabled = capture.disabled || !capture.checked;
  byId("capture-hint").hidden = capture.checked;
  // Let an opted-in user revoke the preference even if Rill is unavailable.
  const row = byId("source-pages");
  row.hidden = !capture.checked || chrome.extension?.inIncognitoContext !== false || (!hasSourcePages && !savedRemember);
  remember.disabled = capture.disabled || row.hidden;
  updateText("source-pages-hint", hasSourcePages ? sourceHint : "Connect a supported version of Rill to remember pages.");
}

async function loadCapture() {
  try {
    const { capture: enabled = true, captureMinMB = 0, rememberSourcePages } =
      await chrome.storage.local.get(["capture", "captureMinMB", "rememberSourcePages"]);
    captureSize.value = String(captureMinMB);
    if (captureSize.selectedIndex < 0) captureSize.value = "0";
    savedMinimum = captureSize.value;
    savedRemember = rememberSourcePages === true && chrome.extension?.inIncognitoContext === false;
    remember.checked = savedRemember;
    capture.checked = enabled === true;
    capture.disabled = false;
  } catch {
    capture.checked = false;
    byId("setting-error").textContent = "Couldn’t read your download preference. Reopen the popup to retry.";
  } finally {
    updateCapture();
  }
}

async function saveCapture(event) {
  const control = event.currentTarget;
  if (control === remember && (!event.isTrusted || remember.disabled)) {
    remember.checked = savedRemember;
    return;
  }
  const focused = document.activeElement === control;
  capture.disabled = true;
  updateCapture();
  byId("setting-error").textContent = "";
  try {
    // Changing another preference must never opt someone in from a stale popup.
    if (control === remember) {
      const checked = remember.checked;
      await chrome.storage.local.set({ rememberSourcePages: checked });
      savedRemember = checked;
    } else {
      await chrome.storage.local.set({ capture: capture.checked, captureMinMB: Number(captureSize.value) });
      savedMinimum = captureSize.value;
    }
  } catch {
    if (control === capture) capture.checked = !capture.checked;
    captureSize.value = savedMinimum;
    byId("setting-error").textContent = "Couldn’t save your preference. Try again.";
  } finally {
    capture.disabled = false;
    remember.checked = savedRemember;
    updateCapture();
    if (focused && document.activeElement === document.body) (control.disabled ? capture : control).focus();
  }
}
capture.addEventListener("change", saveCapture);
captureSize.addEventListener("change", saveCapture);
remember.addEventListener("change", saveCapture);

address.addEventListener("input", () => useSource(readLink(address.value)));
byId("clear").addEventListener("click", () => {
  address.value = "";
  useSource(null);
  address.focus();
});
byId("switch").addEventListener("click", () => {
  if (source === tab) {
    useSource(readLink(address.value));
    address.focus();
    address.select();
  } else {
    useSource(tab);
  }
});
quality.addEventListener("change", () => {
  sent = false;
  feedback(blockedReason);
  render();
});
byId("retry").addEventListener("click", connect);
byId("inspect").addEventListener("click", inspect);
byId("copy-media").addEventListener("click", event => {
  if (event.isTrusted && !byId("copy-media").hidden && source?.site) void copyLink(source.url);
});
byId("download").addEventListener("submit", send);

// Reading YouTube cookies needs its own switch and its own Chrome prompt.
// The stored preference alone grants nothing without the browser permission.
if (typeof RILL_STORE_BUILD === "undefined" && RillSession.available && byId("youtubeSession")) {
const sessionToggle = byId("youtubeSession");
async function loadSession() {
  byId("session-row").hidden = byId("session-hint").hidden = false;
  byId("media-note").textContent = "Public media. Rill uses your browser sign-in only for YouTube, and only if you turn it on below.";
  sessionToggle.checked = await RillSession.enabled();
  sessionToggle.disabled = false;
}
sessionToggle.addEventListener("change", async (event) => {
  const on = sessionToggle.checked;
  if (!event.isTrusted || sessionToggle.disabled || !RillSession.available) {
    sessionToggle.checked = !on;
    return;
  }
  sessionToggle.disabled = true;
  byId("setting-error").textContent = "";
  try {
    if (on) {
      if (!(await RillSession.turnOn()))
        byId("setting-error").textContent = "Chrome didn’t grant access to your YouTube sign-in. Nothing was changed.";
    } else {
      await chrome.storage.local.set({ youtubeSession: false });
      await chrome.permissions.remove({ permissions: ["cookies"] }).catch(() => {});
      // Also delete the copy Rill saved on this computer.
      const reply = await native({ action: "forget" }, 7000);
      if (reply?.ok !== true)
        byId("setting-error").textContent = "Turned off. Rill couldn’t confirm it deleted its saved copy. Open Rill and try again.";
    }
  } catch {
    byId("setting-error").textContent = "Couldn’t save your preference. Try again.";
  } finally {
    sessionToggle.checked = await RillSession.enabled();
    sessionOffer = !sessionToggle.checked;
    sessionToggle.disabled = false;
    render();
  }
});
// One click from a blocked check: Chrome's prompt, then the check again.
const offer = byId("enable-session");
offer.textContent = RillSession.label;
offer.addEventListener("click", async (event) => {
  if (!event.isTrusted || offer.hidden || offer.disabled || sessionToggle.disabled) return;
  offer.disabled = sessionToggle.disabled = true;
  const on = await RillSession.turnOn().catch(() => false);
  sessionToggle.checked = on;
  sessionOffer = !on;
  offer.disabled = sessionToggle.disabled = false;
  if (on) {
    blockedReason = "";
    render();
    void inspect();
  } else {
    feedback("Chrome didn’t grant access to your YouTube sign-in. Nothing was changed.");
    render();
  }
});
void loadSession().then(() => {
  sessionOffer = !sessionToggle.checked;
  render();
});
}

void loadCapture();
// The toolbar holds a fixed message only. Never store the file or its link.
if (chrome.extension?.inIncognitoContext === false && chrome.action?.getTitle) {
  void chrome.action.getTitle({}).then(title => {
    if (title !== slowCaptureNotice) return;
    updateText("capture-status", slowCaptureNotice);
    byId("capture-status").hidden = false;
  }).catch(() => {});
}
void loadTab();
void connect();

const pages = byId("pageButtons");
const pageScope = byId("pageScope");
const siteButton = byId("scope-sites");
const allButton = byId("scope-all");
const pageSites = chrome.runtime.getManifest().optional_host_permissions.filter((origin) =>
  /^https:\/\/(?:www\.)?(?:x|twitter)\.com\/\*$/.test(origin) ||
    (typeof RILL_STORE_BUILD === "undefined" && /^https:\/\/(?:www\.|m\.)?youtube\.com\/\*$/.test(origin)),
);
const siteNames = typeof RILL_STORE_BUILD === "undefined" ? "YouTube and X" : "X and Twitter";
const allSites = ["https://*/*", "http://*/*"];
let pageState;
let selectedScope = "sites";

function displayScope(scope) {
  selectedScope = scope;
  siteButton.setAttribute("aria-pressed", String(scope === "sites"));
  allButton.setAttribute("aria-pressed", String(scope === "all"));
}

async function showPageButtons(scope) {
  const [active] = await chrome.tabs.query({ active: true, currentWindow: true });
  if (!Number.isInteger(active?.id) || active.id < 0 || active.incognito || !active.url) return;
  const url = new URL(active.url);
  if (!["http:", "https:"].includes(url.protocol) || url.username || url.password) return;
  if (typeof RILL_STORE_BUILD !== "undefined" && excludedDownload(active.url)) return;
  const named = pageSites.includes(url.origin + "/*");
  if (!named && scope !== "all") return;
  await chrome.scripting.executeScript({
    target: { tabId: active.id },
    files: named ? ["appearance.js", "page-media.js", "hover.js"] : ["appearance.js", "hover.js"],
  });
}

async function pageSetting(event) {
  const control = event?.currentTarget;
  if (control?.disabled) return;
  const error = byId("setting-error");
  if (control) error.textContent = "";
  const choosing = control === siteButton || control === allButton;
  const scope = choosing ? (control === allButton ? "all" : "sites") : selectedScope;
  // Preselection alone never grants access. A native menu's change event can
  // outlive Chrome's user activation. Both scopes have their own click instead.
  if (choosing && !pages.checked) {
    displayScope(scope);
    return;
  }
  if (choosing && scope === pageState?.scope && pageState.enabled) return;
  const focused = control && document.activeElement === control;
  const enabled = pages.checked;
  const narrow = control && enabled && pageState?.enabled && pageState.scope === "all" && scope === "sites";
  let permissionChanged = false;
  pages.disabled = siteButton.disabled = allButton.disabled = true;
  try {
    const message = { type: "rill-pages" };
    if (control) Object.assign(message, { enabled, scope });
    if (control && enabled) {
      // Chromium revokes contained host grants along with a wildcard. Remove
      // it first so the subsequent named-site grant will survive.
      if (narrow) {
        const required = chrome.runtime.getManifest().host_permissions || [];
        const origins = allSites.filter((origin) => !required.includes(origin));
        if (origins.length) {
          if (!(await chrome.permissions.remove({ origins }))) throw new Error();
          permissionChanged = true;
        }
      }
      // The marker is a fallback if the prompt closes this popup. Wait for
      // its write before cleanup, but a live popup can commit a grant without it.
      const [, grant] = await Promise.allSettled([
        chrome.storage.session.set({ pageGrantUntil: Date.now() + 120_000, pageGrantScope: scope }),
        chrome.permissions.request({ origins: scope === "all" ? allSites : pageSites }),
      ]);
      if (grant.status === "rejected") {
        error.textContent = scope === "all"
          ? "Chrome couldn’t request access. Click All websites again or check Site access under Manage extension."
          : "Chrome couldn’t request access. Check Site access under Manage extension.";
        return;
      }
      if (!grant.value) {
        error.textContent = scope === "all" && pageState?.enabled && pageState.scope === "sites"
          ? `Access wasn’t granted. Download buttons are still on ${siteNames}.`
          : "Site access wasn’t granted. Choose Allow when Chrome asks.";
        return;
      }
    }
    const result = await chrome.runtime.sendMessage(message);
    // A worker error can still include a confirmed fallback after revocation.
    if (typeof result?.enabled !== "boolean") throw new Error();
    pageState = { enabled: result.enabled, scope: result.scope === "all" ? "all" : "sites" };
    permissionChanged = false;
    if (!result.ok) {
      error.textContent = pageState.enabled && pageState.scope === "sites" && scope === "all"
        ? `Chrome kept access on ${siteNames}. Click All websites and choose Allow.`
        : "Rill couldn’t save site access. Reload Rill at chrome://extensions and try again.";
      return;
    }
    if (control && enabled && pageState.enabled) {
      await showPageButtons(pageState.scope).catch(() => {
        error.textContent = "Refresh this page to show download buttons.";
      });
    }
  } catch {
    error.textContent = "Couldn’t connect to Rill’s extension service. Reload Rill at chrome://extensions.";
  } finally {
    if (control) await chrome.storage.session.remove(["pageGrantUntil", "pageGrantScope"]).catch(() => {});
    if (permissionChanged) {
      const latest = await chrome.runtime.sendMessage({ type: "rill-pages" }).catch(() => null);
      pageState = { enabled: latest?.enabled === true, scope: latest?.scope === "all" && latest.enabled ? "all" : "sites" };
      if (!pageState.enabled) error.textContent = `All websites access removed. Turn on Download buttons to allow ${siteNames}.`;
    }
    if (pageState) {
      pages.checked = pageState.enabled;
      displayScope(pageState.scope);
      pages.disabled = siteButton.disabled = allButton.disabled = false;
      if (focused && document.activeElement === document.body) control.focus();
    }
  }
}
if (chrome.extension?.inIncognitoContext) {
  byId("pages-hint").textContent = "Unavailable in private windows";
  pageScope.hidden = true;
} else {
  pages.addEventListener("change", pageSetting);
  siteButton.addEventListener("click", pageSetting);
  allButton.addEventListener("click", pageSetting);
  void pageSetting();
}
