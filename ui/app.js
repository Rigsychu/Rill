(() => {
  "use strict";
  const $ = (id) => document.getElementById(id);
  const $$ = (selector) => [...document.querySelectorAll(selector)];
  const platform = window.rillPlatform || "windows";
  const appName = window.rillPreview ? "Rill Labs" : "Rill";
  const quitLabel = "Quit " + appName;
  const mac = platform === "macos", windows = platform === "windows";
  const system = windows ? "Windows" : mac ? "macOS" : "Linux";
  const manager = windows ? "Explorer" : mac ? "Finder" : "your file manager";
  const shortcut = key => mac && key !== "Ctrl Space"
    ? key.replace("Ctrl", "⌘").replace("Alt", "⌥").replace("Delete", "⌫")
    : key;
  let trayAvailable = true;
  const esc = (v) =>
    String(v ?? "").replace(
      /[&<>"']/g,
      (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c],
    );
  const label = (name, text, size = 16) => ico(name, size) + esc(text);
  const hot = (name, key) => esc(name) + `<kbd>${esc(shortcut(key))}</kbd>`;
  const visible = (id, on) => {
    $(id).hidden = !on;
  };
  const text = (node, str) => {
    const s = String(str ?? "");
    if (node.textContent !== s) node.textContent = s;
  };
  const editable = (el) => el.isContentEditable || el.matches("input:not([type=checkbox]),textarea,select");
  const current = () => data.jobs.filter((j) => selected.has(j.id));
  const one = (id) => byId.get(id);
  const active = (j) => ["connecting", "downloading", "retrying", "verifying", "pausing"].includes(j.status);
  const pausable = (j) => (active(j) && j.status !== "pausing") || ["queued", "scheduled"].includes(j.status);
  const resumable = (j) => ["paused", "pausing", "failed", "scheduled"].includes(j.status);
  const playable = (j) =>
    j.status === "completed" && !j.torrent?.multi && /\.(mp4|m4v|webm|m4a|mp3|wav|ogg|opus)$/i.test(j.name);
  const canDragMedia = (j) =>
    windows && j?.status === "completed" && !j.torrent?.multi &&
    (j.category === "video" || j.category === "images");
  function mediaDragSource(element, job, suffix = "") {
    const enabled = canDragMedia(job);
    if (element.draggable !== enabled) element.draggable = enabled;
    const title = job.name + (enabled ? " · Drag to attach this file to another app" : "") + suffix;
    if (element.title !== title) element.title = title;
  }
  const instantPlayable = (j) => j.status === "downloading" && j.resumable && j.total > 0 &&
    j.done > 0 && !j.torrent?.multi && !j.quality && !j.media && !j.zip && !j.expected &&
    /\.(mp4|m4v|webm)$/i.test(j.name);
  // A finished download that is itself a .torrent file can be handed back to Rill.
  const torrentFile = (j) => j.status === "completed" && !j.torrent && /\.torrent$/i.test(j.name);
  const canRenew = (j) => !j.torrent && !j.quality && !j.zip && !j.fusion && j.done > 0
    && j.total > j.done && ["paused", "failed"].includes(j.status);
  const renewTitle = (j) => j.source_page ? "Get a fresh link" : "Refresh download link";
  const canLimit = (j) => !["completed", "verifying"].includes(j.status);
  const hasMagnet = (raw) => /^\s*magnet:/im.test(raw);
  const source = (j) => (j.torrent || hasMagnet(j.url) ? "BitTorrent" : fmt.host(j.url));
  const plural = (n, name) => n + " " + name + (n === 1 ? "" : "s");
  // File imports use an internal hash-only identifier. A private tracker link
  // can also contain an account-specific key. Never offer either for sharing.
  const linksOf = (jobs) =>
    jobs.filter((j) => !j.torrent || (!j.torrent.from_file && !j.torrent.private && hasMagnet(j.url))).map((j) => j.url);
  const torrentPhases = new Map([
    ["Waiting for peers", "Finding peers"],
    ["Looking for torrent details", "Getting info"],
    ["Trying public trackers", "More trackers"],
    ["Checking saved pieces", "Checking files"],
  ]);
  const t = {
    connecting: "Connecting",
    downloading: "Downloading",
    queued: "Queued",
    scheduled: "Scheduled",
    failed: "Failed",
    completed: "Completed",
    paused: "Paused",
    pausing: "Pausing",
    retrying: "Retrying",
  };
  const views = {
    all: "All downloads",
    active: "Downloading",
    queued: "Queued",
    scheduled: "Scheduled",
    paused: "Paused",
    completed: "Completed",
    failed: "Failed",
  };
  const categories = {
    video: "Videos",
    audio: "Audio",
    images: "Images",
    documents: "Documents",
    archives: "Archives",
    programs: "Programs",
    other: "Other",
  };
  const sorts = {
    queue: "Queue order",
    added: "Date added",
    name: "Name",
    size: "Size",
    progress: "Progress",
    speed: "Speed",
    status: "Status",
  };
  const filter = { view: "all", category: "all", search: "", sort: "queue", desc: false };
  const overview = RillOverview({ $, text, visible, label, source, active, playable, torrentFile, canRenew, renewTitle, labels: t });
  const { graph } = overview;
  let inspected = null, pinned = false, counts = RillList.counts([]);
  const dialog = $("dialog");
  const menu = $("menu");
  const selected = new Set();
  const rows = new Map();
  let badges = {}, trayTarget = null;
  let byId = new Map();
  let data = { jobs: [], settings: { folder: "", limit: 0, theme: "dark" } },
    links = {},
    shown = [],
    anchor = null;
  const systemLight = matchMedia("(prefers-color-scheme: light)");
  let preview = null;
  let refreshDialog = null,
    modal = "",
    beforeDialog = null,
    pending = [],
    addForm = null,
    fetching = false,
    actionBusy = false;
  let seq = 0,
    toastId = 0,
    menuOpener = null,
    dismissed = false;
  const calls = new Map();
  const send = (payload) => {
    // The desktop accepts at most 18 MiB of UTF-8. Avoid allocating a second
    // copy of ordinary messages, which can never exceed three bytes per unit.
    const body = JSON.stringify(payload), limit = 18 * 1024 * 1024;
    if (body.length > limit || (body.length > limit / 3 && new TextEncoder().encode(body).length > limit))
      throw new Error("This request is too large. Try adding fewer links at once.");
    if (!window.ipc) throw new Error("Rill lost its desktop connection. Reopen the app and try again.");
    window.ipc.postMessage(body);
  };
  const mini = RillMini({ appName, send, run, act, closeMenu, selected, one, jobs: () => data.jobs, labels: t });
  function rpc(cmd, args = {}) {
    return new Promise((resolve, reject) => {
      const id = ++seq;
      calls.set(id, { resolve, reject });
      try {
        send({ cmd, ...args, id });
      } catch (error) {
        calls.delete(id);
        reject(error);
      }
    });
  }
  function toast(message, error = false) {
    clearTimeout(toastId);
    $("toast").classList.toggle("error", error);
    text($("toast"), message);
    visible("toast", true);
    toastId = setTimeout(() => visible("toast", false), error ? 7500 : 3300);
  }
  function fail(err) {
    const s = err?.message || String(err);
    if (dialog.open && $("dialog-error")) {
      text($("dialog-error"), s);
      visible("dialog-error", true);
    } else toast(s, true);
  }
  function run(fn) {
    try {
      Promise.resolve(fn()).catch(fail);
    } catch (e) {
      fail(e);
    }
  }
  const click = (id, fn) =>
    ($(id).onclick = (e) => {
      e.preventDefault();
      run(() => fn(e));
    });
  const updates = RillUpdates({ $, rpc, send, click, modalBox, dismiss,
    busy(on) { actionBusy = on; }, state: () => data, waiting: () => pending.length > 0 });
  async function refresh() {
    receive(await rpc("snapshot"));
  }
  async function integration() {
    links = await rpc("integrations");
    if (window.rillPreview) return;
    visible("linked", !!links.connected);
    if ($("bridge-heading")) text($("bridge-heading"), links.connected ? "Extension detected" : "Connect your browser");
    $("integrations").title = links.native ? "Browser bridge enabled" : "Set up browser integration";
    render();
    if (links.welcome && !dialog.open) browserSetup();
  }
  function receive(state) {
    if (!state || state.revision < data.revision) return;
    if (state.badges) badges = state.badges;
    if (state.updates) {
      if (state.revision !== data.revision) return;
      let rerender = ["progress", "size", "speed", "status"].includes(filter.sort);
      for (const v of state.updates) {
        const old = byId.get(v.id);
        if (!old) continue;
        rerender ||= old.status !== v.status || old.name !== v.name || old.category !== v.category;
        Object.assign(old, v);
      }
      data.free = state.free;
      data.channels = state.channels;
      data.performance = state.performance;
      if (!document.hidden) graph.push(state.updates);
      if (mini.update()) return;
      if (rerender) render();
      else {
        for (const v of state.updates) if (rows.has(v.id)) updateRow(rows.get(v.id), one(v.id));
        updateMeter(state.updates);
      }
      refreshDialog?.();
      return;
    }
    if (!state.jobs) return;
    data = state;
    byId = new Map(data.jobs.map((j) => [j.id, j]));
    applyTheme();
    if (!document.hidden) graph.push(data.jobs);
    if (mini.update()) return;
    render();
    refreshDialog?.();
  }
  // Settings previews an unsaved choice. State updates keep showing it until
  // the dialog closes, which always returns to what is saved.
  function applyTheme() {
    const { theme, palette, file_icons } = preview || data.settings;
    RillFiles.setStyle(file_icons);
    const colors = RillThemes.apply(document.documentElement, theme, palette, systemLight.matches);
    if (colors) send({
      cmd: "window", action: "theme",
      base: colors["--bg"], accent: colors["--button"], ink: colors["--button-text"],
    });
  }
  function endPreview() {
    if (!preview) return;
    preview = null;
    applyTheme();
  }
  const go = (view = "all", category = "all") => {
    Object.assign(filter, { view, category, search: "" });
    $("search").value = "";
    resetView();
  };
  function resetView() {
    selected.clear();
    pinned = false;
    anchor = null;
    $("rows").scrollTop = 0;
    render();
  }
  function closeTypes(restore = false) {
    if ($("types").hidden) return;
    visible("types", false);
    $("categories").setAttribute("aria-expanded", "false");
    if (restore) $("categories").focus();
  }
  // A tray click can arrive before the first visible poll, or in the middle
  // of an edit. Keep the last destination and leave open dialogs intact.
  async function locateTransfer() {
    if (dialog.open || !trayTarget) return;
    const id = trayTarget;
    if (!one(id)) await refresh();
    if (dialog.open || trayTarget !== id) return;
    trayTarget = null;
    if (!one(id)) return toast("This download is no longer in the queue.");
    closeMenu();
    if (!shown.some((job) => job.id === id)) go();
    choose(id, {});
    rowFor(id)?.scrollIntoView({ block: "center", inline: "nearest" });
  }
  dialog.addEventListener("close", () => run(locateTransfer));
  window.rill = {
    reply({ id, value, error }) {
      const call = calls.get(id);
      calls.delete(id);
      if (!call) return;
      if (error) call.reject(new Error(error));
      else call.resolve(value);
    },
    state: receive,
    tray(available) {
      trayAvailable = available;
    },
    updateProgress: updates.progress,
    updated(version) {
      toast("Updated to Rill " + version);
    },
    mini(on) {
      const wasMini = mini.active;
      mini.set(on);
      if (wasMini && !on) render();
    },
    badges(next) {
      badges = next;
      for (const [id, row] of rows) updateBadge(row, one(id));
      if (modal === "details") refreshDialog?.();
    },
    locate(id) {
      trayTarget = id;
      run(locateTransfer);
    },
    notice(message) {
      toast(message, true);
    },
    completed({ completed, failed }) {
      toast([completed && plural(completed, "download") + " completed",
        failed && plural(failed, "download") + " failed"].filter(Boolean).join(" · "), !!failed);
    },
    refresh() {
      run(refresh);
    },
    prefill(raw) {
      // Magnets and playlists each need a separate file or video picker.
      const normalized = RillBatch.normalize(raw);
      const lines = normalized.split("\n");
      const multi = RillBatch.lines(normalized).length > 1;
      const special = (line) => hasMagnet(line) || (RillPicker.isPlaylist(line) && !(multi && mediaLabel(line)));
      const singles = lines.filter(special);
      const rest = lines.filter((line) => !special(line));
      const plain = rest.some((line) => line.trim() && !line.trim().startsWith("#"));
      incoming(...(plain || !singles.length ? [rest.join("\n")] : []), ...singles);
    },
    reviewLinks(selection) {
      // Keep a browser selection separate from a draft the user is editing.
      incoming({ selection });
    },
    torrent(file) {
      if (file) incoming(file);
    },
    maximized(on) {
      document.body.classList.toggle("maximized", on);
      $("maxbutton").innerHTML = ico(on ? "restore" : "maximize", 15);
      $("maxbutton").ariaLabel = $("maxbutton").title = on ? "Restore" : "Maximize";
    },
    show() {
      go();
    },
  };

  // New links and torrents never replace unsaved work. They join the open form
  // when it has room for them, and otherwise open after the current dialog.
  function incoming(...items) {
    for (const item of items) if (actionBusy || !addForm?.take(item)) pending.push(item);
    nextPending();
    showWaiting();
  }
  function nextPending() {
    if (dialog.open || !pending.length) return;
    const separate = (item) => typeof item !== "string" || hasMagnet(item) || RillPicker.isPlaylist(item);
    let item = pending.shift();
    if (item?.selection) {
      add(item.selection.urls.join("\n"), "best", {}, item.selection);
      return;
    }
    if (!separate(item)) {
      item = [item, ...pending.filter((v) => !separate(v))].join("\n");
      pending = pending.filter(separate);
    }
    add(item);
  }
  function showWaiting() {
    if ($("dialog-wait")) visible("dialog-wait", dialog.open && pending.length > 0);
    if (modal === "updates" && pending.length) updates.waitForLinks();
  }
  // The native side validates the file and keeps its contents. This only sees a ticket.
  async function fetchTorrent(cmd, args) {
    if (fetching) return null;
    fetching = true;
    try {
      return await rpc(cmd, args);
    } finally {
      fetching = false;
    }
  }
  const openTorrent = async () => window.rill.torrent(await fetchTorrent("pick_torrent"));
  async function readTorrent(j) {
    const file = await fetchTorrent("read_torrent", { job: j.id });
    if (!file) return;
    if (modal === "details") dismiss();
    incoming(file);
  }

  function initChrome() {
    if (mac) {
      $("new").title = "New download (⌘N)";
      $$(".search kbd").forEach(el => text(el, shortcut("Ctrl F")));
    }
    $$("[data-icon]").forEach((e) => (e.innerHTML = ico(e.dataset.icon, +e.dataset.size || 18)));
    $$("[data-window]").forEach(
      (btn) => (btn.onclick = () => send({ cmd: "window", action: btn.dataset.window })),
    );
    // AppKit handles edge resizing itself, including borderless windows.
    for (const edge of mac ? [] : ["n", "s", "e", "w", "ne", "nw", "se", "sw"]) {
      const el = document.createElement("div");
      el.className = "resize";
      el.style.cursor = edge + "-resize";
      for (const [code, side] of Object.entries({ n: "top", s: "bottom", w: "left", e: "right" })) {
        if (edge.includes(code)) el.style[side] = "0";
      }
      const vert = /[ns]/.test(edge),
        horiz = /[ew]/.test(edge);
      el.style.width = horiz ? (vert ? "7px" : "4px") : "100%";
      el.style.height = vert ? (horiz ? "7px" : "4px") : "100%";
      el.onmousedown = (e) => {
        if (e.button === 0) send({ cmd: "window", action: "resize", edge });
      };
      document.body.append(el);
    }
    // Native app regions handle drag, snap and double-click on WebView2.
    if (!windows || !CSS.supports("app-region", "drag"))
      $$(".drag").forEach((el) => {
        el.onmousedown = (e) => {
          if (e.button || e.target.closest("button,input,textarea,select,.search,.window-buttons")) return;
          send({ cmd: "window", action: e.detail === 2 ? "maximize" : "drag" });
        };
      });
    for (const [key, name] of Object.entries(views)) {
      const b = document.createElement("button");
      b.dataset.view = key;
      b.innerHTML = esc(key === "all" ? "All" : name) + " <span></span>";
      b.onclick = () => {
        filter.view = key;
        resetView();
      };
      $("library").append(b);
    }
    for (const [key, name] of Object.entries({ all: "All file types", ...categories })) {
      const b = document.createElement("button");
      b.dataset.kind = key;
      b.innerHTML = (key === "all" ? ico("all", 18) : '<i class="file-badge" aria-hidden="true"></i>') +
        esc(name) + '<span class="type-count"></span>';
      if (key !== "all") RillFiles.paint(b.firstElementChild, { category: key });
      b.onclick = () => {
        filter.category = key;
        closeTypes(true);
        resetView();
      };
      $("types").append(b);
    }
    click("categories", () => {
      if (!$("types").hidden) return closeTypes(true);
      closeMenu();
      visible("types", true);
      $("categories").setAttribute("aria-expanded", "true");
      $("types").querySelector('[aria-current="true"]')?.focus();
    });
    click("clear-picked", () => selectAll(false));
    click("pause-picked", () => act("pause"));
    click("resume-picked", () => act("resume"));
    const inspectClick = (key, handler) => click("inspect-" + key, () => {
      const job = one(inspected);
      if (job) return handler(job);
    });
    inspectClick("details", details);
    inspectClick("remove", j => confirmRemove([j]));
    inspectClick("renew", j => { if (canRenew(j)) renewLink(j); });
    inspectClick("priority", j => data.focus === j.id ? act("restore", []) : act("prioritize", [j.id]));
    inspectClick("reveal", j => rpc("reveal", { job: j.id }));
    inspectClick("action", j => j.status === "completed" && !playable(j) && !j.torrent?.multi && !torrentFile(j)
      ? confirmOpen(j) : mainAction(j));
    $("search").oninput = (e) => search(e.target.value);
    click("unsearch", () => {
      search("");
      $("search").focus();
    });
    $$("[data-sort]").forEach((b) => (b.onclick = () => sortBy(b.dataset.sort)));
    click("new", () => add());
    click("import-links", loadList);
    click("restore", () => act("restore", []));
    click("settings", () => settings());
    if (window.rillPreview) {
      text(document.querySelector(".brand h1"), appName);
      $("integrations").innerHTML = label("sparkle", "Transfer tuning", 16);
      click("integrations", () => experiments().open());
      visible("check-updates", false);
    } else {
      click("integrations", () => browserSetup());
    }
    click("check-updates", () => { refreshDialog = updates.open(); });
    click("connect-button", () => browserSetup());
    click("dismiss", () => {
      dismissed = true;
      visible("connect", false);
    });
    click("options", () => options());
    click("sort", () => sorting());
    click("limit", () => limitMenu());
    click("folder", () => rpc("open_downloads"));
    click("resume", () => act("resume_all", []));
    click("pause", () => act("pause_all", []));
    click("remove", () => confirmRemove(current()));
    $("all").onchange = () => selectAll($("all").checked);
    systemLight.onchange = () => {
      applyTheme();
      graph.draw();
    };
  }
  function search(value) {
    filter.search = value;
    if ($("search").value !== value) $("search").value = value;
    list.scrollTop = 0;
    render();
  }
  function sortBy(key, desc) {
    filter.desc =
      key !== "queue" &&
      (desc ?? (filter.sort === key ? !filter.desc : ["added", "speed", "size", "progress"].includes(key)));
    filter.sort = key;
    render();
  }
  function selectAll(on) {
    selected.clear();
    if (on) shown.forEach((j) => selected.add(j.id));
    render();
  }
  function choose(id, e, toggle = false) {
    inspected = id;
    pinned = true;
    const additive = e.ctrlKey || e.metaKey;
    const range = e.shiftKey && anchor && shown.some((j) => j.id === anchor);
    if (range) {
      const bounds = [shown.findIndex((j) => j.id === anchor), shown.findIndex((j) => j.id === id)].sort(
        (a, b) => a - b,
      );
      if (!additive) selected.clear();
      shown.slice(bounds[0], bounds[1] + 1).forEach((j) => selected.add(j.id));
    } else {
      const was = selected.has(id);
      if (!additive && !toggle) selected.clear();
      if (was && (additive || toggle)) selected.delete(id);
      else selected.add(id);
      anchor = id;
    }
    render();
    rowFor(id)?.focus({ preventScroll: true });
  }
  function makeRow(id) {
    const row = document.createElement("div");
    row.className = "item row-grid";
    row.tabIndex = 0;
    row.dataset.id = id;
    row.setAttribute("role", "listitem");
    row.innerHTML = `<div class="checkcell"><input type="checkbox" tabindex="-1"></div>
      <div class="file"><div class="file-badge"></div><div class="file-desc"><span class="file-name" dir="auto"></span><span class="host"></span></div></div>
      <span class="amount"></span>
      <div class="activity"><div class="phase"></div><div class="indicator" role="progressbar" aria-valuemin="0" aria-valuemax="100"><div></div></div></div>
      <span class="rate"></span><span class="time"></span>
      <div class="item-controls"><button class="main-action"></button><button class="more" title="More actions" aria-label="More actions" aria-haspopup="menu">${ico("more")}</button></div>`;
    row.onclick = (e) => {
      const j = one(id);
      if (!j) return;
      if (e.target.closest(".more")) return jobMenu(j, e.target.closest("button"));
      if (e.target.closest(".main-action")) return run(() => mainAction(j));
      if (e.ctrlKey || e.metaKey || e.shiftKey || e.target.closest(".checkcell")) return choose(id, e, true);
      inspected = anchor = id;
      pinned = true;
      if (selected.size) selected.clear();
      render();
      rowFor(id)?.focus({ preventScroll: true });
      if (e.detail === 2) details(j);
    };
    row.oncontextmenu = (e) => {
      e.preventDefault();
      if (!selected.has(id)) choose(id, e);
      jobMenu(one(id), row, e);
    };
    rows.set(id, row);
    return row;
  }
  // The compact meter shows total bytes. The larger one in Details keeps
  // the real range map, including gaps when connections finish out of order.
  const meterCells = 10;
  function rowMeter(caption, status, percent) {
    if (status !== t.downloading) {
      if (caption.classList.contains("row-parts")) {
        caption.className = "";
        caption.removeAttribute("aria-hidden");
        caption.style.removeProperty("--filled");
      }
      text(caption, status);
      return;
    }
    if (caption.childElementCount !== meterCells) {
      caption.className = "row-parts";
      caption.setAttribute("aria-hidden", "true");
      caption.replaceChildren(...Array.from({ length: meterCells }, (_, i) => {
        const cell = document.createElement("i");
        cell.style.setProperty("--start", i * 100 + "%");
        return cell;
      }));
    }
    caption.classList.toggle("indeterminate", percent == null);
    const filled = ((percent || 0) * meterCells).toFixed(1) + "%";
    if (caption.style.getPropertyValue("--filled") !== filled) caption.style.setProperty("--filled", filled);
  }
  function updateBadge(row, j) {
    const color = j && active(j) && badges[j.id];
    if (color && color !== row.dataset.tray) {
      row.dataset.tray = color;
      row.style.setProperty("--tray-color", color);
    } else if (!color && row.hasAttribute("data-tray")) {
      delete row.dataset.tray;
      row.style.removeProperty("--tray-color");
    }
  }
  function updateRow(row, j) {
    const q = (s) => row.querySelector(s);
    const checked = selected.has(j.id);
    updateBadge(row, j);
    row.classList.toggle("chosen", checked);
    row.classList.toggle("inspected", j.id === inspected);
    q("input").checked = checked;
    q("input").ariaLabel = "Select " + j.name;
    if (row.dataset.kind !== j.category) row.dataset.kind = j.category;
    RillFiles.paint(q(".file-badge"), j);
    text(q(".file-name"), j.name);
    text(
      q(".host"),
      source(j) + (j.torrent && active(j) && j.connections ? " · " + plural(j.connections, "peer") : ""),
    );
    mediaDragSource(q(".file"), j, " · Double-click for full details");
    text(q(".amount"), fmt.bytes(j.total));
    text(q(".rate"), j.status === "downloading" ? fmt.speed(j.speed) : "—");
    q(".rate").title = j.speed_limit && canLimit(j) ? "File limit · " + fmt.speed(j.speed_limit) : "";
    const time = q(".time"), range = fmt.etaRange(j, data.performance);
    text(time, j.status === "downloading" && j.eta ? fmt.duration(j.eta) : "—");
    const tip = range ? "At recent speeds · " + range : "";
    if (time.title !== tip) time.title = tip;
    const finished = j.status === "completed",
      failed = j.status === "failed";
    const phase = q(".phase"),
      track = q(".indicator");
    if (row.dataset.status !== j.status) {
      row.dataset.status = j.status;
      const statusIcon = finished
        ? "completed"
        : failed
          ? "failed"
          : j.status === "paused"
            ? "pause"
            : j.status === "scheduled"
              ? "clock"
              : "";
      phase.innerHTML = (statusIcon ? ico(statusIcon, 14) : "") + "<span></span><b></b>";
      const main = q(".main-action");
      const [icon, title] = finished
        ? playable(j)
          ? ["play", "Play in Rill"]
          : torrentFile(j)
            ? ["magnet", "Add torrent"]
            : ["folderopen", j.torrent?.multi ? "Show folder" : "Show in folder"]
        : failed
          ? ["refresh", "Retry"]
          : resumable(j)
            ? ["play", j.status === "scheduled" ? "Start now" : "Resume"]
            : ["pause", "Pause"];
      main.innerHTML = ico(icon, finished ? 17 : 15);
      main.ariaLabel = main.title = title;
      main.disabled = false;
    }
    let statusText = (j.torrent && active(j) && torrentPhases.get(j.note)) || fmt.phase(j, t);
    if (j.note === "Waiting for network") statusText = "Offline";
    else if (j.note === "Waiting for a connection to this site") statusText = "Waiting";
    else if (j.retry_at && j.status === "queued") statusText = "Retry pending";
    const showProgress = !finished && (!failed || j.done > 0) && j.status !== "queued" && j.status !== "scheduled";
    const percentage = showProgress && j.total ? fmt.percent(j.done, j.total) : "";
    text(phase.querySelector("b"), percentage);
    track.hidden = !showProgress;
    track.classList.toggle("unknown", active(j) && !j.total);
    const percent = j.total ? Math.min(100, (100 * j.done) / j.total) : 0;
    phase.classList.toggle("meter", statusText === t.downloading);
    rowMeter(phase.querySelector("span"), statusText, j.total ? percent : null);
    track.firstElementChild.style.width = percent + "%";
    track.ariaLabel = j.name;
    track.setAttribute("aria-valuetext", statusText + (percentage ? " · " + percentage : ""));
    if (j.total) track.setAttribute("aria-valuenow", String(Math.trunc(percent)));
    else track.removeAttribute("aria-valuenow");
    q(".activity").title =
      j.error || (j.retry_at && j.note === "Waiting to retry" ? "Retry at " + fmt.date(j.retry_at) : j.note)
      || (j.scheduled ? fmt.date(j.scheduled) : statusText + " · " + fmt.bytes(j.done));
  }
  // Keep selection and keyboard navigation over the entire filtered list.
  // Only the visible rows and a small scroll margin need DOM elements.
  const list = $("rows"),
    windowThreshold = 80,
    overScan = 7;
  let startRow = -1,
    endRow = -1,
    frame = 0;
  const rowHeight = () => parseFloat(getComputedStyle(list).getPropertyValue("--row-height")) || 72;
  function renderRows(force) {
    let start = 0,
      end = shown.length,
      step = 0;
    if (shown.length > windowThreshold) {
      step = rowHeight();
      const page = Math.max(1, Math.ceil(list.clientHeight / step));
      const first = Math.min(Math.floor(list.scrollTop / step), Math.max(0, shown.length - page));
      start = Math.max(0, first - overScan);
      end = Math.min(shown.length, first + page + overScan + 1);
    }
    if (!force && start === startRow && end === endRow) return;
    startRow = start;
    endRow = end;
    const slice = shown.slice(start, end);
    const ids = new Set(slice.map((j) => j.id));
    // A focus change can force WebView2 to measure the list. Blur an outgoing
    // row before changing the spacers so a partial layout can't clamp scrollTop.
    const focus = document.activeElement;
    if (step && list.contains(focus) && !ids.has(focus.closest(".item")?.dataset.id)) focus.blur();
    list.style.setProperty("--above", start * step + "px");
    list.style.setProperty("--below", (shown.length - end) * step + "px");
    for (const [id, row] of rows)
      if (!ids.has(id)) {
        row.remove();
        rows.delete(id);
      }
    slice.forEach((j, i) => {
      const row = rows.get(j.id) || makeRow(j.id);
      updateRow(row, j);
      row.setAttribute("aria-posinset", String(start + i + 1));
      row.setAttribute("aria-setsize", String(shown.length));
      const at = list.children[i];
      if (at !== row) list.insertBefore(row, at || null);
    });
    // A live sort can blur the moved row or its focused button. Only restore
    // the same control if it survived and nothing else took focus.
    if (document.activeElement === document.body && list.contains(focus))
      focus.focus({ preventScroll: true });
  }
  function rowFor(id) {
    if (!rows.has(id)) {
      const i = shown.findIndex((j) => j.id === id);
      if (i < 0) return;
      list.scrollTop = i * rowHeight();
      renderRows(true);
    }
    return rows.get(id);
  }
  list.addEventListener(
    "scroll",
    () => {
      if (!frame && shown.length > windowThreshold)
        frame = requestAnimationFrame(() => {
          frame = 0;
          renderRows(false);
        });
    },
    { passive: true },
  );
  new ResizeObserver(() => {
    if (shown.length > windowThreshold) renderRows(true);
  }).observe(list);
  function render() {
    const { jobs, settings } = data;
    counts = RillList.counts(jobs);
    if (!jobs.length) {
      filter.view = "all";
      filter.category = "all";
      filter.search = $("search").value = "";
    }
    document.body.classList.toggle("fresh", !jobs.length);
    visible("import-links", !jobs.length);
    visible("sort", jobs.length > 1);
    const first = byId.get(data.focus);
    visible("priority", !!first);
    if (first) text($("priority-name"), first.name);
    shown = RillList.filter(jobs, filter);
    const ids = new Set(shown.map((j) => j.id));
    for (const id of selected) if (!ids.has(id)) selected.delete(id);
    // Follow a running job until the user picks a file. A filter can never
    // leave actions pointed at a different, hidden transfer.
    if (!pinned || !ids.has(inspected)) {
      pinned = false;
      inspected = (shown.find(j => j.id === data.focus) || shown.find(active) || shown[0])?.id;
    }
    const title = filter.category === "all" ? views[filter.view] : categories[filter.category];
    text($("heading"), title);
    text($("count"), shown.length);
    visible("columns", !!shown.length);
    visible("unsearch", !!filter.search);
    $$("[data-view]").forEach((b) => {
      const key = b.dataset.view;
      b.setAttribute("aria-current", filter.view === key);
      b.hidden = key === "scheduled" && !counts.scheduled && filter.view !== key;
      text(b.querySelector("span"), counts[key]);
    });
    const byType = { all: jobs.length };
    jobs.forEach((j) => (byType[j.category] = (byType[j.category] || 0) + 1));
    $$("#types button").forEach((b) => {
      b.setAttribute("aria-current", filter.category === b.dataset.kind);
      b.hidden = !byType[b.dataset.kind] && filter.category !== b.dataset.kind;
      text(b.querySelector(".type-count"), byType[b.dataset.kind] || "0");
    });
    text($("categories").querySelector("span"), categories[filter.category] || "All file types");
    $("categories").classList.toggle("filtered", filter.category !== "all");
    const chosen = current(), bulk = chosen.length > 0;
    visible("library", !bulk && !!jobs.length);
    visible("picked", bulk);
    visible("categories", !!jobs.length);
    if (!jobs.length) closeTypes();
    text($("selected"), bulk ? chosen.length + " selected" : "");
    $("resume-picked").disabled = !chosen.some(resumable);
    $("pause-picked").disabled = !chosen.some(pausable);
    $("remove").disabled = !bulk;
    const busy = counts.active + counts.queued > 0;
    $("resume").disabled = !counts.paused;
    $("pause").disabled = !busy;
    visible("pause", busy);
    visible("resume", !busy && !!counts.paused);
    text($("sort").querySelector("span"), sorts[filter.sort]);
    $("sort").title = "Sort by " + sorts[filter.sort].toLowerCase();
    $$("[data-sort]").forEach((b) => {
      const on = filter.sort === b.dataset.sort;
      const flag = on ? (filter.desc ? "arrowdown" : "arrowup") : "";
      if (b.dataset.order !== flag) {
        b.dataset.order = flag;
        b.setAttribute("aria-pressed", String(on));
        b.innerHTML = sorts[b.dataset.sort] + (on ? ico(flag, 13) : "");
      }
    });
    const all = $("all");
    all.checked = bulk && selected.size === shown.length;
    all.indeterminate = bulk && !all.checked;
    all.disabled = !shown.length;
    visible("empty", !shown.length);
    visible("rows", !!shown.length);
    renderRows(true);
    if (!shown.length) empty(title);
    visible("warning", !!data.warning);
    text($("warning"), data.warning);
    updateMeter(jobs);
    const limit = data.effective_limit ?? settings.limit;
    const until = data.limit_until
      ? new Date(data.limit_until).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })
      : "";
    text(
      $("limit").querySelector("span"),
      limit ? fmt.speed(limit) + (until ? " · " + until : "") : "No speed limit",
    );
    $("limit").title = until ? "Temporary limit until " + until : "Direct download speed limit";
    $("limit").classList.toggle("temporary", !!until);
    text(
      $("folder").querySelector("span"),
      settings.folder || "Downloads",
    );
    $("folder").title = "Open " + settings.folder;
  }
  function updateMeter(jobs) {
    overview.summary(jobs, counts);
    const j = one(inspected);
    const priority = j && !["completed", "pausing", "verifying"].includes(j.status)
      && counts.active + counts.queued + counts.scheduled > (pausable(j) ? 1 : 0);
    overview.inspect(j, data, priority);
    if (j) mediaDragSource($("inspect-icon").parentElement, j);
    text($("free"), data.free == null ? "Space unknown" : fmt.bytes(data.free) + " free");
  }
  function empty(title) {
    const fresh = filter.view === "all" && filter.category === "all" && !filter.search;
    const search = !!filter.search;
    visible("empty-art", fresh);
    visible("empty-symbol", !fresh);
    visible("connect", !window.rillPreview && fresh && !links.connected && !dismissed);
    $("empty-symbol").innerHTML = ico(
      search
        ? "search"
        : filter.category !== "all"
          ? filter.category
          : filter.view === "scheduled"
            ? "clock"
            : filter.view,
      29,
    );
    text(
      $("empty-title"),
      fresh
        ? "Ready to download"
        : search
          ? "No matches found"
          : filter.view === "failed"
            ? "No failed downloads"
            : filter.view === "active"
              ? "No active downloads"
              : title + " is empty",
    );
    text(
      $("empty-hint"),
      fresh
        ? "Drop a link or magnet here, or paste one from your clipboard."
        : search
          ? "Try another file name, site or folder."
          : "Your downloads will appear here when they match this view.",
    );
    $("empty-button").innerHTML = fresh
      ? ico("paste", 16) + hot("Paste link", "Ctrl V")
      : label("all", "Show all downloads");
    click("empty-button", () => (fresh ? pasteLink() : go()));
  }
  async function act(action, ids = [...selected]) {
    const moving = ["top", "up", "down"].includes(action);
    const origin = moving && document.activeElement?.closest(".item");
    const changed = await rpc("action", { action, ids });
    if (changed === 0) toast("The queue already changed. Check the current status.");
    if (moving) {
      filter.sort = "queue";
      filter.desc = false;
    }
    if (["clear_completed", "remove"].includes(action)) selected.clear();
    await refresh();
    // Reordering can disconnect a focused row, especially across virtual
    // pages. Follow the moved file unless the user has focused another control.
    if (origin && ids.includes(origin.dataset.id) && !mini.active && !dialog.open && menu.hidden &&
        (document.activeElement === document.body || origin.contains(document.activeElement))) {
      const row = rowFor(origin.dataset.id);
      if (row && !row.contains(document.activeElement)) row.focus({ preventScroll: true });
      row?.scrollIntoView({ block: "nearest" });
    }
  }
  function mainAction(j) {
    if (playable(j)) return play(j);
    if (torrentFile(j)) return readTorrent(j);
    if (j.status === "completed") return rpc("reveal", { job: j.id });
    return act(resumable(j) ? "resume" : "pause", [j.id]);
  }
  // MENUS
  function closeMenu(restore = false) {
    if (menu.hidden) return;
    menu.hidden = true;
    menu.replaceChildren();
    if (restore) menuOpener?.focus();
    menuOpener = null;
  }
  function showMenu(el, items, event) {
    if (menuOpener === el && !event) {
      closeMenu();
      return;
    }
    closeMenu();
    menuOpener = el;
    for (const item of items) {
      if (item === null) {
        menu.append(document.createElement("hr"));
        continue;
      }
      if (typeof item === "string") {
        const small = document.createElement("small");
        text(small, item);
        menu.append(small);
        continue;
      }
      const [icon, name, fn, disabled = false, key = "", checked] = item;
      const b = document.createElement("button");
      b.setAttribute("role", checked == null ? "menuitem" : "menuitemradio");
      if (checked != null) b.setAttribute("aria-checked", String(checked));
      b.innerHTML = label(checked ? "check" : icon, name, 16) + (key ? `<kbd>${esc(shortcut(key))}</kbd>` : "");
      if (icon === "trash") b.className = "remove";
      b.disabled = disabled;
      b.onclick = () => {
        closeMenu(true);
        run(fn);
      };
      menu.append(b);
    }
    const rect = el.getBoundingClientRect();
    menu.hidden = false;
    let x = event?.clientX ?? rect.left,
      y = event?.clientY ?? rect.bottom + 6;
    if (rect.right > innerWidth / 2 && !event) x = rect.right - menu.offsetWidth;
    if (y + menu.offsetHeight > innerHeight - 7) y = (event?.clientY ?? rect.top - 6) - menu.offsetHeight;
    menu.style.left = Math.max(7, Math.min(x, innerWidth - menu.offsetWidth - 7)) + "px";
    menu.style.top = Math.max(7, Math.min(y, innerHeight - menu.offsetHeight - 7)) + "px";
    menu.querySelector("button:enabled")?.focus({ preventScroll: true });
  }
  function sorting() {
    const items = Object.keys(sorts).map((k) => [
      k === "queue" ? "queued" : "sort",
      sorts[k],
      () => sortBy(k),
      false,
      "",
      filter.sort === k,
    ]);
    if (filter.sort !== "queue")
      items.push(
        null,
        ["arrowup", "Ascending", () => sortBy(filter.sort, false), false, "", !filter.desc],
        ["arrowdown", "Descending", () => sortBy(filter.sort, true), false, "", filter.desc],
      );
    showMenu($("sort"), items);
  }
  function experiments() {
    return RillLabs({ $, rpc, modalBox, click, submit, buttons, doneButton, esc, toast, refresh,
      go, saveSettings, localDate, state: () => data, watch: fn => { refreshDialog = fn; } });
  }
  function options() {
    const links = linksOf(shown);
    showMenu($("options"), [
      ...(counts.paused && (counts.active || counts.queued)
        ? [["play", "Resume all paused downloads", () => act("resume_all", [])]] : []),
      ["restore", "Mini mode", mini.enter, false, "Ctrl M"],
      ["meter", "Download statistics", () => {
        refreshDialog = RillStats.open({ jobs: () => data.jobs, dialog, modalBox, doneButton, categories, views });
      }],
      null,
      ["magnet", "Open torrent file", openTorrent],
      ["sparkle", "Fusion & file repair", () => experiments().fusion()],
      ["queued", "Download recipes", () => RillRecipes({ $, rpc, modalBox, click, submit, dismiss, esc, toast, refresh, go, settings: () => data.settings }).open()],
      ["link", "Rill LAN", () => RillLan({ $, rpc, modalBox }).open()],
      ["settings", "Rill Labs", () => experiments().open()],
      ...(data.jobs.length ? [["import", "Import links from text file", loadList, false, "Ctrl O"]] : []),
      ...(links.length
        ? [["copy", "Copy visible links", () => copy(links.join("\n"))]]
        : []),
      null,
      ...(data.jobs.some((j) => j.status === "failed")
        ? [
            [
              "refresh",
              "Retry failed downloads",
              () =>
                act(
                  "resume",
                  data.jobs.filter((j) => j.status === "failed").map((j) => j.id),
                ),
            ],
          ]
        : []),
      ...(data.jobs.some((j) => j.status === "completed")
        ? [
            [
              "trash",
              "Clear completed",
              () =>
                confirmRemove(
                  data.jobs.filter((j) => j.status === "completed"),
                  true,
                ),
            ],
          ]
        : []),
      ["palette", "Themes", () => settings("appearance")],
      ["clock", "Changelog", updates.changelog],
      ["shortcuts", "Keyboard shortcuts", shortcuts, false, "?"],
      ["power", quitLabel, quit, false, "Ctrl Q"],
    ]);
  }
  function jobMenu(j, el, event) {
    if (!j) return;
    const group = selected.has(j.id) && selected.size > 1;
    const jobs = group ? current() : [j],
      ids = jobs.map((v) => v.id),
      links = linksOf(jobs),
      done = j.status === "completed";
    const items = group
      ? [jobs.length + " selected"]
      : [["info", "Details", () => details(j), false, "Enter"]];
    if (!group && instantPlayable(j)) items.push(["play", "Instant Play", () => play(j)]);
    if (!group && !done) items.push(["active", "Download Doctor", () => experiments().doctor(j)]);
    if (!group && done && !j.torrent && !j.zip && !j.quality)
      items.push(["sparkle", "Repair using a block map…", () => experiments().fusion(j)]);
    if (!group && done) {
      if (playable(j)) items.push(["play", "Play in Rill", () => play(j)]);
      if (torrentFile(j)) items.push(["magnet", "Add torrent", () => readTorrent(j)]);
      const multi = j.torrent?.multi;
      if (!multi) items.push(["external", "Open file", () => confirmOpen(j)]);
      if (!multi && opening.has(j.id)) items.push(["external", "Open with…", () => confirmOpen(j, true)]);
      items.push(["folderopen", multi ? "Show folder" : "Show in folder", () => rpc("reveal", { job: j.id })]);
    } else {
      if (jobs.some(resumable))
        items.push([
          "play",
          j.status === "scheduled" && !group
            ? "Start now"
            : j.status === "failed" && !group
              ? "Retry"
              : "Resume",
          () => act("resume", ids),
        ]);
      if (!group && j.torrent && !j.torrent.private && !j.torrent.from_file && !j.torrent.files &&
          ["paused", "failed"].includes(j.status))
        items.push(["magnet", "Retry with public trackers…", () => confirmBox(
          "Search public trackers?",
          "Only continue if this magnet is public. Extra trackers will see your IP address and torrent ID on this attempt and future retries of this download.",
          "Retry", "magnet", () => act("retry_public", ids),
        )]);
      if (jobs.some(pausable)) items.push(["pause", "Pause", () => act("pause", ids)]);
      const editable = jobs.filter(canLimit);
      if (editable.length) items.push(["meter", "Speed limit…", () => fileLimit(editable)]);
      if (!group && !j.torrent && !j.quality && !j.zip)
        items.push(["clock", j.deadline ? "Change deadline…" : "Set deadline…", () => experiments().deadline(j)]);
      if (
        !group &&
        !["pausing", "verifying"].includes(j.status) &&
        data.jobs.some((v) => v.id !== j.id && pausable(v))
      ) {
        items.push(
          data.focus === j.id
            ? ["queued", "Restore queue", () => act("restore", [])]
            : ["sparkle", "Finish this first", () => act("prioritize", ids)],
        );
      }
    }
    if (links.length)
      items.push([
        "link",
        group ? "Copy links" : j.torrent ? "Copy magnet link" : "Copy link",
        () => copy(links.join("\n")),
      ]);
    if (!group && canRenew(j)) items.push(["link", renewTitle(j), () => renewLink(j)]);
    if (!group && (!j.torrent || (done && links.length))) items.push(["refresh", done ? "Download again" : "Add a copy", () => add(j.url, j.quality, j)]);
    if (group || !done) {
      const set = new Set(ids);
      const up = data.jobs.some((v, i, a) => set.has(v.id) && i > 0 && !set.has(a[i - 1].id));
      const down = data.jobs.some((v, i, a) => set.has(v.id) && i < a.length - 1 && !set.has(a[i + 1].id));
      if (up || down) items.push(null);
      if (up)
        items.push(
          ["top", "Move to top", () => act("top", ids)],
          ["arrowup", "Move up", () => act("up", ids), false, "Alt ↑"],
        );
      if (down) items.push(["arrowdown", "Move down", () => act("down", ids), false, "Alt ↓"]);
    }
    items.push(null, ["trash", "Remove from list", () => confirmRemove(jobs), false, "Del"]);
    showMenu(el, items, event);
  }
  async function saveSettings(next) {
    await rpc("settings", { settings: next });
    await refresh();
  }
  function limitMenu() {
    const items = ["Direct download speed"];
    const quiet = async (seconds, limit = 0) => {
      await rpc("temporary_limit", { seconds, limit });
      await refresh();
    };
    if (data.limit_until) items.push(["clock", "Restore usual speed", () => quiet(0)], null);
    else if (!data.settings.limit || data.settings.limit > 1024 * 1024) {
      items.push(["clock", "1 MB/s for 15 minutes", () => quiet(900, 1024 * 1024)], null);
    }
    for (const n of [0, 512, 1024, 2048, 5120, 10240, 20480, 51200]) {
      items.push([
        "meter",
        n ? fmt.speed(n * 1024) : "Unlimited",
        () =>
          n * 1024 === data.settings.limit && data.limit_until
            ? quiet(0)
            : saveSettings({ ...data.settings, limit: n * 1024 }),
        false,
        "",
        !data.limit_until && n * 1024 === data.settings.limit,
      ]);
    }
    items.push(null, ["settings", "Custom limit…", () => settings("limit")]);
    showMenu($("limit"), items);
  }
  async function copy(value) {
    await rpc("copy", { text: value });
    if (!dialog.open) toast("Copied to clipboard");
  }
  async function copied(id, str) {
    await copy(str);
    const el = $(id);
    if (!el) return;
    const prev = el.innerHTML;
    el.innerHTML = label("check", "Copied");
    setTimeout(() => {
      if (el.isConnected) el.innerHTML = prev;
    }, 1500);
  }
  function dismiss() {
    if (actionBusy) return;
    stopPlayback();
    endPreview();
    addForm?.dispose?.();
    refreshDialog = addForm = null;
    modal = "";
    dialog.close();
    dialog.replaceChildren();
    beforeDialog?.focus({ preventScroll: true });
    beforeDialog = null;
    if (pending.length) queueMicrotask(nextPending);
  }
  function modalBox(type, title, icon, body, buttons, wide = false) {
    mini.exit();
    closeMenu();
    stopPlayback();
    endPreview();
    if (!dialog.open) beforeDialog = document.activeElement;
    addForm?.dispose?.();
    refreshDialog = addForm = null;
    modal = type;
    dialog.dataset.modal = type;
    dialog.classList.toggle("wide", wide);
    dialog.innerHTML = `<div class="dialog-header">${ico(icon, 21)}<h2 id="dialog-title">${esc(title)}</h2>
      <button id="dialog-close" aria-label="Close dialog" class="quiet">${ico("close")}</button></div>
      <div class="dialog-main">${body}</div>
      <div id="dialog-error" role="alert" hidden></div>
      <p id="dialog-wait" role="status" hidden>Another download is waiting. It opens after this one.</p>
      <div class="end">${buttons}</div>`;
    click("dialog-close", dismiss);
    if ($("cancel")) click("cancel", dismiss);
    if (!dialog.open) dialog.showModal();
    showWaiting();
    const focus = dialog.querySelector("[autofocus]") || $("cancel") || $("dialog-close");
    focus.focus({ preventScroll: true });
  }
  function buttons(name, icon, cls = "primary", left = "") {
    return (
      left +
      `<button class="secondary" id="cancel">Cancel</button>
      <button class="${cls}" id="accept">${icon ? ico(icon, 16) : ""}${esc(name)}</button>`
    );
  }
  const doneButton = '<button class="secondary" id="cancel">Done</button>';
  async function submit(fn) {
    if (actionBusy) return;
    actionBusy = true;
    visible("dialog-error", false);
    const accept = $("accept");
    if (accept) accept.disabled = true;
    try {
      await fn();
      actionBusy = false;
      dismiss();
    } finally {
      actionBusy = false;
      if (accept) accept.disabled = false;
    }
  }
  function confirmBox(title, body, accept, icon, fn, danger = false) {
    modalBox(
      "confirm",
      title,
      icon,
      `<p class="confirm">${esc(body)}</p>`,
      buttons(accept, icon, danger ? "danger" : "primary"),
    );
    click("accept", () => submit(fn));
  }
  function rateField(value) {
    return `<label class="lbl" for="file-rate">Speed limit per file <span>0 removes the limit</span></label>
      <div class="flex"><input id="file-rate" type="number" min="0" max="10485760" step="1" required
        aria-describedby="file-rate-help" value="${value}" placeholder="Different limits"><span>KB/s</span></div>
      <p class="hint" id="file-rate-help">The overall speed limit still applies. For torrents, use 0 or at least 16 KB/s.</p>`;
  }
  function readRate(torrent) {
    const field = $("file-rate"), kb = Number(field.value);
    if (!field.checkValidity() || !Number.isInteger(kb))
      rejectField(field, "Enter a whole number from 0 to 10,485,760 KB/s.");
    if (torrent && kb && (kb < 16 || kb > 4194303))
      rejectField(field, "For torrents, use 0 or a whole number from 16 to 4,194,303 KB/s.");
    return kb * 1024;
  }
  function fileLimit(jobs) {
    const rates = new Set(jobs.map((j) => j.speed_limit || 0));
    const title = jobs.length === 1 ? jobs[0].name : jobs.length + " unfinished downloads";
    const later = jobs.some((j) => j.quality && active(j));
    modalBox(
      "file-limit", "Speed limit", "meter",
      `<p class="detail-name" dir="auto">${esc(title)}</p>
       <div>${rateField(rates.size === 1 ? Math.round((jobs[0].speed_limit || 0) / 1024) : "")}</div>
       ${later ? '<p class="hint">For active video pages, the new limit takes effect on the next start.</p>' : ""}`,
      buttons("Apply", "check"),
    );
    const field = $("file-rate");
    field.focus();
    field.select();
    field.onkeydown = (event) => {
      if (event.key === "Enter" && !event.isComposing) {
        event.preventDefault();
        $("accept").click();
      }
    };
    click("accept", () => submit(async () => {
      const limit = readRate(jobs.some((j) => j.torrent));
      const ids = jobs.map((j) => j.id).filter((id) => one(id) && canLimit(one(id)));
      if (!ids.length) throw new Error("These downloads have finished or been removed.");
      await rpc("file_limit", { ids, limit });
      await refresh();
      toast(limit ? "File limit · " + fmt.speed(limit) : "File limit removed");
    }));
  }
  function renewLink(job) {
    modalBox(
      "renew", renewTitle(job), "link",
      `<p>Keep the ${esc(fmt.bytes(job.done))} already downloaded for <bdi>${esc(job.name)}</bdi>.</p>
       ${job.source_page ? `<div class="source-page">
         <button class="textlink" id="open-source">${label("external", "Open source page")}</button>
         <bdi>${esc(fmt.host(job.source_page))}</bdi>
         <p class="hint">${job.expired ? "Request the download again with browser takeover on, or copy a fresh link and paste it below." : "Copy a fresh download link from this page and paste it below."}</p>
       </div>` : ""}
       <label class="lbl" for="fresh-url">Fresh link to the same file</label>
       <input id="fresh-url" type="url" spellcheck="false" autocomplete="off" placeholder="https://…" autofocus>
       <p class="hint">Rill checks the file address, version, size and samples of your saved bytes before resuming. If the check fails, your partial download stays in place.</p>`,
      buttons("Check and resume", "play"),
    );
    const field = $("fresh-url");
    if (job.source_page) {
      click("open-source", async () => {
        await rpc("open_source", { job: job.id, confirmed: true });
        field.focus();
      });
      refreshDialog = () => {
        const next = one(job.id);
        if (!actionBusy && (!next || !canRenew(next))) dismiss();
      };
    }
    field.onkeydown = (event) => {
      if (event.key === "Enter" && !event.isComposing) {
        event.preventDefault();
        $("accept").click();
      }
    };
    click("accept", () => submit(async () => {
      const url = field.value.trim();
      if (!/^https?:\/\//i.test(url)) {
        field.focus();
        throw new Error("Enter an HTTP or HTTPS link to the same file.");
      }
      field.readOnly = true;
      text($("accept"), "Checking…");
      try {
        await rpc("renew_link", { job: job.id, url });
        await refresh();
        toast("Link checked. Download queued to resume.");
      } finally {
        field.readOnly = false;
        text($("accept"), "Check and resume");
      }
    }));
  }
  function confirmRemove(jobs, clear = false) {
    if (!jobs.length) return;
    const count = jobs.length;
    const incomplete = jobs.some((j) => j.status !== "completed");
    const msg =
      count === 1 ? `Remove “${jobs[0].name}” from the list?` : `Remove ${count} downloads from the list?`;
    confirmBox(
      clear ? "Clear completed downloads" : "Remove from list",
      msg +
        "\n\n" +
        (incomplete ? "Unfinished downloads will stop and their partial data will be discarded. " : "") +
        "Completed files will stay on disk.",
      "Remove",
      "trash",
      () =>
        act(
          "remove",
          jobs.map((j) => j.id),
        ),
      true,
    );
  }
  function stopPlayback() {
    const player = $("player");
    if (!player) return;
    player.onerror = null;
    player.pause();
    player.removeAttribute("src");
    player.load();
  }
  function play(j) {
    j = one(j.id) || j;
    const live = instantPlayable(j);
    if (!live && !playable(j)) return toast("This preview is no longer available.");
    const video = /\.(mp4|m4v|webm)$/i.test(j.name);
    const tag = video ? "video" : "audio";
    modalBox(
      "player", j.name, "play",
      `<${tag} id="player" controls playsinline controlslist="nodownload" aria-label="${esc(j.name)}"></${tag}>
       <p id="play-error" role="alert" hidden>${live
         ? "The preview stopped. Check the download or try playing the finished file."
         : "Rill couldn’t play this file. It may have moved or use an unsupported codec. Choose another player with Open with…"}</p>`,
      (live
        ? '<span id="play-state" role="status">Buffering video…</span><span class="grow"></span>'
        : `<button class="soft" id="reveal">${label("folderopen","Show in folder")}</button><span class="grow"></span>
           <button class="secondary" id="external-open">${label("external","Open with…")}</button>`) + doneButton, true,
    );
    const player = $("player");
    if (live) {
      const state = $("play-state");
      const refresh = () => {
        const job = one(j.id);
        if (player.error) return text(state, "Preview unavailable");
        if (job?.status === "completed") return text(state, "Download complete");
        if (!job || !active(job)) return text(state, "Download stopped");
        const mode = player.seeking || player.readyState < 2 ? "Buffering" : "Instant Play";
        text(state, mode + " · " + fmt.percent(job.done, job.total) + " downloaded");
      };
      refreshDialog = refresh;
      for (const event of ["waiting", "playing", "seeking", "seeked", "error"])
        player.addEventListener(event, refresh);
      refresh();
    } else {
      click("reveal", () => rpc("reveal", { job: j.id }));
      click("external-open", () => confirmOpen(j, true));
    }
    player.onerror = () => {
      player.hidden = true;
      visible("play-error", true);
    };
    player.src = "/play/" + encodeURIComponent(j.id);
    player.play().catch(() => {}); // The play control remains available if autoplay is blocked.
  }
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) $("player")?.pause();
  });
  const opening = new Map(), choosing = new Set();
  async function confirmOpen(j, choose = false, failed = false) {
    if (choosing.has(j.id)) return toast("The app chooser is already open.");
    const waiting = opening.get(j.id);
    choose ||= !!waiting;
    const warning = (j.note ? "\n\n" + j.note : "") + "\n\nOnly open files from sources you trust.";
    const prompt = choose
      ? `Choose an app for “${j.name}”?` +
        (waiting ? `\n\nCheck for a security prompt first. ${system} may still open the file in the original app.` : "")
      : `Checking which app opens “${j.name}”…`;
    modalBox(
      "confirm", waiting ? "Waiting for " + system : failed ? system + " couldn’t open this file" : "Open downloaded file", "external",
      `<p class="confirm" id="open-prompt">${esc(prompt + warning)}</p>`,
      buttons(choose ? "Choose app" : "Open file", "external", "primary",
        choose ? "" : '<button class="soft" id="choose-app">Open with…</button><span class="grow"></span>'),
    );
    const accept = $("accept");
    let mpcHc = false;
    // Close immediately after consent. A slow player, an app chooser or a
    // security prompt must never take the queue's modal submission lock.
    const launch = async (pick) => {
      if (!accept.isConnected || choosing.has(j.id) || (!pick && opening.has(j.id))) return;
      const attempt = {};
      if (pick) {
        choosing.add(j.id);
        if (waiting) {
          waiting.recovered = true;
          clearTimeout(waiting.timer);
        }
      } else {
        opening.set(j.id, attempt);
        attempt.timer = setTimeout(() => {
          if (one(j.id)) toast(`Waiting for ${system}. Check for a security prompt or right-click the file and choose Open with…`);
        }, 4000);
      }
      dismiss();
      try {
        const request = { job: j.id, confirmed: true, choose: pick };
        if (!pick && mpcHc) request.mpcHc = true;
        const result = await rpc("open", request);
        if (result?.missingHandler && !attempt.recovered) {
          if (!pick) opening.delete(j.id);
          if (!pick && !dialog.open && one(j.id)) confirmOpen(j, true, true);
          else fail(new Error("The selected app is unavailable. Try Open with…"));
        }
      } catch (err) {
        if (!attempt.recovered) fail(err);
      } finally {
        clearTimeout(attempt.timer);
        (pick ? choosing : opening).delete(j.id);
      }
    };
    click("accept", () => launch(choose));
    if (choose) return;
    click("choose-app", () => launch(true));
    accept.disabled = true;
    try {
      const app = await rpc("open_app", { job: j.id });
      if (!accept.isConnected) return;
      mpcHc = windows && app?.mpcHc === true;
      const name = mpcHc ? "MPC-HC (Media Player Classic)" : windows ? "its default Windows app" : "its default app";
      text($("open-prompt"), `Open “${j.name}” with ${name}?` + warning);
      accept.disabled = false;
    } catch (err) {
      if (accept.isConnected) fail(err);
    }
  }
  function quit() {
    const exit = () => send({ cmd: "window", action: "quit" });
    if (!data.jobs.some((j) => active(j) || ["scheduled", "queued"].includes(j.status))) {
      exit();
      return;
    }
    confirmBox(
      quitLabel,
      "Active transfers will stop. Scheduled downloads need " + appName + " running to start on time.",
      quitLabel,
      "power",
      exit,
    );
  }
  function shortcuts() {
    const pairs = [
      ["New download", "Ctrl N"],
      ["Toggle mini mode", "Ctrl M"],
      ["Paste links", "Ctrl V"],
      ["Import text file", "Ctrl O"],
      ["Search downloads", "Ctrl F"],
      ["Select all visible rows", "Ctrl A"],
      ["Move through downloads", "↑  ↓"],
      ["Extend selection", "Shift ↑  ↓"],
      ["Toggle checkmark", "Ctrl Space"],
      ["Pause or resume selection", "Space"],
      ["View details", "Enter"],
      ["Move in queue", "Alt ↑  ↓"],
      ["Remove from list", "Delete"],
      ["Settings", "Ctrl ,"],
      [quitLabel, "Ctrl Q"],
    ];
    modalBox(
      "shortcuts",
      "Keyboard shortcuts",
      "shortcuts",
      `<div class="keys">${pairs.map(([s, key]) => `<span>${s}</span><kbd>${shortcut(key)}</kbd>`).join("")}</div>`,
      doneButton,
    );
  }
  // FORMS
  const folderField = (value) => `<div><label class="lbl" for="save-to">Save to</label>
    <div class="flex"><input type="text" id="save-to" spellcheck="false" value="${esc(value)}">
      <button id="browse" class="secondary">${label("folder", "Browse")}</button></div></div>`;
  async function browse() {
    const target = $("save-to");
    const dir = await rpc("choose_folder", { folder: target.value });
    if (dir && target.isConnected) target.value = dir;
    return dir;
  }
  const mediaLabel = (raw) => readLink(raw)?.site;
  function qualityLabel(q) {
    if (q === "gif") return "Animated GIF";
    if (q === "audio") return "Audio only · M4A";
    if (q === "best") return "Best available";
    return q?.startsWith("height:") ? "Up to " + q.slice(7) + "p" : "Direct file";
  }
  const heightPresets = [4320, 2160, 1440, 1080, 720, 480, 360, 240, 144];
  function qualityOptions(pick, heights) {
    let items = heights?.length ? heights : heightPresets;
    // Download again can supply an inspected resolution outside the presets.
    const cap = /^height:(\d+)$/.exec(pick)?.[1];
    if (!heights?.length && cap && !items.includes(+cap)) items = [...items, +cap].sort((a, b) => b - a);
    const select = $("quality");
    select.replaceChildren(
      new Option("Best available", "best"),
      ...items.map((n) => new Option((heights?.length ? "" : "Up to ") + n + "p", "height:" + n)),
      new Option("Audio only · M4A", "audio"),
      new Option("Animated GIF · Up to 2 min", "gif"),
    );
    selectResolution(select, pick ?? "best", items);
  }
  async function pasteLink(raw) {
    if (raw == null) {
      try {
        raw = await rpc("paste");
      } catch {
        raw = "";
      }
    }
    raw = RillBatch.normalize(raw);
    if (!/^(https?:\/\/|magnet:)/im.test(raw.trim())) {
      if (dialog.open) return;
      add();
      fail("Copy a download or magnet link first, or enter it above.");
      return;
    }
    window.rill.prefill(raw.trim());
  }
  async function loadList() {
    const list = await rpc("import");
    if (list) window.rill.prefill(list);
  }
  function localDate(d) {
    return new Date(d.getTime() - 60000 * d.getTimezoneOffset()).toISOString().slice(0, 16);
  }
  const { readMagnet } = RillBatch;
  const oneMagnet = "Add magnet links one at a time, without other links.";
  const v1Only = "This magnet link is incomplete or isn’t BitTorrent v1.";
  function uploadHint() {
    const cap = data.settings.torrent_limit ?? 262144;
    return cap
      ? `Applies to all torrents. Each can upload up to ${fmt.speed(cap)} until it finishes.`
      : "Applies to all torrents. Each can upload without a speed cap until it finishes.";
  }
  function rejectField(field, message) {
    if (field.closest("#new-rate")?.hidden) $("choose-rate").click();
    if (field.closest("#video-advanced")?.hidden) $("video-extra").click();
    if (field.closest("#advanced")?.hidden) $("extra").click();
    field.focus();
    throw new Error(message);
  }
  function readMirrors(source) {
    const field = $("mirrors");
    const mirrors = field.value.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
    if (mirrors.length > 4) rejectField(field, "Enter up to four mirror links, one per line.");
    if (!readLink(source)) rejectField($("urls"), "A mirror needs an HTTP or HTTPS download link.");
    const key = (raw) => new URL(raw).href.split("#")[0];
    const unique = new Set([key(source)]);
    for (const url of mirrors) {
      const link = readLink(url);
      if (!link || link.site || RillPicker.isPlaylist(url))
        rejectField(field, "Each mirror must be a direct HTTP or HTTPS file link.");
      if (/^https:/i.test(source) && !/^https:/i.test(url))
        rejectField(field, "Use HTTPS mirrors for an HTTPS download.");
      if (unique.has(key(url))) rejectField(field, "Use a different link for each mirror.");
      unique.add(key(url));
    }
    return mirrors;
  }
  function trimTime(field) {
    const raw = field.value.trim();
    if (!raw) return;
    const parts = raw.split(":");
    if (/^\d+(?::\d{1,2}){0,2}(?:\.\d{1,3})?$/.test(raw) && parts.slice(1).every((n) => +n < 60)) {
      const [seconds, fraction = ""] = parts.pop().split(".");
      const ms = (parts.reduce((n, unit) => n * 60 + +unit, 0) * 60 + +seconds) * 1000 + +fraction.padEnd(3, "0");
      if (Number.isSafeInteger(ms)) return ms;
    }
    rejectField(field, "Enter seconds, mm:ss or hh:mm:ss, with up to 3 decimal places.");
  }
  function showTime(ms) {
    if (ms == null) return "";
    const seconds = Math.floor(ms / 1000);
    const pad = (n) => String(n).padStart(2, "0");
    const hours = Math.floor(seconds / 3600);
    return (hours ? hours + ":" : "") + pad(Math.floor(seconds / 60) % 60) + ":" + pad(seconds % 60) +
      (ms % 1000 ? "." + String(ms % 1000).padStart(3, "0") : "");
  }
  function add(initial = "", quality = "best", previous = {}, selection = null) {
    let torrent = null, picker = null, lookup = null;
    const defaultFolder = data.settings.folder;
    const hasRules = data.settings.rules?.some((rule) => rule.enabled !== false);
    modalBox(
      "add",
      "New download",
      "download",
      `
      <p id="browser-selection" class="hint" role="status" hidden></p>
      <div id="link-block"><div class="lbl"><label for="urls" id="links-label">Links</label>
        <div class="flex"><button class="textlink" id="row-mode" aria-controls="link-rows" aria-pressed="false">Add rows</button><button class="textlink" id="pick-torrent">${label("magnet", "Torrent file", 14)}</button><button class="textlink" id="from-file">${label("import", "Import", 14)}</button><button class="textlink" id="paste">${label("paste", "Paste", 14)}</button></div></div>
        <textarea id="urls" autofocus rows="3" placeholder="Paste a URL or magnet link. Put multiple URLs on separate lines." spellcheck="false" autocomplete="off"></textarea>
        <div id="link-rows" role="group" aria-labelledby="links-label" hidden></div>
        <div id="batch-tools"><button class="textlink" id="add-link" hidden>${label("plus", "Add row", 14)}</button>
          <span id="batch-note" role="status" hidden></span></div>
        <p id="linkhint" class="hint" dir="auto"></p>
        <div id="source-actions" hidden>
          <span id="source-icon" aria-hidden="true"></span>
          <span id="source-info" class="grow" role="status"></span>
          <button id="choose-files" class="textlink" aria-controls="picker" hidden>Choose files</button>
          <button id="choose-videos" class="textlink" aria-controls="picker" hidden>Choose videos</button>
          <button id="cancel-lookup" class="textlink" hidden>Cancel lookup</button>
        </div>
      </div>
      <div id="torrent-file" hidden><div class="lbl" id="torrent-label">Torrent file</div>
        <div class="box flex" id="torrent-card" tabindex="-1">${ico("magnet", 20)}
          <div class="grow"><strong id="torrent-name" class="ellipsis" dir="auto"></strong><p id="torrent-size"></p></div>
          <button id="unpick" class="quiet" title="Remove torrent file" aria-label="Remove torrent file">${ico("close", 16)}</button></div>
        <p id="kept" class="hint">The links you entered will open after this torrent.</p>
      </div>
      <div id="picker" role="group" aria-labelledby="picker-label" aria-describedby="picker-count picker-note" hidden>
        <div class="lbl" id="picker-top">
          <strong id="picker-label" class="ellipsis" dir="auto"></strong>
          <button id="picker-back" class="textlink"></button>
        </div>
        <div class="picker-box">
          <div class="picker-bar">
            <label><input id="picker-all" type="checkbox"><span id="picker-bulk">All</span></label>
            <span class="grow" id="picker-count" role="status" aria-atomic="true"></span>
            <button id="picker-clear" class="textlink">Clear</button>
          </div>
          <input type="search" id="picker-search" aria-label="Filter files" spellcheck="false" autocomplete="off" hidden>
          <p id="picker-keys">Use the up and down arrows to move. Press Space to select.</p>
          <div id="picker-list" role="group"></div>
          <div id="picker-pages" hidden>
            <button id="picker-prev" class="textlink">Previous</button><span id="picker-range"></span>
            <button id="picker-next" class="textlink">Next</button>
          </div>
        </div>
        <p id="picker-note" class="hint"></p>
      </div>
      <div id="torrent-options" hidden>
        ${toggle("torrent-share", "Allow uploads for all active torrents", uploadHint(), data.settings.torrent_upload)}
        <p class="hint">Peers and trackers can see your IP address, even with uploading off. Rill may try extra trackers for public magnets.</p>
      </div>
      <div id="media-options" hidden>
        <div class="lbl"><label for="quality" id="media-title" dir="auto">Video quality</label>
          <button id="inspect" class="textlink" title="Find resolutions and subtitles">${label("sparkle", "Check qualities", 15)}</button></div>
        <select id="quality" aria-label="Video quality"></select><p id="quality-hint" class="hint" role="status"></p>
        <div id="video-edit" hidden>
          <button id="video-extra" class="textlink" aria-expanded="false" aria-controls="video-advanced">${ico("chevron", 14)}Trim &amp; subtitles<span id="video-summary" class="ellipsis"></span></button>
          <div id="video-advanced" hidden>
            <div class="flex">
              <div class="grow"><label class="lbl" for="trim-start">Start at</label>
                <input id="trim-start" type="text" placeholder="00:00" maxlength="24" spellcheck="false" aria-describedby="trim-help"></div>
              <div class="grow"><label class="lbl" for="trim-end">End at</label>
                <input id="trim-end" type="text" placeholder="End of video" maxlength="24" spellcheck="false" aria-describedby="trim-help"></div>
            </div>
            <p class="hint" id="trim-help">Use seconds, mm:ss or hh:mm:ss. Both times are optional.</p>
            <label class="lbl" for="subtitle">Embed subtitles</label>
            <select id="subtitle" disabled></select>
          </div>
        </div>
      </div>
      <div class="add-folder">${folderField(defaultFolder)}
        <label id="rule-option" hidden><input type="checkbox" id="use-rules" checked>Use folder rules</label>
        <p id="rule-hint" class="hint" hidden>Only unmatched downloads use this folder.</p>
      </div>
      <div id="custom-name"><label class="lbl" for="filename">File name <span>Optional</span></label>
        <input id="filename" type="text" maxlength="180" placeholder="Use the original file name" spellcheck="false"></div>
      <div class="flex line"><div class="grow"><label class="lbl" for="start">Start</label><select id="start">
        <option value="now">As soon as possible</option><option value="later">At a specific time</option><option value="paused">Add paused</option>
      </select></div><div id="batch-settings" hidden><label class="lbl" for="batch-limit">At once</label>
        <select id="batch-limit" aria-describedby="batch-info"></select></div>
      <div id="when" class="grow" hidden><label class="lbl" for="scheduled">Local date and time</label>
        <input type="datetime-local" id="scheduled" value="${localDate(new Date(Date.now() + 3600000))}"></div></div>
      <p id="batch-info" class="hint" role="status" hidden></p>
      <div id="new-rate" hidden>${rateField(0)}</div>
      <div id="hash-block"><button id="extra" aria-expanded="false" aria-controls="advanced">${ico("chevron", 15)}Mirrors &amp; SHA-256 · Finish by<span id="extra-summary"></span></button>
        <div id="advanced" hidden>
          <div><label class="lbl" for="mirrors">Alternate links <span>Up to 4</span></label>
            <textarea id="mirrors" rows="2" aria-describedby="mirror-hint" placeholder="One mirror URL per line" spellcheck="false" autocomplete="off"></textarea>
            <p id="mirror-hint" class="hint">Use identical copies. Add the publisher’s SHA-256 to verify the whole file.</p></div>
          <div><label class="lbl" for="checksum">Verify with SHA-256</label>
            <input id="checksum" type="text" aria-label="Expected SHA-256" placeholder="Expected 64-digit SHA-256 hash" spellcheck="false"></div>
          <div><label class="lbl" for="finish-by">Finish by <span>Optional · local time</span></label>
            <input type="datetime-local" id="finish-by">
            <p class="hint">Pace this download toward a target time. Speed limits still apply.</p></div>
        </div></div>`,
      buttons("Download", "download", "primary",
        `<button class="textlink" id="choose-rate" aria-expanded="false" aria-controls="new-rate">${label("meter", "Speed limit")}</button><span class="grow"></span>`),
    );
    const rate = $("file-rate");
    click("choose-rate", () => {
      const expand = $("new-rate").hidden;
      if (!expand) readRate(false);
      visible("new-rate", expand);
      $("choose-rate").setAttribute("aria-expanded", String(expand));
      if (expand) {
        rate.focus();
        rate.select();
        $("new-rate").scrollIntoView({ block: "nearest" });
      }
    });
    rate.oninput = () => {
      const name = rate.checkValidity() && rate.valueAsNumber ? fmt.speed(rate.valueAsNumber * 1024) + " each" : "Speed limit";
      $("choose-rate").innerHTML = label("meter", name);
    };
    const field = $("urls"), folder = $("save-to"), rules = $("use-rules");
    const formats = $("quality"), tracks = $("subtitle"), start = $("trim-start"), end = $("trim-end");
    const mirrors = $("mirrors"), checksum = $("checksum");
    const values = () => RillBatch.lines(field.value);
    const editor = RillBatch.open({
      field, jobs: data.jobs, concurrent: data.settings.concurrent, rpc,
      freeBytes: () => RillRouting.folderValue(folder.value) === defaultFolder ? data.free : null,
      changed() { clearPicker(); update(); },
    });
    let revision = 0, source, subtitles = [], durationMs;
    const isVideo = () => formats.value === "best" || formats.value.startsWith("height:");
    const trackId = (s) => (s.automatic ? "auto:" : "") + s.code;
    const track = () => subtitles.find((s) => trackId(s) === tracks.value);
    const expand = (id, open) => {
      $(id).setAttribute("aria-expanded", String(open));
      visible($(id).getAttribute("aria-controls"), open);
    };
    const summarize = () => {
      const count = mirrors.value.split(/\r?\n/).filter((line) => line.trim()).length;
      const trim = start.value.trim() || end.value.trim();
      text($("extra-summary"), [count && plural(count, "mirror"), checksum.value.trim() && "Hash set", $("finish-by").value && "Deadline set"].filter(Boolean).join(" · "));
      text($("video-summary"), [trim && "Trim set", track()?.code].filter(Boolean).join(" · "));
    };
    function setSubtitles(options, selected) {
      subtitles = options || [];
      const hint = options ? "No subtitles found" : "Check qualities to find subtitles";
      tracks.replaceChildren(
        new Option(subtitles.length ? "None" : hint, ""),
        ...subtitles.map((item) => new Option((item.name || item.code) + (item.automatic ? " · Automatic" : ""), trackId(item))),
      );
      tracks.disabled = !subtitles.length;
      tracks.value = selected && subtitles.some((s) => trackId(s) === selected) ? selected : "";
      summarize();
    }
    function mediaInput() {
      if (!isVideo()) return;
      const selected = track();
      const from = trimTime(start), to = trimTime(end);
      if (durationMs && from >= durationMs)
        rejectField(start, `The start time must be before ${showTime(durationMs)}.`);
      if (to != null && to <= (from || 0)) rejectField(end, "The end time must be after the start time.");
      // Keep the displayed whole second intact. The editor resolves it against
      // the actual file, whose duration can differ from the site's metadata.
      if (durationMs && to > durationMs && to !== Math.ceil(durationMs / 1000) * 1000)
        rejectField(end, `The end time must be within the video (${showTime(durationMs)}).`);
      if (selected || from || to) return {
        ...(selected && { subtitle: selected.code, automatic: !!selected.automatic }),
        start_ms: from, end_ms: to,
      };
    }
    // Classify only a single source for the specialized controls. A playlist
    // must never be passed to the ordinary file queue as a page URL.
    function describe() {
      const batch = values();
      const magnet = !torrent && batch.some(hasMagnet);
      const url = !torrent && batch.length === 1 ? batch[0] : "";
      const single = !!url && !magnet;
      const info = url && magnet && readMagnet(url);
      const playlist = single && RillPicker.isPlaylist(url);
      const site = single && mediaLabel(url);
      const videoBatch = !torrent && !magnet && batch.length > 1 && batch.some(mediaLabel);
      const zip = single && !playlist && !site && readLink(url) && /\.zip$/i.test(new URL(url).pathname);
      const action = info?.v1 ? "magnet" : playlist ? "playlist" : zip ? "zip" : "";
      return { batch, url, single, magnet, info, site, playlist, videoBatch, action };
    }
    function startLabel() {
      const mode = $("start").value, button = $("accept");
      const needsList = source.playlist && !source.site && !picker;
      const separate = picker && picker.kind !== "torrent";
      button.disabled = actionBusy || !!lookup || !!needsList || picker?.rows.count === 0 ||
        (editor.reviewing && !source.batch.length);
      button.innerHTML = label(
        mode === "later" ? "clock" : mode === "paused" ? "plus" : "download",
        mode === "later" ? "Schedule" : mode === "paused" ? "Add paused"
          : separate && picker.rows.count ? "Download " + plural(picker.rows.count, picker.kind === "zip" ? "file" : "video")
          : !torrent && source.unique > 1 ? "Download " + plural(source.unique, "file") : "Download",
      );
    }
    function showActions() {
      const kind = !picker && source.action;
      visible("source-actions", !!kind);
      visible("choose-files", kind && kind !== "playlist" && !lookup);
      visible("choose-videos", kind === "playlist" && !lookup);
      visible("cancel-lookup", !!lookup);
      $("choose-videos").disabled = links.media === false;
      if (kind) {
        $("source-icon").innerHTML = ico({ magnet: "magnet", zip: "archives", playlist: "video" }[kind], 16);
        const info = lookup
          ? { magnet: "Finding files from peers…", zip: "Reading ZIP contents…", playlist: "Finding videos…" }
          : {
              magnet: "Choosing files reveals your IP address to peers.",
              zip: "ZIP archive · Entire file by default",
              playlist: source.site ? "Playlist · This video only by default" : "YouTube playlist",
            };
        text($("source-info"), info[kind]);
      }
      startLabel();
    }
    function update() {
      revision++;
      const last = source;
      source = describe();
      const { batch, magnet, info, site, playlist, videoBatch } = source;
      const isBatch = !torrent && !magnet && batch.length > 1;
      source.unique = editor.review(batch, isBatch);
      const swarm = !!torrent || magnet;
      const video = !!site || playlist || videoBatch;
      const individual = !!site && !picker;
      visible("dialog-error", false);
      visible("link-block", !torrent);
      visible("torrent-file", !!torrent);
      visible("torrent-options", swarm);
      visible("kept", !torrent?.magnet && !!field.value.trim());
      visible("custom-name", !picker && !isBatch && !swarm && (!playlist || site));
      visible("hash-block", !picker && !isBatch && !video && !swarm);
      visible("media-options", video);
      visible("linkhint", magnet);
      visible("picker", !!picker);
      visible("picker-top", picker?.kind !== "torrent");
      if (picker?.kind === "zip") text($("picker-back"), "Use whole ZIP");
      if (picker?.kind === "playlist") text($("picker-back"), site ? "Just this video" : "Edit link");
      if (torrent) {
        text($("torrent-name"), torrent.name);
        $("torrent-name").title = torrent.name;
        text($("torrent-label"), torrent.magnet ? "Magnet link" : "Torrent file");
        $("unpick").title = $("unpick").ariaLabel = torrent.magnet ? "Back to magnet link" : "Remove torrent file";
        text($("torrent-size"), fmt.bytes(torrent.size) + " · " + plural(torrent.files, "file") + (torrent.private ? " · Private" : ""));
      }
      text($("linkhint"), !magnet ? "" : !info ? oneMagnet : !info.v1 ? v1Only
        : info.name || "The name appears once Rill finds a peer.");
      $("filename").placeholder = video ? "Use the video title" : "Use the original file name";
      if (last?.url !== source.url) {
        // A subtitle language, trim or backup host belongs to one URL only.
        durationMs = undefined;
        const saved = !last && individual && previous.media;
        start.value = showTime(saved?.start_ms);
        end.value = showTime(saved?.end_ms);
        const savedTrack = saved?.subtitle && { code: saved.subtitle, automatic: saved.automatic };
        setSubtitles(savedTrack ? [savedTrack] : null, savedTrack && trackId(savedTrack));
        expand("video-extra", !!saved);
        mirrors.value = !last && source.single && !video && previous.mirrors?.length ? previous.mirrors.join("\n") : "";
        expand("extra", !!mirrors.value || !!checksum.value);
        summarize();
      }
      if (video) {
        const keepQuality = last?.url === source.url || (videoBatch && last?.site);
        qualityOptions(keepQuality && formats.value ? formats.value : quality);
        text($("media-title"), (individual ? site : videoBatch ? "Batch" : "Playlist") + " · Video quality");
        $("media-title").title = "";
        text($("quality-hint"), links.media === false ? "The full package with media tools is required."
          : individual ? "For public videos. Check qualities to find resolutions and subtitles."
          : videoBatch ? "Applies to YouTube and X video links. Direct files stay unchanged."
          : "One quality setting applies to all selected videos.");
        visible("inspect", individual);
        $("inspect").disabled = links.media === false;
      }
      visible("video-edit", individual && isVideo());
      showActions();
    }
    function cancelLookup() {
      const request = lookup;
      lookup = null;
      if (request?.kind === "magnet") rpc("cancel_magnet_preview").catch(() => {});
    }
    function clearPicker() {
      cancelLookup();
      picker?.rows.close();
      picker = null;
    }
    function pick(kind, preview) {
      const rows = RillPicker.open(kind, preview, () => {
        visible("dialog-error", false);
        startLabel();
      });
      picker = { kind, preview, rows };
    }
    function useTorrent(file) {
      clearPicker();
      if (file.entries?.length > 1) pick("torrent", file);
      torrent = file;
      update();
      // Keep focus off the button that starts the download.
      $("torrent-card").focus({ preventScroll: true });
    }
    const form = (addForm = {
      dispose: clearPicker,
      take(item) {
        const typed = field.value.trim();
        if (torrent || picker || lookup || editor.reviewing || item?.selection || selection) return false;
        if (typeof item !== "string") {
          if (typed) return false;
          useTorrent(item);
          return true;
        }
        if (typed && (hasMagnet(typed) || hasMagnet(item) || source.playlist || RillPicker.isPlaylist(item)
          || source.site || $("filename").value || mirrors.value || checksum.value)) return false;
        editor.append(item);
        return true;
      },
    });
    field.oninput = () => {
      clearPicker();
      update();
    };
    if (typeof initial === "string") {
      editor.load(initial);
      editor.focus(editor.inRows ? values().length : 0);
    } else useTorrent(initial);
    $("start").onchange = () => {
      visible("when", $("start").value === "later");
      startLabel();
    };
    const setRules = (enabled) => {
      rules.checked = !!hasRules && enabled;
      visible("rule-hint", rules.checked);
      if (rules.checked) folder.value = defaultFolder;
      editor.folderChanged();
    };
    visible("rule-option", hasRules);
    setRules(true);
    if (selection) {
      const parts = [plural(selection.urls.length, "link") + " from your browser"];
      if (selection.duplicates) parts.push(plural(selection.duplicates, "repeat") + " skipped");
      if (selection.unsupported) parts.push(selection.unsupported + " unsupported");
      text($("browser-selection"), parts.join(" · "));
      visible("browser-selection", true);
      if (selection.urls.length > 1 && !$("review-files").hidden) $("review-files").click();
    }
    rules.onchange = () => setRules(rules.checked);
    folder.oninput = () => setRules(false);
    for (const box of [rules, $("torrent-share")]) box.onkeydown = (e) => {
      if (e.key === "Enter" && !e.ctrlKey && !e.metaKey) {
        e.preventDefault();
        e.stopPropagation();
        box.click();
      }
    };
    click("browse", async () => {
      if (await browse() && addForm === form) setRules(false);
    });
    click("pick-torrent", async () => {
      const file = await fetchTorrent("pick_torrent");
      if (!file) return;
      if (addForm === form && !actionBusy) useTorrent(file);
      else incoming(file);
    });
    click("unpick", () => {
      torrent = null;
      clearPicker();
      update();
      editor.focus();
    });
    const insert = async (cmd) => {
      const id = revision;
      const raw = await rpc(cmd);
      if (id !== revision || addForm !== form || actionBusy || !raw) return;
      editor.append(raw);
    };
    click("paste", () => insert("paste"));
    click("from-file", () => insert("import"));
    const focusAction = () => $(source.playlist ? "choose-videos" : "choose-files").focus();
    async function chooseEntries() {
      const { action: kind, url } = source;
      if (lookup || picker || !kind || actionBusy) return;
      const request = (lookup = { kind });
      visible("dialog-error", false);
      showActions();
      $("cancel-lookup").focus();
      let result;
      try {
        const cmd = { magnet: "preview_magnet", zip: "inspect_zip", playlist: "playlist" }[kind];
        result = await rpc(cmd, { url });
      } catch (error) {
        if (lookup !== request || addForm !== form) return;
        lookup = null;
        showActions();
        focusAction();
        throw error;
      }
      if (lookup !== request || addForm !== form) return;
      lookup = null;
      showActions();
      if (kind === "magnet") useTorrent(result);
      else {
        pick(kind, result);
        update();
      }
      picker?.rows.focus();
      if (picker) $("picker").scrollIntoView({ block: "nearest" });
    }
    click("choose-files", chooseEntries);
    click("choose-videos", chooseEntries);
    click("cancel-lookup", () => {
      cancelLookup();
      showActions();
      focusAction();
    });
    click("picker-back", () => {
      clearPicker();
      update();
      editor.focus();
    });
    for (const [id, focus] of [["extra", mirrors], ["video-extra", start]]) {
      click(id, () => {
        const panel = $($(id).getAttribute("aria-controls"));
        expand(id, panel.hidden);
        if (!panel.hidden) {
          focus.focus();
          panel.scrollIntoView({ block: "nearest" });
        }
      });
    }
    for (const control of [mirrors, checksum, start, end, tracks, $("finish-by")]) control.oninput = summarize;
    // The dialog normally accepts Enter in a one-line textarea.
    mirrors.onkeydown = (e) => {
      if (e.key === "Enter" && !e.ctrlKey && !e.metaKey) e.stopPropagation();
    };
    formats.onchange = () => {
      visible("video-edit", !picker && !!source.site && isVideo());
      visible("dialog-error", false);
    };
    click("inspect", async () => {
      const id = revision, button = $("inspect");
      button.disabled = true;
      visible("dialog-error", false);
      text($("quality-hint"), "Checking resolutions and subtitles…");
      try {
        const url = source.playlist ? RillPicker.videoURL(source.url) : source.url;
        const meta = await rpc("inspect", { url });
        if (id !== revision || addForm !== form) return;
        durationMs = meta.duration > 0 ? Math.ceil(meta.duration * 1000) : undefined;
        text($("media-title"), meta.title);
        $("media-title").title = meta.title;
        qualityOptions(formats.value, meta.heights);
        visible("video-edit", isVideo());
        const selected = tracks.value;
        setSubtitles(meta.subtitles || [], selected);
        const info = [
          meta.heights.length ? plural(meta.heights.length, "resolution") : "No resolution list",
          plural(subtitles.length, "subtitle track"),
          meta.duration && fmt.duration(meta.duration),
          selected && !tracks.value && "Previous subtitles unavailable",
        ];
        text($("quality-hint"), info.filter(Boolean).join(" · "));
      } catch (e) {
        if (id === revision && addForm === form) text($("quality-hint"), e.message);
      } finally {
        if (id === revision && addForm === form) button.disabled = false;
      }
    });
    click("accept", () =>
      submit(async () => {
        const file = torrent;
        const { batch, url, single, magnet, site, playlist, videoBatch } = describe();
        if (!file && !batch.length) throw new Error("Paste an HTTP, HTTPS or magnet link, or choose a torrent file.");
        if (magnet && batch.length > 1) throw new Error(oneMagnet);
        if (magnet && !readMagnet(batch[0]).v1) throw new Error(v1Only);
        if (!file) editor.validate(batch);
        const grouped = !file && batch.length > 1 ? batch.map(RillBatch.batchURL) : null;
        if (grouped?.includes(null))
          throw new Error("Enter one playlist link at a time to choose videos.");
        if (picker && !file && url !== source.url) throw new Error("The link changed. Choose the items again.");
        const selected = picker?.rows.selected();
        if (picker && !selected.length) throw new Error("Select at least one item to download.");
        const zip = picker?.kind === "zip", videos = picker?.kind === "playlist";
        if (playlist && !videos && !site) throw new Error("Choose videos from this playlist first.");
        const media = videos || site || videoBatch, direct = single && !file && !magnet && !media && !zip;
        if (!file && links.media === false && media)
          throw new Error("This link needs the full Rill package with media tools.");
        if (media && !formats.value) throw new Error("Choose an available quality to continue.");
        const schedule = $("start").value === "later";
        const scheduled = schedule ? new Date($("scheduled").value).getTime() : null;
        if (schedule && (!scheduled || scheduled <= Date.now()))
          throw new Error("Choose a start time in the future.");
        const path = RillRouting.folderValue(folder.value);
        const speed = readRate(file || magnet);
        const input = {
          ...(speed && { speed_limit: speed }),
          urls: file ? "" : grouped ? grouped.join("\n") : playlist ? RillPicker.videoURL(url) : url,
          ...(grouped && editor.limit && { batch_limit: editor.limit }),
          ...(file && { torrent_ticket: file.ticket }),
          ...((file || magnet) && { torrent_upload: $("torrent-share").checked }),
          folder: rules.checked && path === defaultFolder ? null : path,
          scheduled,
          filename: single && !picker && !editor.reviewing ? $("filename").value.trim() || null : null,
          quality: media ? formats.value : null,
          sha256: direct ? checksum.value.trim() || null : null,
          paused: $("start").value === "paused",
        };
        if (!file && !picker && !magnet && !input.filename) {
          const names = editor.filenames();
          if (Object.keys(names).length) input.filenames = names;
        }
        if (file && selected && selected.length < file.entries.length)
          input.torrent_files = selected.map((entry) => entry.index);
        if (zip) input.zip = { ticket: picker.preview.ticket, indices: selected.map((entry) => entry.index) };
        if (videos) {
          input.urls = selected.map((entry) => {
            const video = RillPicker.videoURL(entry.url);
            if (!video) throw new Error("The playlist changed. Choose videos again.");
            return video;
          }).join("\n");
        } else if (site) input.media = mediaInput();
        if (direct && mirrors.value.trim()) input.mirrors = readMirrors(url);
        if (direct && !$("finish-by").checkValidity()) throw Error("Choose a valid deadline.");
        if (direct && $("finish-by").value) input.deadline = new Date($("finish-by").value).getTime();
        const ids = await rpc("add", { input });
        if (file && !file.magnet && field.value.trim()) pending.unshift(field.value);
        go();
        await refresh();
        rowFor(ids[0])?.scrollIntoView({ block: "nearest" });
        toast(ids.length === 1 ? "Added to downloads" : ids.length + " downloads added");
      }),
    );
  }
  function toggle(id, title, hint, on) {
    return `<label class="toggle-row"><div><strong>${esc(title)}</strong><p>${esc(hint)}</p></div>
      <input type="checkbox" role="switch" id="${id}" ${on ? "checked" : ""}></label>`;
  }
  function numberSelect(id, name, limit, value, min = 1) {
    const options = Array.from(
      { length: limit - min + 1 },
      (_, i) => `<option ${value === i + min ? "selected" : ""}>${i + min}</option>`,
    );
    return `<div><label for="${id}" class="lbl">${name}</label><select id="${id}">${options.join("")}</select></div>`;
  }
  // Theme cards and Palette Studio. Every change is a preview until Save.
  function appearance(s) {
    const saved = RillThemes.normalize(s.palette);
    let fileIcons = RillFiles.styleOf(s.file_icons);
    const icons = Object.entries(RillFiles.styles).map(([id, name]) =>
      `<label class="icon-choice"><input type="radio" name="file-icons" value="${id}" ${id === fileIcons ? "checked" : ""}>
         <span>${RillFiles.sample(id)}</span><strong>${esc(name)}</strong>${ico("check", 14)}</label>`);
    const known = s.theme === "custom" ? !!saved : RillThemes.themes.some((item) => item.id === s.theme);
    let choice = known ? s.theme : "dark",
      origin = choice === "custom" ? "dark" : choice,
      draft = saved && { ...saved };
    const strip = (element, colors) => element.replaceChildren(...colors.map((color) => {
      const chip = document.createElement("i");
      chip.style.backgroundColor = color;
      return chip;
    }));
    const swatches = (p) => [p.base, p.surface, p.text, p.accent];
    const shades = (id) => RillThemes.resolve(id, draft, systemLight.matches).palette;
    const card = (id, name, hint) => `<label class="theme-card" data-theme-card="${id}">
      <input type="radio" name="theme" value="${id}" aria-describedby="theme-hint-${id}">
      <span class="swatches" aria-hidden="true"></span>
      <strong>${esc(name)}${ico("check", 14)}</strong><span class="theme-hint" id="theme-hint-${id}">${esc(hint)}</span></label>`;
    const cards = RillThemes.themes.map((item) => card(item.id, item.name, item.hint));
    const editors = RillThemes.keys.map((key) => {
      const [name, use] = RillThemes.labels[key];
      return `<div class="palette-row" title="${esc(use)}"><label for="color-${key}">${esc(name)}</label>
        <input type="color" id="color-${key}" data-color="${key}">
        <input type="text" data-hex="${key}" aria-label="${esc(name)} hex code" maxlength="7" spellcheck="false" autocomplete="off"></div>`;
    });
    const html = `<div class="icon-styles"><h3 class="subheading">File icons</h3>
        <div class="icon-options" role="radiogroup" aria-label="File icons">${icons.join("")}</div></div>
      <div id="theme" class="theme-grid" role="radiogroup" aria-label="Theme">
        ${cards.join("")}${card("custom", "Custom", "")}</div>
      <section id="palette-studio" aria-labelledby="palette-title">
        <div class="studio-head"><div class="grow"><h3 class="subheading" id="palette-title">Palette Studio</h3>
          <p id="palette-status"></p></div>
          <button class="secondary" id="palette-reset">${label("refresh", "Undo changes")}</button></div>
        <div class="palette-grid">${editors.join("")}</div>
        <p id="palette-note" role="status" hidden></p>
      </section>`;
    const changed = () => !!draft && (!saved || RillThemes.keys.some((key) => draft[key] !== saved[key]));
    const nameOf = (id) => RillThemes.themes.find((item) => item.id === id)?.name;
    const hexes = () => $$("[data-hex]");

    function paint(source) {
      const own = choice === "custom",
        colors = shades(choice);
      $$("input[name=theme]").forEach((el) => (el.checked = el.value === choice));
      const custom = dialog.querySelector("[data-theme-card=custom]");
      custom.classList.toggle("blank", !draft);
      const chips = custom.querySelector(".swatches");
      if (draft) strip(chips, swatches(draft));
      else chips.innerHTML = ico("plus", 16);
      text(custom.querySelector(".theme-hint"), draft ? "Your own colors" : "Start from the current theme");
      for (const key of RillThemes.keys) {
        const picker = $("color-" + key),
          hex = dialog.querySelector(`[data-hex=${key}]`);
        if (picker !== source) picker.value = colors[key];
        if (hex === source) continue;
        hex.value = colors[key].toUpperCase();
        hex.removeAttribute("aria-invalid");
      }
      text(
        $("palette-status"),
        own
          ? changed() && saved
            ? "Saving replaces your last custom palette."
            : "You are editing your custom palette."
          : `Change any color to make your own version of ${nameOf(choice)}.`,
      );
      $("palette-reset").disabled = !changed();
      const { adjusted, clash } = own ? RillThemes.review(draft) : { adjusted: [] };
      visible("palette-note", clash || adjusted.length > 0);
      $("palette-note").classList.toggle("clash", !!clash);
      text(
        $("palette-note"),
        clash
          ? "Text can’t be read on all of these backgrounds, so the preview is on hold. Bring Base, Surface, Panel and Surface hover closer in brightness."
          : adjusted.length
            ? "Shown slightly lighter or darker where needed for reading: " +
              adjusted.map((key) => RillThemes.labels[key][0]).join(", ") + "."
            : "",
      );
      // Unreadable backgrounds stay out of the preview, so the way back is always legible.
      if (!clash) preview = { theme: choice, palette: { ...draft }, file_icons: fileIcons };
      else if (preview) preview.file_icons = fileIcons;
      applyTheme();
    }
    function pick(id) {
      if (id === "custom") draft ||= { ...shades(choice) };
      else origin = id;
      choice = id;
      paint();
    }
    function edit(key, value, source) {
      if (shades(choice)[key] === value) return;
      if (choice !== "custom") draft = { ...shades(choice) };
      choice = "custom";
      draft[key] = value;
      paint(source);
    }
    function start() {
      $$("input[name=file-icons]").forEach((el) => (el.onchange = () => {
        fileIcons = RillFiles.styleOf(el.value);
        paint();
      }));
      const [night, day] = [shades("dark"), shades("light")];
      for (const item of RillThemes.themes) {
        const colors = item.palette ? swatches(item.palette) : [night.base, night.accent, day.base, day.accent];
        strip(dialog.querySelector(`[data-theme-card=${item.id}] .swatches`), colors);
      }
      $$("input[name=theme]").forEach((el) => (el.onchange = () => pick(el.value)));
      $$("[data-color]").forEach((el) => (el.oninput = () => edit(el.dataset.color, el.value, el)));
      for (const el of hexes()) {
        el.oninput = () => {
          // Three digits may be the start of six, so they wait for the change event.
          const value = el.value.replace("#", "").length === 6 && RillThemes.color(el.value);
          if (value) {
            el.removeAttribute("aria-invalid");
            edit(el.dataset.hex, value, el);
          }
        };
        el.onchange = () => {
          const value = RillThemes.color(el.value);
          if (!value) return el.setAttribute("aria-invalid", "true");
          edit(el.dataset.hex, value, el);
          el.removeAttribute("aria-invalid");
          el.value = value.toUpperCase();
        };
      }
      click("palette-reset", () => {
        draft = saved && { ...saved };
        choice = saved ? "custom" : origin;
        paint();
        // The button is now disabled, so keep keyboard focus inside the section.
        dialog.querySelector("input[name=theme]:checked").focus();
      });
      paint();
    }
    function result(reject) {
      const bad = hexes().find((el) => !RillThemes.color(el.value));
      if (bad) {
        bad.setAttribute("aria-invalid", "true");
        reject(bad, `Enter ${RillThemes.labels[bad.dataset.hex][0]} as a hex code, such as #4BD6FF.`);
      }
      // Enter submits before the focused field's change event commits #abc.
      const field = document.activeElement;
      if (field?.matches("[data-hex]")) edit(field.dataset.hex, RillThemes.color(field.value), field);
      const clash = !!draft && RillThemes.review(draft).clash;
      if (choice === "custom" && clash) {
        reject($("color-base"), "Text can’t be read on these backgrounds. Adjust them or undo your changes.");
      }
      // An edited palette is kept even when a built-in theme is chosen.
      return { theme: choice, palette: (clash ? saved : draft) || {}, file_icons: fileIcons };
    }
    return { html, start, result };
  }
  function settings(section = "") {
    const s = data.settings,
      look = appearance(s);
    modalBox(
      "settings",
      "Settings",
      "settings",
      `
      <div class="settings-panel" id="panel-general" role="tabpanel" aria-labelledby="tab-general">
      ${folderField(s.folder)}
      <div class="pref-grid">${numberSelect("concurrent", "Active downloads", 12, s.concurrent)}
        ${numberSelect("connections", "Connections per site", 16, s.connections)}
        ${numberSelect("retries", "Retries", 10, s.retries, 0)}</div>
      <p class="hint">Files from the same site share this maximum. On large downloads, Rill compares speeds and adjusts the number of connections as it goes.</p>
      ${toggle("auto-mirrors", "Find alternate download sources", "Check supported sites for matching copies when a download starts or resumes. Links you add yourself take priority.", s.auto_mirrors !== false)}
      <div><label class="lbl" for="cap">Speed limit <span>0 for unlimited</span></label>
        <div class="flex"><input id="cap" type="number" min="0" max="10485760" step="1" required value="${Math.round(s.limit / 1024)}">
          <span>KB/s</span></div>
        <p class="hint">Shared across direct transfers. Each torrent has its own allowance. Video pages use the limit set when they start.</p>
      </div>
      <div class="division"></div>
      ${toggle("torrent-upload", "Allow uploads for all active torrents", "Shares finished pieces with peers until each download finishes. Applies to current and future torrents.", s.torrent_upload)}
      <div id="torrent-cap-block"><label class="lbl" for="torrent-cap">Upload cap per torrent <span>0 for unlimited, or at least 16</span></label>
        <div class="flex"><input id="torrent-cap" type="number" min="0" max="1048576" step="1" value="${Math.round((s.torrent_limit ?? 262144) / 1024)}">
          <span>KB/s</span></div>
        <p class="hint">Changes apply to running torrents when you save.</p>
      </div>
      <div class="division"></div>
      ${toggle("auto", "Resume unfinished downloads on startup", "Manually paused files stay paused.", s.auto_resume)}
      ${toggle("tray-setting", mac ? "Use the menu bar" : "Use the system tray",
        !trayAvailable ? "No tray is available. Closing this window will quit " + appName + "."
          : window.rillPreview ? "Keep downloads running when the window closes."
          : "Start quietly for browser downloads and keep working when the window closes.", trayAvailable && s.tray)}
      ${toggle("notifications", "Download notifications", "Show one summary when a batch finishes, including any failures.", s.notifications !== false)}
      ${toggle("keep-awake", "Prevent sleep while downloading", "The display can still turn off. Paused or scheduled jobs allow sleep.", s.keep_awake)}
      </div>
      <div class="settings-panel" id="panel-routing" role="tabpanel" aria-labelledby="tab-routing" hidden></div>
      <div class="settings-panel" id="panel-appearance" role="tabpanel" aria-labelledby="tab-appearance" hidden>${look.html}</div>`,
      buttons("Save changes", "check", "primary", `<span class="grow code">${window.rillPreview ? "Rill Labs · Preview" : "Rill " + esc(data.version) + (window.rillInstalledLabs ? " · Labs" : "")}</span>`),
      true,
    );
    $("tray-setting").disabled = !trayAvailable;
    const tabs = document.createElement("div");
    tabs.className = "tabs";
    tabs.setAttribute("role", "tablist");
    tabs.ariaLabel = "Settings sections";
    const sections = [["general", "settings", "General"], ["appearance", "palette", "Appearance"], ["routing", "folder", "Folders"]];
    const names = sections.map(([id]) => id);
    tabs.innerHTML = sections
      .map(([id, icon, name]) => `<button role="tab" id="tab-${id}" aria-controls="panel-${id}">${label(icon, name, 15)}</button>`)
      .join("");
    dialog.querySelector(".dialog-header").after(tabs);
    const show = (name) => {
      for (const id of names) {
        const on = id === name;
        $("tab-" + id).setAttribute("aria-selected", String(on));
        $("tab-" + id).tabIndex = on ? 0 : -1;
        visible("panel-" + id, on);
      }
      dialog.querySelector(".dialog-main").scrollTop = 0;
      dialog.dataset.section = name;
    };
    for (const id of names) click("tab-" + id, () => show(id));
    tabs.onkeydown = (e) => {
      const i = names.indexOf(dialog.dataset.section);
      const next = { ArrowLeft: names[(i + names.length - 1) % names.length], Home: names[0],
        ArrowRight: names[(i + 1) % names.length], End: names.at(-1) }[e.key];
      if (!next) return;
      e.preventDefault();
      show(next);
      $("tab-" + next).focus();
    };
    const routing = RillRouting.mount($("panel-routing"), s.rules, {
      categories,
      chooseFolder: (folder) => rpc("choose_folder", { folder: folder || $("save-to").value }),
      show: () => show("routing"),
    });
    look.start();
    show(names.includes(section) ? section : "general");
    const upload = $("torrent-upload"),
      cap = $("torrent-cap");
    upload.onchange = () => visible("torrent-cap-block", upload.checked);
    upload.onchange();
    click("browse", browse);
    if (section === "limit") {
      $("cap").focus();
      $("cap").select();
    }
    if (section === "appearance") dialog.querySelector("input[name=theme]:checked").focus();
    // An error can name a field in the other section, so bring it into view.
    const reject = (field, message) => {
      show(field.closest("#panel-appearance") ? "appearance" : "general");
      field.focus();
      field.scrollIntoView({ block: "center" });
      throw new Error(message);
    };
    click("accept", () =>
      submit(async () => {
        if (!$("cap").checkValidity()) reject($("cap"), "Enter a whole number from 0 to 10,485,760 KB/s.");
        const rate = Number(cap.value);
        // A hidden cap keeps its saved value.
        if (upload.checked && (!cap.value || !cap.checkValidity() || (rate && rate < 16)))
          reject(cap, "Set the torrent upload cap to 0, or a whole number from 16 to 1,048,576 KB/s.");
        const theme = look.result(reject);
        await saveSettings({
          ...data.settings,
          folder: RillRouting.folderValue($("save-to").value),
          rules: routing.result(),
          limit: Number($("cap").value) * 1024,
          concurrent: Number($("concurrent").value),
          connections: Number($("connections").value),
          auto_mirrors: $("auto-mirrors").checked,
          retries: Number($("retries").value),
          auto_resume: $("auto").checked,
          tray: trayAvailable ? $("tray-setting").checked : s.tray,
          notifications: $("notifications").checked,
          keep_awake: $("keep-awake").checked,
          ...theme,
          torrent_upload: upload.checked,
          torrent_limit: upload.checked ? rate * 1024 : (s.torrent_limit ?? 262144),
        });
        toast("Settings saved");
      }),
    );
  }
  // INTEGRATIONS
  function browserSetup() {
    modalBox(
      "integrations",
      "Browser extension",
      "chrome",
      `
      ${links.store ? `<div class="box store-setup">
        <div class="flex">
          <div class="grow"><strong class="subheading">Chrome Web Store</strong>
            <p>Enable the bridge and open the listing. Confirm in Chrome. If the listing is unavailable, use the bundled extension below.</p>
          </div>
          <button class="primary" id="install-extension">${label("external", "Install Chrome extension")}</button>
        </div>
        ${links.connected ? '<p class="hint">Use one copy of Rill at a time. Disable the unpacked copy when switching to the Store version.</p>' : ""}
      </div>` : ""}
      <div class="box">
        <div class="flex">
          <div class="grow"><strong class="subheading" id="bridge-heading">${links.connected ? "Extension detected" : "Connect your browser"}</strong>
            <p id="setup-status" role="status">${links.connected
              ? "The bundled extension updates automatically when idle. Older copies may need Reload once on the extensions page."
              : "For Chrome and Helium, setup enables the bridge, copies the extensions page address and shows the folder in " + manager + "."}</p>
          </div>
          <button class="${links.store ? "secondary" : "primary"}" id="setup-chrome">${label("chrome", links.connected ? "Set up again" : "Set up Chrome")}</button>
        </div>
        <button class="textlink" id="setup-edge">Set up Edge instead</button>
      </div>
      <div id="browser-steps"${links.connected && links.extension ? " hidden" : ""}>
      <div class="step"><b>1</b><div class="grow">
        <strong>Paste the address into your browser</strong>
        <p>Press <kbd>${shortcut("Ctrl L")}</kbd>, then <kbd>${shortcut("Ctrl V")}</kbd> and <kbd>Enter</kbd>. Turn on <bdi>Developer mode</bdi>.</p>
      </div></div>
      <div class="step"><b>2</b><div class="grow">
        <strong>Drag the selected folder onto the page</strong>
        <p>Open Rill in the toolbar and look for <bdi>Connected</bdi>. Download takeover starts enabled.</p>
        <details class="manual-setup"><summary>Use Load unpacked instead</summary>
          <p>Open <code>chrome://extensions</code> or <code>edge://extensions</code>. In Developer mode, choose <bdi>Load unpacked</bdi> and paste this path.</p>
          <div class="flex"><code class="grow">${esc(links.extension || "Install the complete Rill package.")}</code>
          <button class="secondary" id="copy-folder">${label("copy", "Copy path")}</button></div>
        </details>
      </div></div>
      </div>
      <div class="division"></div>
      ${toggle("bridge", "Enable browser integration", "Let the extension send downloads to Rill on this account.", links.native)}
      ${toggle("protocol", "Enable rill:// links", "Optional fallback for sending a link to the desktop dialog.", links.protocol)}
      <p class="hint">The extension sends download addresses without copying your cookies. Sign-in-only and protected media are unsupported.</p>`,
      `<span class="grow hint">${links.media ? "Media tools ready" : "Media tools missing"}</span>` +
        doneButton,
      true,
    );
    const chrome = $("setup-chrome"), edge = $("setup-edge"), bridge = $("bridge");
    const store = $("install-extension");
    if (store) click("install-extension", async () => {
      store.disabled = chrome.disabled = edge.disabled = bridge.disabled = true;
      visible("dialog-error", false);
      try {
        await rpc("install_extension");
        if (store.isConnected) text($("setup-status"), "Choose Add to Chrome in the Store. If the listing is unavailable, use Set up Chrome.");
      } finally {
        await integration();
        bridge.checked = !!links.native;
        bridge.disabled = store.disabled = false;
        chrome.disabled = edge.disabled = !links.extension;
      }
    });
    const setup = async (useEdge) => {
      visible("browser-steps", true);
      if (store) store.disabled = true;
      chrome.disabled = edge.disabled = bridge.disabled = $("copy-folder").disabled = true;
      const status = $("setup-status"), copyFolder = $("copy-folder");
      text(status, "Preparing browser setup…");
      visible("dialog-error", false);
      try {
        await rpc("setup_browser", { edge: useEdge });
        if (chrome.isConnected)
          text(status, (useEdge ? "edge" : "chrome") + "://extensions copied. Paste it in the address bar, then drag the extension folder from " + manager + ".");
      } catch (error) {
        text(status, "Try again or use Load unpacked below.");
        throw error;
      } finally {
        if (store) store.disabled = false;
        chrome.disabled = edge.disabled = bridge.disabled = copyFolder.disabled = false;
        await integration();
        bridge.checked = !!links.native;
      }
    };
    click("setup-chrome", () => setup(false));
    click("setup-edge", () => setup(true));
    click("copy-folder", () => copied("copy-folder", links.extension));
    chrome.disabled = edge.disabled = $("copy-folder").disabled = !links.extension;
    if (!links.extension) {
      text($("setup-status"), "The extension folder is missing. Install the complete Rill package, then reopen this panel.");
    }
    for (const [id, kind] of [
      ["bridge", "native"],
      ["protocol", "protocol"],
    ]) {
      const el = $(id);
      el.onchange = () =>
        run(async () => {
          el.disabled = true;
          visible("dialog-error", false);
          try {
            links = await rpc("integration", { kind, enabled: el.checked });
            await integration();
          } finally {
            el.disabled = false;
            el.checked = !!links[kind];
          }
        });
    }
  }
  function details(j) {
    if (!j) return;
    const id = j.id;
    const done = j.status === "completed";
    const torrent = !!j.torrent;
    modalBox(
      "details",
      "Download details",
      "info",
      `
      <div class="flex"><div class="file-badge" data-kind="${esc(j.category)}"></div>
        <div class="grow"><div class="detail-name" dir="auto" id="detail-name"></div><p>${esc(source(j))}</p></div>
        ${linksOf([j]).length ? `<button class="secondary" id="copy-link">${label("link", torrent ? "Copy magnet" : "Copy link")}</button>` : ""}
      </div>
      <div id="detail-box" class="box">
        <div class="flex"><strong class="grow subheading" id="detail-status"></strong><span id="detail-progress"></span></div>
        <div class="parts" id="parts"></div><p class="hint" id="detail-meter"></p>
        <div class="error-text" id="detail-error"></div>
        <button class="textlink" id="renew-link" hidden>${label("link", renewTitle(j))}</button>
      </div>
      <dl class="detail-grid">
        <dt>Save folder</dt><dd>${esc(j.folder)}</dd>
        <dt>Added</dt><dd>${esc(fmt.date(j.created))}</dd>
        <dt>Transfer</dt><dd id="detail-mode"></dd>
        ${j.deadline ? `<dt>Finish by</dt><dd>${esc(fmt.date(j.deadline))}</dd>` : ""}
        ${j.fusion ? '<dt>Fusion</dt><dd id="detail-fusion"></dd>' : ""}
        <dt id="detail-rate-label" hidden>File limit</dt><dd id="detail-rate-value" hidden><button class="textlink" id="detail-rate"></button></dd>
        ${torrent ? '<dt>Uploaded</dt><dd id="detail-upload"></dd>' : ""}
        <dt id="detail-time-kind"></dt><dd id="detail-time"></dd>
        ${torrent ? `<dt>Info hash</dt><dd class="code">${esc(j.torrent.hash)}</dd>` : ""}
        <dt>SHA-256</dt><dd><span id="sha" class="code"></span><button class="textlink" id="verify">${label("shield", "Calculate checksum")}</button></dd>
      </dl>`,
      `<button class="soft" id="reveal">${label("folderopen", "Show in folder")}</button><span class="grow"></span>
        <button class="secondary" id="instant-play" hidden>${label("play", "Instant Play")}</button>
        <button class="secondary" id="cancel">Close</button>
        <button class="primary" id="detail-main">${label(done ? "external" : "pause", done ? "Open file" : "Pause")}</button>`,
      true,
    );
    let checking = false,
      hash = "";
    refreshDialog = () => {
      const j = one(id);
      if (!j) {
        dismiss();
        return;
      }
      const done = j.status === "completed";
      text($("detail-name"), j.name);
      if ($("copy-link") && j.torrent?.private) $("copy-link").remove();
      $("detail-box").dataset.status = j.status;
      const badge = dialog.querySelector(".file-badge");
      RillFiles.paint(badge, j);
      updateBadge(badge, j);
      text($("detail-status"), fmt.phase(j, t) + (j.status === "downloading" ? " · " + fmt.speed(j.speed) : ""));
      text($("detail-progress"), done ? "100%" : fmt.percent(j.done, j.total));
      if (j.fusion && $("detail-fusion")) text($("detail-fusion"), fmt.bytes(j.fusion.reused) + " local · " + fmt.bytes(j.fusion.peers) + " from peers");
      let ratios = j.parts.length ? j.parts : [done ? 1 : j.total ? j.done / j.total : 0];
      if (ratios.length > 48) {
        const group = Math.ceil(ratios.length / 48);
        const merged = [];
        for (let i = 0; i < ratios.length; i += group) {
          const part = ratios.slice(i, i + group);
          merged.push(part.reduce((s, a) => s + a, 0) / part.length);
        }
        ratios = merged;
      }
      const parts = $("parts");
      if (parts.children.length !== ratios.length) {
        parts.replaceChildren(...ratios.map(() => {
          const cell = document.createElement("div");
          cell.append(document.createElement("div"));
          return cell;
        }));
      }
      ratios.forEach((n, i) => {
        parts.children[i].firstElementChild.style.width = (Math.min(1, Math.max(0, Number(n))) * 100).toFixed(2) + "%";
      });
      const meter = [
        fmt.bytes(j.done) + (j.total != null ? " of " + fmt.bytes(j.total) : ""),
        j.connections > 0 && j.quality == null
          ? plural(j.connections, j.torrent ? "peer" : "connection")
          : "",
        j.retry_at && j.note === "Waiting to retry" ? "Retry at " + fmt.date(j.retry_at) : j.note,
      ].filter(Boolean);
      text($("detail-meter"), meter.join(" · "));
      text($("detail-error"), j.error);
      visible("renew-link", canRenew(j));
      visible("detail-rate-label", canLimit(j));
      visible("detail-rate-value", canLimit(j));
      text($("detail-rate"), j.speed_limit ? fmt.speed(j.speed_limit) + " · Change" : "Set speed limit");
      if (j.torrent)
        text(
          $("detail-upload"),
          fmt.bytes(j.torrent.uploaded) +
            (!done && j.torrent.up_speed ? " · " + fmt.speed(j.torrent.up_speed) : "") +
            (!done && !data.settings.torrent_upload ? " · Uploading is off" : ""),
        );
      const mode = j.torrent
        ? [
            "BitTorrent",
            j.torrent.files > 0 && (j.torrent.available > j.torrent.files
              ? j.torrent.files + " of " + plural(j.torrent.available, "file") : plural(j.torrent.files, "file")),
            j.torrent.private && "Private torrent",
          ]
            .filter(Boolean)
            .join(" · ")
        : j.quality
        ? qualityLabel(j.quality) +
          (j.media_height && j.quality !== "audio" ? " · " + j.media_height + "p source" : "")
        : j.zip
          ? "Selected ZIP file"
        : j.resumable || canRenew(j)
          ? "Resumable HTTP transfer"
          : done || j.status === "queued"
            ? "Direct download"
            : "Single stream · restarts from the beginning";
      text($("detail-mode"), [
        mode,
        j.matched_mirrors ? plural(j.matched_mirrors, j.mirrors?.length ? "matching mirror" : "automatic mirror") : "",
        j.assists ? plural(j.assists, "range split") : "",
        j.renewal ? "Link refreshed" : "",
      ].filter(Boolean).join(" · "));
      text($("detail-time-kind"), done ? "Finished" : j.scheduled ? "Scheduled" : "Time left");
      text(
        $("detail-time"),
        done ? fmt.date(j.finished) : j.scheduled ? fmt.date(j.scheduled) :
          fmt.etaRange(j, data.performance) || fmt.duration(j.eta),
      );
      text($("sha"), hash || j.sha256 || (j.expected ? "Expected " + j.expected : done ? "" : "—"));
      const folder = !!j.torrent?.multi;
      $("sha").parentElement.hidden = $("sha").parentElement.previousElementSibling.hidden = folder;
      visible("reveal", !(done && folder));
      visible("instant-play", instantPlayable(j));
      visible("verify", done && !hash && !j.sha256);
      $("verify").disabled = checking;
      const b = $("detail-main");
      b.disabled = j.status === "pausing";
      if (b.dataset.status !== j.status) {
        b.dataset.status = j.status;
        b.innerHTML = done
          ? playable(j)
            ? label("play", "Play in Rill")
            : folder
              ? label("folderopen", "Show folder")
              : torrentFile(j)
                ? label("magnet", "Add torrent")
                : label("external", "Open file")
          : resumable(j)
            ? label(
                "play",
                j.status === "failed" ? "Retry" : j.status === "scheduled" ? "Start now" : "Resume",
              )
            : label("pause", "Pause");
      }
    };
    refreshDialog();
    click("detail-rate", () => {
      const job = one(id);
      if (job && canLimit(job)) fileLimit([job]);
    });
    click("renew-link", () => {
      const job = one(id);
      if (job && canRenew(job)) renewLink(job);
    });
    click("instant-play", () => {
      const job = one(id);
      if (job) play(job);
    });
    click("detail-main", async () => {
      const job = one(id);
      if (!job) return dismiss();
      if (job.status === "completed") {
        if (playable(job)) play(job);
        else if (job.torrent?.multi) await rpc("reveal", { job: id });
        else if (torrentFile(job)) await readTorrent(job);
        else confirmOpen(job);
        return;
      }
      await mainAction(job);
    });
    click("verify", async () => {
      const el = $("verify");
      checking = el.disabled = true;
      text(el, "Calculating…");
      try {
        hash = await rpc("verify", { job: id });
      } finally {
        checking = false;
        if (el.isConnected) {
          text(el, "Calculate checksum");
          refreshDialog?.();
        }
      }
    });
    if ($("copy-link")) click("copy-link", () => copied("copy-link", j.url));
    click("reveal", () => rpc("reveal", { job: id }));
  }
  function keys(e) {
    if (e.isComposing) return;
    const key = e.key.toLowerCase(),
      ctrl = e.ctrlKey || e.metaKey;
    const take = (fn) => {
      e.preventDefault();
      run(fn);
    };
    if (!$("types").hidden) {
      if (key === "tab") closeTypes();
      else if (key === "escape") return take(() => closeTypes(true));
      else if (["arrowup", "arrowdown", "home", "end"].includes(key)) return take(() => {
        const items = $$("#types button").filter(b => !b.hidden);
        const i = items.indexOf(document.activeElement) + (key === "arrowdown" ? 1 : -1);
        items[key === "home" ? 0 : key === "end" ? items.length - 1 : (i + items.length) % items.length]?.focus();
      });
      else return;
    }
    if (!menu.hidden) {
      if (["escape", "tab"].includes(key)) return take(() => closeMenu(true));
      if (["arrowdown", "arrowup", "home", "end"].includes(key))
        return take(() => {
          const items = $$("#menu button:enabled");
          const i = items.indexOf(document.activeElement) + (key === "arrowdown" ? 1 : -1);
          items[
            key === "home" ? 0 : key === "end" ? items.length - 1 : (i + items.length) % items.length
          ]?.focus();
        });
      return;
    }
    if (dialog.open) {
      if (
        key === "enter" &&
        $("accept") &&
        (ctrl ||
          (e.target.matches("input:not([type=color]),textarea") &&
            !e.shiftKey &&
            (!e.target.matches("textarea") || !e.target.value.includes("\n"))))
      )
        return take(() => $("accept").click());
      return;
    }
    if (ctrl && key === "f")
      return take(() => {
        $("search").focus();
        $("search").select();
      });
    if (key === "escape") {
      if (filter.search) search("");
      else if (document.activeElement === $("search")) $("search").blur();
      else selectAll(false);
      return;
    }
    if (editable(e.target)) return;
    // Inspecting a row doesn't check it. Keep single-file shortcuts available
    // while that row has keyboard focus, without targeting a hidden selection.
    const row = e.target.closest(".item");
    const focused = row && one(row.dataset.id);
    const targets = () => selected.size ? current() : focused ? [focused] : [];
    if (ctrl) {
      if (key === "n") return take(() => add());
      if (key === "v") return take(() => pasteLink());
      if (key === "o") return take(() => loadList());
      if (key === "a") return take(() => selectAll(true));
      if (key === ",") return take(() => settings());
      if (key === "q") return take(quit);
      if (key === "c" && (selected.size || focused) && !window.getSelection()?.toString())
        return take(() => {
          const links = linksOf(targets());
          return links.length ? copy(links.join("\n")) : toast("This torrent has no link to copy.");
        });
    }
    if (key === "?") return take(shortcuts);
    if ((key === "delete" || (mac && key === "backspace")) && (selected.size || focused))
      return take(() => confirmRemove(targets()));
    if (key === "enter" && row && !e.target.closest("button"))
      return take(() => details(one(row.dataset.id)));
    if (key === " " && !e.target.closest("button,input")) {
      if (ctrl && focused) return take(() => choose(focused.id, e, true));
      if (selected.size || focused) return take(() => {
        const jobs = targets();
        const pause = jobs.some(j => active(j) || j.status === "queued");
        if (pause || jobs.some(resumable)) return act(pause ? "pause" : "resume", jobs.map(j => j.id));
      });
    }
    if (key === "f10" && e.shiftKey && row) return take(() => jobMenu(one(row.dataset.id), row));
    if (["arrowdown", "arrowup"].includes(key) && shown.length) {
      const down = key === "arrowdown";
      if (e.altKey && (selected.size || focused))
        return take(() => act(down ? "down" : "up", targets().map(j => j.id)));
      return take(() => {
        const i = shown.findIndex((j) => j.id === (row?.dataset.id || anchor));
        const j = shown[i < 0 ? 0 : Math.max(0, Math.min(shown.length - 1, i + (down ? 1 : -1)))];
        choose(j.id, e);
        rowFor(j.id)?.scrollIntoView({ block: "nearest" });
      });
    }
  }
  document.addEventListener("keydown", keys);
  if (mac) {
    // The native Edit menu can deliver paste directly to WebKit, without
    // first sending Command-V to the document. Leave text fields untouched.
    document.addEventListener("paste", e => {
      if (e.defaultPrevented || dialog.open || mini.active || editable(e.target)) return;
      e.preventDefault();
      run(() => pasteLink(e.clipboardData?.getData("text/plain")));
    });
  }
  document.addEventListener("pointerdown", (e) => {
    if (!e.target.closest(".type-filter")) closeTypes();
    if (!menu.hidden && !menu.contains(e.target) && !menuOpener?.contains(e.target)) closeMenu();
  });
  document.addEventListener("contextmenu", (e) => {
    if (!editable(e.target)) e.preventDefault();
  });
  let draggingMedia = false;
  document.addEventListener("dragstart", (e) => {
    const source = e.target.closest('.file[draggable="true"], .inspect-title[draggable="true"]');
    if (!source) return;
    // Use Chromium's drag threshold, then hand the gesture to Windows.
    // Never put a download URL or local path in the WebView's DataTransfer.
    e.preventDefault();
    const job = one(source.closest(".item, #inspector")?.dataset.id);
    if (!e.isTrusted || draggingMedia || dialog.open || e.ctrlKey || e.metaKey || e.shiftKey ||
        e.altKey || !canDragMedia(job)) return;
    draggingMedia = true;
    run(async () => {
      try {
        await rpc("drag_media", { job: job.id });
      } finally {
        draggingMedia = false;
      }
    });
  });
  document.addEventListener("dragover", (e) => {
    e.preventDefault();
    if (draggingMedia || e.dataTransfer.types.includes("Files")) return;
    if (!dialog.open && e.dataTransfer.types.some((t) => t === "text/plain" || t === "text/uri-list")) {
      e.dataTransfer.dropEffect = "copy";
      visible("drop", true);
    }
  });
  document.addEventListener("dragleave", (e) => {
    if (!e.relatedTarget) visible("drop", false);
  });
  document.addEventListener("drop", (e) => {
    e.preventDefault();
    visible("drop", false);
    if (draggingMedia || e.dataTransfer.types.includes("Files")) return;
    const raw = e.dataTransfer.getData("text/uri-list") || e.dataTransfer.getData("text/plain");
    if (raw.trim()) window.rill.prefill(raw.trim());
  });
  dialog.addEventListener("cancel", (e) => {
    e.preventDefault();
    dismiss();
  });
  dialog.addEventListener("click", (e) => {
    if (e.target !== dialog) return;
    const r = dialog.getBoundingClientRect();
    if (
      (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) &&
      !["add", "settings"].includes(modal)
    )
      dismiss();
  });
  window.addEventListener("resize", () => { closeMenu(); closeTypes(); });
  window.addEventListener("blur", () => {
    closeMenu();
    closeTypes();
    visible("drop", false);
  });
  initChrome();
  send({ cmd: "ready" });
  run(integration);
  window.addEventListener("focus", () => {
    if (!window.rillPreview && (modal === "integrations" || (!links.connected && !dialog.open))) run(integration);
  });
})();
