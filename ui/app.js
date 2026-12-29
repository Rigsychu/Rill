(() => {
  "use strict";
  const $ = (id) => document.getElementById(id);
  const $$ = (selector) => [...document.querySelectorAll(selector)];
  const esc = (v) =>
    String(v ?? "").replace(
      /[&<>"']/g,
      (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c],
    );
  const label = (name, text, size = 16) => ico(name, size) + esc(text);
  const hot = (name, key) => esc(name) + `<kbd>${esc(key)}</kbd>`;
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
  // A finished download that is itself a .torrent file can be handed back to Rill.
  const torrentFile = (j) => j.status === "completed" && !j.torrent && /\.torrent$/i.test(j.name);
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
    ["Checking saved pieces", "Checking files"],
  ]);
  const t = {
    connecting: "Connecting",
    downloading: "Downloading",
    queued: "Queued",
    scheduled: "Scheduled",
    verifying: "Finishing",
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
  const graph = new SpeedGraph($("graph"));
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
  async function refresh() {
    receive(await rpc("snapshot"));
  }
  async function integration() {
    links = await rpc("integrations");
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
      if (rerender) render();
      else {
        for (const v of state.updates) if (rows.has(v.id)) updateRow(rows.get(v.id), v);
        updateMeter(state.updates);
      }
      refreshDialog?.();
      return;
    }
    if (!state.jobs) return;
    data = state;
    byId = new Map(data.jobs.map((j) => [j.id, j]));
    applyTheme();
    render();
    refreshDialog?.();
  }
  // Settings previews an unsaved choice. State updates keep showing it until
  // the dialog closes, which always returns to what is saved.
  function applyTheme() {
    const { theme, palette } = preview || data.settings;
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
    selected.clear();
    anchor = null;
    $("rows").scrollTop = 0;
    render();
  };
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
    refresh() {
      run(refresh);
    },
    prefill(raw) {
      // Rill may deliver several waiting links at once. Each magnet needs its own form.
      const lines = raw.split(/\r?\n/);
      const magnets = lines.filter(hasMagnet);
      const rest = lines.filter((line) => !hasMagnet(line));
      const plain = rest.some((line) => line.trim() && !line.trim().startsWith("#"));
      incoming(...(plain || !magnets.length ? [rest.join("\n")] : []), ...magnets);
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
    const separate = (item) => typeof item !== "string" || hasMagnet(item);
    let item = pending.shift();
    if (!separate(item)) {
      item = [item, ...pending.filter((v) => !separate(v))].join("\n");
      pending = pending.filter(separate);
    }
    add(item);
  }
  function showWaiting() {
    if ($("dialog-wait")) visible("dialog-wait", dialog.open && pending.length > 0);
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
    $$("[data-icon]").forEach((e) => (e.innerHTML = ico(e.dataset.icon, +e.dataset.size || 18)));
    $$("[data-window]").forEach(
      (btn) => (btn.onclick = () => send({ cmd: "window", action: btn.dataset.window })),
    );
    for (const edge of ["n", "s", "e", "w", "ne", "nw", "se", "sw"]) {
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
    if (!CSS.supports("app-region", "drag"))
      $$(".drag").forEach((el) => {
        el.onmousedown = (e) => {
          if (!e.button) send({ cmd: "window", action: e.detail === 2 ? "maximize" : "drag" });
        };
      });
    for (const [key, name] of Object.entries(views)) {
      const b = document.createElement("button");
      b.dataset.view = key;
      b.innerHTML = label(key === "scheduled" ? "clock" : key, name) + "<span></span>";
      b.onclick = () => go(key);
      $("library").append(b);
    }
    for (const [key, name] of Object.entries(categories)) {
      const b = document.createElement("button");
      b.dataset.kind = key;
      b.innerHTML = label(key, name, 17) + "<span></span>";
      b.onclick = () => go("all", filter.category === key ? "all" : key);
      $("types").append(b);
    }
    click("categories", () => {
      $("types").hidden = !$("types").hidden;
      $("categories").setAttribute("aria-expanded", String(!$("types").hidden));
    });
    $("search").oninput = (e) => {
      filter.search = e.target.value;
      render();
    };
    click("unsearch", () => {
      filter.search = $("search").value = "";
      render();
      $("search").focus();
    });
    $$("[data-sort]").forEach((b) => (b.onclick = () => sortBy(b.dataset.sort)));
    click("new", () => add());
    click("import-links", loadList);
    click("restore", () => act("restore", []));
    click("settings", () => settings());
    click("integrations", () => browserSetup());
    click("connect-button", () => browserSetup());
    click("dismiss", () => {
      dismissed = true;
      visible("connect", false);
    });
    click("options", () => options());
    click("sort", () => sorting());
    click("limit", () => limitMenu());
    click("folder", () => rpc("open_downloads"));
    click("resume", () => act(selected.size ? "resume" : "resume_all"));
    click("pause", () => act(selected.size ? "pause" : "pause_all"));
    click("remove", () => confirmRemove(current()));
    $("all").onchange = () => selectAll($("all").checked);
    systemLight.onchange = () => {
      applyTheme();
      graph.draw();
    };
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
    const range = e.shiftKey && anchor && shown.some((j) => j.id === anchor);
    if (range) {
      const bounds = [shown.findIndex((j) => j.id === anchor), shown.findIndex((j) => j.id === id)].sort(
        (a, b) => a - b,
      );
      if (!e.ctrlKey) selected.clear();
      shown.slice(bounds[0], bounds[1] + 1).forEach((j) => selected.add(j.id));
    } else {
      const was = selected.has(id);
      if (!e.ctrlKey && !toggle) selected.clear();
      if (was && (e.ctrlKey || toggle)) selected.delete(id);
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
      if (e.target.closest(".file") && !e.ctrlKey && !e.shiftKey) {
        choose(id, e);
        details(j);
        return;
      }
      choose(id, e, !!e.target.closest(".checkcell"));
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
    q("input").checked = checked;
    q("input").ariaLabel = "Select " + j.name;
    if (row.dataset.kind !== j.category) {
      row.dataset.kind = j.category;
      q(".file-badge").innerHTML = ico(j.category, 19);
    }
    text(q(".file-name"), j.name);
    text(
      q(".host"),
      source(j) + (j.torrent && active(j) && j.connections ? " · " + plural(j.connections, "peer") : ""),
    );
    q(".file").title = j.name + " · View details";
    text(q(".amount"), fmt.bytes(j.total));
    text(q(".rate"), j.status === "downloading" ? fmt.speed(j.speed) : "—");
    text(q(".time"), j.status === "downloading" && j.eta ? fmt.duration(j.eta) : "—");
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
            ? ["play", "Start now"]
            : ["pause", "Pause"];
      main.innerHTML = ico(icon, finished ? 17 : 15);
      main.ariaLabel = main.title = title;
      main.disabled = false;
    }
    const statusText =
      j.note === "Waiting for network"
        ? "Offline"
        : j.status === "verifying" && j.expected
          ? "Verifying"
          : (j.torrent && active(j) && torrentPhases.get(j.note)) || t[j.status];
    const showProgress = !finished && !failed && j.status !== "queued" && j.status !== "scheduled";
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
      j.error || j.note || (j.scheduled ? fmt.date(j.scheduled) : statusText + " · " + fmt.bytes(j.done));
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
    list.style.setProperty("--above", start * step + "px");
    list.style.setProperty("--below", (shown.length - end) * step + "px");
    const slice = shown.slice(start, end);
    const ids = new Set(slice.map((j) => j.id));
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
    const { jobs, settings } = data,
      counts = RillList.counts(jobs);
    if (!jobs.length) {
      filter.category = "all";
      filter.search = $("search").value = "";
    }
    document.body.classList.toggle("fresh", !jobs.length);
    visible("import-links", !jobs.length);
    visible("sort", jobs.length > 1);
    visible("columns", !!jobs.length);
    const first = byId.get(data.focus);
    visible("priority", !!first);
    if (first) text($("priority-name"), first.name);
    shown = RillList.filter(jobs, filter);
    const ids = new Set(shown.map((j) => j.id));
    for (const id of selected) if (!ids.has(id)) selected.delete(id);
    const title = filter.category === "all" ? views[filter.view] : categories[filter.category];
    text($("heading"), title);
    text($("count"), shown.length);
    visible("unsearch", !!filter.search);
    $$("[data-view]").forEach((b) => {
      b.setAttribute("aria-current", filter.view === b.dataset.view && filter.category === "all");
      text(b.querySelector("span"), counts[b.dataset.view] || "");
    });
    const byType = {};
    jobs.forEach((j) => (byType[j.category] = (byType[j.category] || 0) + 1));
    $$("#types button").forEach((b) => {
      b.setAttribute("aria-current", filter.category === b.dataset.kind);
      b.hidden = !byType[b.dataset.kind] && filter.category !== b.dataset.kind;
      text(b.querySelector("span"), byType[b.dataset.kind] || "");
    });
    const chosen = current(),
      bulk = chosen.length > 0;
    text($("selected"), bulk ? chosen.length + " selected" : "");
    $("resume").disabled = !(bulk ? chosen.some(resumable) : counts.paused);
    $("pause").disabled = !(bulk ? chosen.some(pausable) : counts.active || counts.queued);
    $("remove").disabled = !bulk;
    for (const id of ["pause", "resume", "remove"]) visible(id, !$(id).disabled);
    text($("resume").lastChild, bulk ? "Resume" : "Resume all");
    text($("pause").lastChild, bulk ? "Pause" : "Pause all");
    text($("sort").querySelector("span"), sorts[filter.sort]);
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
      limit ? fmt.speed(limit) + (until ? " · " + until : "") : "Unlimited",
    );
    $("limit").title = until ? "Temporary limit until " + until : "Direct download speed limit";
    $("limit").classList.toggle("temporary", !!until);
    text(
      $("folder").querySelector("span"),
      settings.folder.split(/[\\/]/).filter(Boolean).pop() || "Downloads",
    );
    $("folder").title = "Open " + settings.folder;
  }
  function updateMeter(jobs) {
    const rate = jobs.reduce((s, j) => s + (j.speed || 0), 0);
    const formatted = fmt.speed(rate);
    if (!document.hidden && (rate || $("speed").textContent !== formatted)) graph.push(rate);
    text($("speed"), formatted);
    text($("free"), data.free == null ? "Space unknown" : fmt.bytes(data.free) + " free");
  }
  function empty(title) {
    const fresh = filter.view === "all" && filter.category === "all" && !filter.search;
    const search = !!filter.search;
    visible("empty-art", fresh);
    visible("empty-symbol", !fresh);
    visible("connect", fresh && !links.connected && !dismissed);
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
    const changed = await rpc("action", { action, ids });
    if (changed === 0) toast("The queue already changed. Check the current status.");
    if (["top", "up", "down"].includes(action)) {
      filter.sort = "queue";
      filter.desc = false;
    }
    if (["clear_completed", "remove"].includes(action)) selected.clear();
    await refresh();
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
      b.innerHTML = label(checked ? "check" : icon, name, 16) + (key ? `<kbd>${esc(key)}</kbd>` : "");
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
  function options() {
    const links = linksOf(shown);
    showMenu($("options"), [
      ["magnet", "Open torrent file", openTorrent],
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
      ["shortcuts", "Keyboard shortcuts", shortcuts, false, "?"],
      ["power", "Quit Rill", quit, false, "Ctrl Q"],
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
      if (jobs.some(pausable)) items.push(["pause", "Pause", () => act("pause", ids)]);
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
    if (!group && (!j.torrent || (done && links.length))) items.push(["refresh", done ? "Download again" : "Add a copy", () => add(j.url, j.quality)]);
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
    refreshDialog = addForm = null;
    modal = "";
    dialog.close();
    dialog.replaceChildren();
    beforeDialog?.focus({ preventScroll: true });
    beforeDialog = null;
    if (pending.length) queueMicrotask(nextPending);
  }
  function modalBox(type, title, icon, body, buttons, wide = false) {
    closeMenu();
    stopPlayback();
    endPreview();
    if (!dialog.open) beforeDialog = document.activeElement;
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
    const video = /\.(mp4|m4v|webm)$/i.test(j.name);
    const tag = video ? "video" : "audio";
    modalBox(
      "player", j.name, "play",
      `<${tag} id="player" controls playsinline controlslist="nodownload" aria-label="${esc(j.name)}"></${tag}>
       <p id="play-error" role="alert" hidden>Rill couldn’t play this file. It may have moved or use an unsupported codec. Choose another player with Open with…</p>`,
      `<button class="soft" id="reveal">${label("folderopen","Show in folder")}</button><span class="grow"></span>
       <button class="secondary" id="external-open">${label("external","Open with…")}</button>` + doneButton, true,
    );
    click("reveal", () => rpc("reveal", { job: j.id }));
    click("external-open", () => confirmOpen(j, true));
    const player = $("player");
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
    if (choosing.has(j.id)) return toast("The Windows app chooser is already open.");
    const waiting = opening.get(j.id);
    choose ||= !!waiting;
    const warning = (j.note ? "\n\n" + j.note : "") + "\n\nOnly open files from sources you trust.";
    const prompt = choose
      ? `Choose an app for “${j.name}”?` +
        (waiting ? "\n\nCheck for a security prompt first. Windows may still open the file in the original app." : "")
      : `Checking which app opens “${j.name}”…`;
    modalBox(
      "confirm", waiting ? "Waiting for Windows" : failed ? "Windows couldn’t open this file" : "Open downloaded file", "external",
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
          if (one(j.id)) toast("Waiting for Windows. Check for a security prompt or right-click the file and choose Open with…");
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
      mpcHc = app?.mpcHc === true;
      const name = mpcHc ? "MPC-HC (Media Player Classic)" : "its default Windows app";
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
      "Quit Rill",
      "Active transfers will stop. Scheduled downloads need Rill running to start on time.",
      "Quit Rill",
      "power",
      exit,
    );
  }
  function shortcuts() {
    const pairs = [
      ["New download", "Ctrl N"],
      ["Paste links", "Ctrl V"],
      ["Import text file", "Ctrl O"],
      ["Search downloads", "Ctrl F"],
      ["Select all visible rows", "Ctrl A"],
      ["Move through downloads", "↑  ↓"],
      ["Extend selection", "Shift ↑  ↓"],
      ["Pause or resume selection", "Space"],
      ["View details", "Enter"],
      ["Move in queue", "Alt ↑  ↓"],
      ["Remove from list", "Delete"],
      ["Settings", "Ctrl ,"],
      ["Quit Rill", "Ctrl Q"],
    ];
    modalBox(
      "shortcuts",
      "Keyboard shortcuts",
      "shortcuts",
      `<div class="keys">${pairs.map(([s, key]) => `<span>${s}</span><kbd>${key}</kbd>`).join("")}</div>`,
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
    if (dir) target.value = dir;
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
    const items = heights?.length ? heights : heightPresets;
    const select = $("quality");
    select.replaceChildren(
      new Option("Best available", "best"),
      ...items.map((n) => new Option((heights?.length ? "" : "Up to ") + n + "p", "height:" + n)),
      new Option("Audio only · M4A", "audio"),
      new Option("Animated GIF · Up to 2 min", "gif"),
    );
    selectResolution(select, pick ?? "best", items);
  }
  async function pasteLink() {
    let raw = "";
    try {
      raw = await rpc("paste");
    } catch {}
    if (!/^(https?:\/\/|magnet:)/im.test(raw.trim())) {
      add();
      fail("Copy a download or magnet link first, or enter it above.");
      return;
    }
    add(raw.trim());
  }
  async function loadList() {
    const list = await rpc("import");
    if (list) add(list);
  }
  function localDate(d) {
    return new Date(d.getTime() - 60000 * d.getTimezoneOffset()).toISOString().slice(0, 16);
  }
  // BitTorrent v1 hashes are 40 hex digits or 32 Base32 characters.
  function readMagnet(raw) {
    try {
      const params = [...new URL(raw).searchParams];
      return {
        name: params.find(([key]) => key === "dn")?.[1].trim() || "",
        v1: params.some(
          ([key, value]) =>
            /^xt(\.\d+)?$/i.test(key) && /^urn:btih:([a-f\d]{40}|[a-z2-7]{32})$/i.test(value),
        ),
      };
    } catch {
      return { name: "", v1: false };
    }
  }
  const oneMagnet = "Add magnet links one at a time, without other links.";
  const v1Only = "This magnet link is incomplete or isn’t BitTorrent v1.";
  function uploadHint() {
    const cap = data.settings.torrent_limit ?? 262144;
    return cap
      ? `Applies to all torrents. Each can upload up to ${fmt.speed(cap)} until it finishes.`
      : "Applies to all torrents. Each can upload without a speed cap until it finishes.";
  }
  function add(initial = "", quality = "best") {
    let torrent = null;
    modalBox(
      "add",
      "New download",
      "download",
      `
      <div id="link-block"><div class="lbl"><label for="urls">Download links</label>
        <div class="flex"><button class="textlink" id="pick-torrent">${label("magnet", "Torrent file", 14)}</button><button class="textlink" id="from-file">${label("import", "Import", 14)}</button><button class="textlink" id="paste">${label("paste", "Paste", 14)}</button></div></div>
        <textarea id="urls" autofocus rows="3" placeholder="Paste a URL or magnet link. Put multiple URLs on separate lines." spellcheck="false" autocomplete="off"></textarea>
        <p id="linkhint" class="hint"></p>
      </div>
      <div id="torrent-file" hidden><div class="lbl">Torrent file</div>
        <div class="box flex" id="torrent-card" tabindex="-1">${ico("magnet", 20)}
          <div class="grow"><strong id="torrent-name" class="ellipsis" dir="auto"></strong><p id="torrent-size"></p></div>
          <button id="unpick" class="quiet" title="Remove torrent file" aria-label="Remove torrent file">${ico("close", 16)}</button></div>
        <p id="kept" class="hint">The links you entered will open after this torrent.</p>
      </div>
      <div id="torrent-options" hidden>
        ${toggle("torrent-share", "Allow uploads for all active torrents", uploadHint(), data.settings.torrent_upload)}
        <p class="hint">Peers can see your IP address, even with uploading off.</p>
      </div>
      <div id="media-options" hidden>
        <div class="lbl"><label for="quality" id="media-title">Video quality</label>
          <button id="inspect" class="textlink">${label("sparkle", "Check qualities", 15)}</button></div>
        <select id="quality"></select><p id="quality-hint" class="hint"></p>
      </div>
      ${folderField(data.settings.folder)}
      <div id="custom-name"><label class="lbl" for="filename">File name <span>Optional</span></label>
        <input id="filename" type="text" maxlength="180" placeholder="Use the original file name" spellcheck="false"></div>
      <div class="flex line"><div class="grow"><label class="lbl" for="start">Start</label><select id="start">
        <option value="now">As soon as possible</option><option value="later">At a specific time</option><option value="paused">Add paused</option>
      </select></div><div id="when" class="grow" hidden><label class="lbl" for="scheduled">Local date and time</label>
        <input type="datetime-local" id="scheduled" value="${localDate(new Date(Date.now() + 3600000))}"></div></div>
      <div id="hash-block"><button id="extra" aria-expanded="false" aria-controls="advanced">${ico("chevron", 15)}Verify with SHA-256</button>
        <div id="advanced" hidden><input id="checksum" type="text" aria-label="Expected SHA-256" placeholder="Expected 64-digit SHA-256 hash" spellcheck="false"></div></div>`,
      buttons("Download", "download"),
    );
    const field = $("urls");
    if (typeof initial === "string") {
      field.value = initial;
      field.focus();
      field.setSelectionRange(initial.length, initial.length);
    }
    const values = () =>
      field.value
        .split(/\r?\n/)
        .map((s) => s.trim())
        .filter((s) => s && !s.startsWith("#"));
    let revision = 0;
    const update = () => {
      revision++;
      const batch = values(),
        magnet = !torrent && batch.some(hasMagnet),
        single = !torrent && !magnet && batch.length === 1,
        site = single && mediaLabel(batch[0]);
      visible("dialog-error", false);
      const isBatch = !torrent && !magnet && batch.length > 1;
      const swarm = !!torrent || magnet;
      visible("link-block", !torrent);
      visible("torrent-file", !!torrent);
      visible("torrent-options", swarm);
      visible("kept", !!field.value.trim());
      visible("custom-name", !isBatch && !swarm);
      visible("hash-block", !isBatch && !site && !swarm);
      visible("media-options", !!site);
      visible("linkhint", isBatch || magnet);
      if (torrent) {
        text($("torrent-name"), torrent.name);
        $("torrent-name").title = torrent.name;
        text($("torrent-size"), fmt.bytes(torrent.size) + " · " + plural(torrent.files, "file"));
      }
      const info = magnet && batch.length === 1 && readMagnet(batch[0]);
      text(
        $("linkhint"),
        isBatch
          ? batch.length + " links · One download per unique address"
          : !magnet
            ? ""
            : !info
              ? oneMagnet
              : !info.v1
                ? v1Only
                : info.name || "The name appears once Rill finds a peer.",
      );
      $("filename").placeholder = site ? "Use the video title" : "Use the original file name";
      if (site) {
        qualityOptions(quality);
        text($("media-title"), site + " · Video quality");
        text(
          $("quality-hint"),
          links.media === false
            ? "The full package with media tools is required."
            : "For public videos. Choose a resolution limit or check available formats.",
        );
        $("inspect").disabled = links.media === false;
      }
      startLabel();
    };
    const startLabel = () => {
      const mode = $("start").value;
      $("accept").innerHTML = label(
        mode === "later" ? "clock" : mode === "paused" ? "plus" : "download",
        mode === "later"
          ? "Schedule"
          : mode === "paused"
            ? "Add paused"
            : !torrent && values().length > 1
              ? "Download all"
              : "Download",
      );
    };
    const useTorrent = (file) => {
      torrent = file;
      update();
      // Keep focus off the button that starts the download.
      $("torrent-card").focus({ preventScroll: true });
    };
    const form = (addForm = {
      take(item) {
        const typed = field.value.trim();
        if (torrent) return false;
        if (typeof item !== "string") {
          if (typed) return false;
          useTorrent(item);
          return true;
        }
        if (typed && (hasMagnet(typed) || hasMagnet(item))) return false;
        field.value = [typed, item].filter(Boolean).join("\n");
        update();
        return true;
      },
    });
    field.oninput = update;
    if (typeof initial === "string") update();
    else useTorrent(initial);
    $("start").onchange = () => {
      visible("when", $("start").value === "later");
      startLabel();
    };
    click("pick-torrent", async () => {
      const file = await fetchTorrent("pick_torrent");
      if (!file) return;
      if (addForm === form && !actionBusy) useTorrent(file);
      else incoming(file);
    });
    click("unpick", () => {
      torrent = null;
      update();
      field.focus();
    });
    click("browse", browse);
    click("paste", async () => {
      field.value = (await rpc("paste")).trim();
      update();
      field.focus();
    });
    click("from-file", async () => {
      const list = await rpc("import");
      if (list) {
        field.value = list;
        update();
      }
    });
    click("extra", () => {
      const expand = $("advanced").hidden;
      visible("advanced", expand);
      $("extra").setAttribute("aria-expanded", String(expand));
      if (expand) $("checksum").focus();
    });
    click("inspect", async () => {
      const id = revision,
        button = $("inspect");
      button.disabled = true;
      visible("dialog-error", false);
      text($("quality-hint"), "Checking available formats…");
      try {
        const meta = await rpc("inspect", { url: values()[0] });
        if (id !== revision || !button.isConnected) return;
        text($("media-title"), meta.title);
        $("media-title").title = meta.title;
        qualityOptions($("quality").value, meta.heights);
        text(
          $("quality-hint"),
          meta.heights.length
            ? meta.heights.length +
                " available resolutions" +
                (meta.duration ? " · " + fmt.duration(meta.duration) : "")
            : "No resolution list. Try Best available.",
        );
      } catch (e) {
        if (id === revision && button.isConnected) text($("quality-hint"), e.message);
      } finally {
        button.disabled = false;
      }
    });
    click("accept", () =>
      submit(async () => {
        const file = torrent,
          batch = values(),
          magnet = !file && batch.some(hasMagnet);
        if (!file && !batch.length) throw new Error("Paste an HTTP, HTTPS or magnet link, or choose a torrent file.");
        if (magnet && batch.length > 1) throw new Error(oneMagnet);
        if (magnet && !readMagnet(batch[0]).v1) throw new Error(v1Only);
        const single = !file && !magnet && batch.length === 1,
          media = single && mediaLabel(batch[0]);
        if (!file && links.media === false && batch.some(mediaLabel))
          throw new Error("This link needs the full Rill package with media tools.");
        if (media && !$("quality").value) throw new Error("Choose an available quality to continue.");
        const schedule = $("start").value === "later";
        const scheduled = schedule ? new Date($("scheduled").value).getTime() : null;
        if (schedule && (!scheduled || scheduled <= Date.now()))
          throw new Error("Choose a start time in the future.");
        const input = {
          urls: file ? "" : magnet ? batch[0] : field.value,
          ...(file && { torrent_ticket: file.ticket }),
          ...((file || magnet) && { torrent_upload: $("torrent-share").checked }),
          folder: $("save-to").value.trim(),
          scheduled,
          filename: single ? $("filename").value.trim() || null : null,
          quality: media ? $("quality").value : null,
          sha256: single && !media && !$("advanced").hidden ? $("checksum").value.trim() || null : null,
          paused: $("start").value === "paused",
        };
        const ids = await rpc("add", { input });
        if (file && field.value.trim()) pending.unshift(field.value);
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
    const html = `<div id="theme" class="theme-grid" role="radiogroup" aria-label="Theme">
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
      if (!clash) preview = { theme: choice, palette: { ...draft } };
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
    function result() {
      const bad = hexes().find((el) => !RillThemes.color(el.value));
      if (bad) {
        bad.setAttribute("aria-invalid", "true");
        bad.focus();
        throw new Error(`Enter ${RillThemes.labels[bad.dataset.hex][0]} as a hex code, such as #4BD6FF.`);
      }
      const clash = !!draft && RillThemes.review(draft).clash;
      if (choice === "custom" && clash) {
        $("color-base").focus();
        throw new Error("Text can’t be read on these backgrounds. Adjust them or undo your changes.");
      }
      // An edited palette is kept even when a built-in theme is chosen.
      return { theme: choice, palette: (clash ? saved : draft) || {} };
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
        ${numberSelect("connections", "Connections per file", 16, s.connections)}
        ${numberSelect("retries", "Retries", 10, s.retries, 0)}</div>
      <div><label class="lbl" for="cap">Speed limit <span>0 for unlimited</span></label>
        <div class="flex"><input id="cap" type="number" min="0" max="10485760" step="1" value="${Math.round(s.limit / 1024)}">
          <span>KB/s</span></div>
        <p class="hint">Shared across direct transfers. Each media download uses the limit set when it starts.</p>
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
      ${toggle("tray-setting", "Use the system tray", "Start quietly for browser downloads and keep working when the window closes.", s.tray)}
      ${toggle("keep-awake", "Keep the PC awake while downloading", "The display can still turn off. Paused or scheduled jobs allow sleep.", s.keep_awake)}
      </div>
      <div class="settings-panel" id="panel-appearance" role="tabpanel" aria-labelledby="tab-appearance" hidden>${look.html}</div>`,
      buttons("Save changes", "check", "primary", `<span class="grow code">Rill ${esc(data.version)}</span>`),
      true,
    );
    const tabs = document.createElement("div");
    tabs.className = "tabs";
    tabs.setAttribute("role", "tablist");
    tabs.ariaLabel = "Settings sections";
    tabs.innerHTML = [["general", "settings", "General"], ["appearance", "palette", "Appearance"]]
      .map(([id, icon, name]) => `<button role="tab" id="tab-${id}" aria-controls="panel-${id}">${label(icon, name, 15)}</button>`)
      .join("");
    dialog.querySelector(".dialog-header").after(tabs);
    const show = (name) => {
      for (const id of ["general", "appearance"]) {
        const on = id === name;
        $("tab-" + id).setAttribute("aria-selected", String(on));
        $("tab-" + id).tabIndex = on ? 0 : -1;
        visible("panel-" + id, on);
      }
      dialog.querySelector(".dialog-main").scrollTop = 0;
      dialog.dataset.section = name;
    };
    for (const id of ["general", "appearance"]) click("tab-" + id, () => show(id));
    tabs.onkeydown = (e) => {
      const next = { ArrowLeft: "general", Home: "general", ArrowRight: "appearance", End: "appearance" }[e.key];
      if (!next) return;
      e.preventDefault();
      show(next);
      $("tab-" + next).focus();
    };
    look.start();
    show(section === "appearance" ? section : "general");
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
      show("general");
      field.focus();
      throw new Error(message);
    };
    click("accept", () =>
      submit(async () => {
        if (!$("cap").checkValidity()) reject($("cap"), "Enter a whole number from 0 to 10,485,760 KB/s.");
        const rate = Number(cap.value);
        // A hidden cap keeps its saved value.
        if (upload.checked && (!cap.value || !cap.checkValidity() || (rate && rate < 16)))
          reject(cap, "Set the torrent upload cap to 0, or a whole number from 16 to 1,048,576 KB/s.");
        let theme;
        try {
          theme = look.result();
        } catch (error) {
          const field = document.activeElement;
          show("appearance");
          field.focus();
          throw error;
        }
        await saveSettings({
          ...data.settings,
          folder: $("save-to").value.trim(),
          limit: Number($("cap").value) * 1024,
          concurrent: Number($("concurrent").value),
          connections: Number($("connections").value),
          retries: Number($("retries").value),
          auto_resume: $("auto").checked,
          tray: $("tray-setting").checked,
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
      <div class="box">
        <div class="flex">
          <div class="grow"><strong class="subheading" id="bridge-heading">${links.connected ? "Extension detected" : "Connect your browser"}</strong>
            <p id="setup-status" role="status">${links.connected
              ? "Updating? Open Rill in the toolbar and choose Apply update, or reload it on the extensions page. Refresh your tabs."
              : "For Chrome and Helium, setup enables the bridge, copies the extensions page address and selects the folder in Explorer."}</p>
          </div>
          <button class="primary" id="setup-chrome">${label("chrome", links.connected ? "Set up again" : "Set up Chrome")}</button>
        </div>
        <button class="textlink" id="setup-edge">Set up Edge instead</button>
      </div>
      <div id="browser-steps"${links.connected && links.extension ? " hidden" : ""}>
      <div class="step"><b>1</b><div class="grow">
        <strong>Paste the address into your browser</strong>
        <p>Press <kbd>Ctrl L</kbd>, then <kbd>Ctrl V</kbd> and <kbd>Enter</kbd>. Turn on <bdi>Developer mode</bdi>.</p>
      </div></div>
      <div class="step"><b>2</b><div class="grow">
        <strong>Drag the selected folder onto the page</strong>
        <p>Open Rill in the toolbar and look for <bdi>Connected</bdi>. Download takeover starts enabled.</p>
        <details class="manual-setup"><summary>Use Load unpacked instead</summary>
          <p>Open <code>chrome://extensions</code> or <code>edge://extensions</code>. In Developer mode, choose <bdi>Load unpacked</bdi> and paste this path.</p>
          <div class="flex"><code class="grow">${esc(links.extension || "Place the extension folder beside Rill.exe.")}</code>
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
    const setup = async (useEdge) => {
      visible("browser-steps", true);
      chrome.disabled = edge.disabled = bridge.disabled = $("copy-folder").disabled = true;
      const status = $("setup-status"), copyFolder = $("copy-folder");
      text(status, "Preparing browser setup…");
      visible("dialog-error", false);
      try {
        await rpc("setup_browser", { edge: useEdge });
        if (chrome.isConnected)
          text(status, (useEdge ? "edge" : "chrome") + "://extensions copied. Paste it in the address bar, then drag the selected folder from Explorer.");
      } catch (error) {
        text(status, "Try again or use Load unpacked below.");
        throw error;
      } finally {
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
      text($("setup-status"), "Keep the extension folder beside Rill.exe, then reopen this panel.");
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
      <div class="flex"><div class="file-badge" data-kind="${esc(j.category)}">${ico(j.category, 20)}</div>
        <div class="grow"><div class="detail-name" dir="auto" id="detail-name"></div><p>${esc(source(j))}</p></div>
        ${linksOf([j]).length ? `<button class="secondary" id="copy-link">${label("link", torrent ? "Copy magnet" : "Copy link")}</button>` : ""}
      </div>
      <div id="detail-box" class="box">
        <div class="flex"><strong class="grow subheading" id="detail-status"></strong><span id="detail-progress"></span></div>
        <div class="parts" id="parts"></div><p class="hint" id="detail-meter"></p>
        <div class="error-text" id="detail-error"></div>
      </div>
      <dl class="detail-grid">
        <dt>Save folder</dt><dd>${esc(j.folder)}</dd>
        <dt>Added</dt><dd>${esc(fmt.date(j.created))}</dd>
        <dt>Transfer</dt><dd id="detail-mode"></dd>
        ${torrent ? '<dt>Uploaded</dt><dd id="detail-upload"></dd>' : ""}
        <dt id="detail-time-kind"></dt><dd id="detail-time"></dd>
        ${torrent ? `<dt>Info hash</dt><dd class="code">${esc(j.torrent.hash)}</dd>` : ""}
        <dt>SHA-256</dt><dd><span id="sha" class="code"></span><button class="textlink" id="verify">${label("shield", "Calculate checksum")}</button></dd>
      </dl>`,
      `<button class="soft" id="reveal">${label("folderopen", "Show in folder")}</button><span class="grow"></span>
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
      updateBadge($("dialog").querySelector(".file-badge"), j);
      text($("detail-status"), t[j.status] + (j.status === "downloading" ? " · " + fmt.speed(j.speed) : ""));
      text($("detail-progress"), done ? "100%" : fmt.percent(j.done, j.total));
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
        j.note,
      ].filter(Boolean);
      text($("detail-meter"), meter.join(" · "));
      text($("detail-error"), j.error);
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
            j.torrent.files > 0 && plural(j.torrent.files, "file"),
            j.torrent.private && "Private torrent",
          ]
            .filter(Boolean)
            .join(" · ")
        : j.quality
        ? qualityLabel(j.quality) +
          (j.media_height && j.quality !== "audio" ? " · " + j.media_height + "p source" : "")
        : j.resumable
          ? "Resumable HTTP transfer"
          : done || j.status === "queued"
            ? "Direct download"
            : "Single stream · restarts from the beginning";
      text($("detail-mode"), mode);
      text($("detail-time-kind"), done ? "Finished" : j.scheduled ? "Scheduled" : "Time left");
      text(
        $("detail-time"),
        done ? fmt.date(j.finished) : j.scheduled ? fmt.date(j.scheduled) : fmt.duration(j.eta),
      );
      text($("sha"), hash || j.sha256 || (j.expected ? "Expected " + j.expected : done ? "" : "—"));
      const folder = !!j.torrent?.multi;
      $("sha").parentElement.hidden = $("sha").parentElement.previousElementSibling.hidden = folder;
      visible("reveal", !(done && folder));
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
    const key = e.key.toLowerCase(),
      ctrl = e.ctrlKey || e.metaKey;
    const take = (fn) => {
      e.preventDefault();
      run(fn);
    };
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
      if (filter.search) {
        $("search").value = filter.search = "";
        render();
      } else if (document.activeElement === $("search")) $("search").blur();
      else selectAll(false);
      return;
    }
    if (editable(e.target)) return;
    if (ctrl) {
      if (key === "n") return take(() => add());
      if (key === "v") return take(() => pasteLink());
      if (key === "o") return take(() => loadList());
      if (key === "a") return take(() => selectAll(true));
      if (key === ",") return take(() => settings());
      if (key === "q") return take(quit);
      if (key === "c" && selected.size)
        return take(() => {
          const links = linksOf(current());
          return links.length ? copy(links.join("\n")) : toast("This torrent has no link to copy.");
        });
    }
    if (key === "?") return take(shortcuts);
    const row = e.target.closest(".item");
    if (key === "delete" && selected.size) return take(() => confirmRemove(current()));
    if (key === "enter" && row && !e.target.closest("button"))
      return take(() => details(one(row.dataset.id)));
    if (key === " " && selected.size && !e.target.closest("button")) {
      if (ctrl && row) return take(() => choose(row.dataset.id, e, true));
      return take(() => act(current().some((j) => active(j) || j.status === "queued") ? "pause" : "resume"));
    }
    if (key === "f10" && e.shiftKey && row) return take(() => jobMenu(one(row.dataset.id), row));
    if (["arrowdown", "arrowup"].includes(key) && shown.length) {
      const down = key === "arrowdown";
      if (e.altKey && selected.size) return take(() => act(down ? "down" : "up"));
      return take(() => {
        const i = shown.findIndex((j) => j.id === (row?.dataset.id || anchor));
        const j = shown[i < 0 ? 0 : Math.max(0, Math.min(shown.length - 1, i + (down ? 1 : -1)))];
        choose(j.id, e);
        rowFor(j.id)?.scrollIntoView({ block: "nearest" });
      });
    }
  }
  document.addEventListener("keydown", keys);
  document.addEventListener("pointerdown", (e) => {
    if (!menu.hidden && !menu.contains(e.target) && !menuOpener?.contains(e.target)) closeMenu();
  });
  document.addEventListener("contextmenu", (e) => {
    if (!editable(e.target)) e.preventDefault();
  });
  document.addEventListener("dragover", (e) => {
    e.preventDefault();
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
  window.addEventListener("resize", () => closeMenu());
  window.addEventListener("blur", () => {
    closeMenu();
    visible("drop", false);
  });
  initChrome();
  send({ cmd: "ready" });
  run(integration);
  window.addEventListener("focus", () => {
    if (modal === "integrations" || (!links.connected && !dialog.open)) run(integration);
  });
})();
