// Classic script loaded by worker.js. Register the listener as the worker starts.
const RillCapture = (() => {
  "use strict";

  const active = new Map();
  const sent = new Set();
  const timeout = Symbol("timeout");

  async function bounded(request, ms = 2_000) {
    let timer;
    try {
      return await Promise.race([
        request,
        new Promise((_, reject) => {
          timer = setTimeout(() => reject(timeout), ms);
        }),
      ]);
    } finally {
      clearTimeout(timer);
    }
  }

  async function badge(text) {
    try {
      await chrome.action.setBadgeText({ text });
    } catch {
      // A toolbar failure must never prevent recovery of a paused download.
    }
  }

  async function allowed(transfer, paused) {
    const { capture = true, captureMinMB = 0 } =
      await bounded(chrome.storage.local.get(["capture", "captureMinMB"]));
    if (capture !== true || ![0, 1, 10, 100, 1024].includes(captureMinMB)) return;
    const item = await current(transfer);
    if (!eligible(item, paused)) return;
    // With a size preference, leave indeterminate and small downloads in
    // Chrome. Check the latest data both before and after a browser pause.
    if (captureMinMB && !(Number.isSafeInteger(item.totalBytes)
        && item.totalBytes >= captureMinMB * 1024 * 1024)) return;
    return item;
  }

  // Serialize only the one-shot decision. Two simultaneous download events
  // must not both consume the user's request to leave one file in Chrome.
  let pending = Promise.resolve();
  function oneShot(checked) {
    const operation = pending.then(async () => {
      const previous = (await bounded(chrome.storage.session.get("keepNext"))).keepNext === true;
      if (checked === undefined && !previous) return false;
      const next = checked === true;
      if (next) await bounded(chrome.storage.session.set({ keepNext: true }));
      else await bounded(chrome.storage.session.remove("keepNext"));
      chrome.contextMenus.update("keep-next", { checked: next }, () => void chrome.runtime.lastError);
      void badge(next ? "1" : "");
      return previous;
    });
    pending = operation.catch(() => {});
    return operation;
  }

  function webAddress(value) {
    if (typeof value !== "string" || /[\x00-\x1f\x7f]/.test(value)) return false;
    // URL repairs malformed authorities and drops empty userinfo such as https://@host.
    const authority = /^https?:\/\/([^/?#]+)/i.exec(value)?.[1];
    if (!authority || /[@\\]/.test(authority)) return false;
    try {
      const url = new URL(value);
      return !!url.hostname && !url.username && !url.password;
    } catch {
      return false;
    }
  }

  function eligible(item, paused) {
    return (
      Number.isSafeInteger(item?.id) &&
      item.id >= 0 &&
      item.state === "in_progress" &&
      item.paused === paused &&
      !item.error &&
      !item.endTime &&
      !(item.totalBytes > 0 && item.bytesReceived >= item.totalBytes) &&
      item.incognito === false &&
      !item.byExtensionId &&
      !item.byExtensionName &&
      !(/^https:/i.test(item.url) && /^http:/i.test(item.finalUrl)) &&
      !/^chrome-extension:/i.test(item.referrer) &&
      (item.danger === "safe" || item.danger === "deepScannedSafe") &&
      (typeof RILL_STORE_BUILD === "undefined" ||
        ![item.url, item.finalUrl, item.referrer].some(excludedDownload)) &&
      webAddress(item.url) &&
      (!item.finalUrl || webAddress(item.finalUrl))
    );
  }

  // A user may resume and then pause again between two search snapshots.
  // Once Chrome has moved on, that second pause belongs to the user.
  chrome.downloads.onChanged.addListener(({ id, paused, state }) => {
    const transfer = active.get(id);
    if (transfer && (paused?.current === false || (state && state.current !== "in_progress"))) {
      transfer.takenBack = true;
    }
  });

  async function current(transfer) {
    const [item] = await bounded(chrome.downloads.search({ id: transfer.id }));
    if (!transfer.takenBack && item?.id === transfer.id && item.url === transfer.url) return item;
  }

  async function release(transfer) {
    try {
      const item = await current(transfer);
      if (item?.state !== "in_progress" || !item.paused || item.error || item.endTime) return false;
    } catch {
      // If lookup itself failed, still try to undo our pause by its unique ID.
      if (transfer.takenBack) return false;
    }
    try {
      await bounded(chrome.downloads.resume(transfer.id));
      return true;
    } catch {
      void badge("!");
      return false;
    }
  }

  async function pause(transfer) {
    const request = chrome.downloads.pause(transfer.id);
    try {
      await bounded(request);
    } catch (error) {
      if (error === timeout && !(await release(transfer))) {
        // The browser might apply the pause even after our deadline.
        request.then(
          () => release(transfer),
          () => {},
        );
      }
      throw error;
    }
  }

  chrome.downloads.onCreated.addListener(async (original) => {
    if (!eligible(original, false)) return;
    const { id } = original;
    if (active.has(id) || sent.has(id)) return;
    const transfer = { id, url: original.url, takenBack: false };
    active.set(id, transfer);
    let held = false;
    try {
      if (!(await allowed(transfer, false))) return;
      if (await oneShot()) return;
      await pause(transfer);
      held = true;

      const item = await allowed(transfer, true);
      if (!item) return;

      const url = item.finalUrl || item.url;
      const name = typeof item.filename === "string" ? item.filename.split(/[\\/]/).pop() : "";
      const size = Number.isSafeInteger(item.totalBytes) && item.totalBytes > 0 ? item.totalBytes : null;
      // A lost reply may still mean the queue write succeeded. Never automatically
      // resend it. Retain only recent IDs, never signed URLs or filenames.
      sent.add(id);
      if (sent.size > 256) sent.delete(sent.values().next().value);
      const reply = await bounded(
        chrome.runtime.sendNativeMessage("com.rill.downloads", {
          action: "capture",
          url,
          ...(url !== item.url ? { original: item.url } : {}),
          name,
          size,
        }),
        18_000,
      );
      if (reply?.ok === false && reply.keep === true) return;
      if (reply?.ok !== true) throw new Error("Capture was not acknowledged");

      const latest = await current(transfer);
      if (!eligible(latest, true) || (latest.finalUrl || latest.url) !== url) {
        throw new Error("Download changed during capture");
      }
      // cancel() can also resolve if the file just finished. Preserve Chrome's history.
      await bounded(chrome.downloads.cancel(id));
      held = false;
      void badge("");
    } catch {
      void badge("!");
    } finally {
      if (held && !transfer.takenBack) await release(transfer);
      active.delete(id);
    }
  });

  return { oneShot };
})();
