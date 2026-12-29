// A compact view of the same live queue. Native window changes are confirmed
// by window.rill.mini, including restores initiated by the tray.
window.RillMini = function RillMini(options) {
  "use strict";
  const { send, run, act, closeMenu, selected, one, jobs, labels } = options;
  const $ = (id) => document.getElementById(id);
  const show = (el, value) => {
    if (el.textContent !== value) el.textContent = value;
  };
  const running = (job) => ["downloading", "connecting", "verifying", "retrying"].includes(job?.status);
  const request = (enabled) => send({ cmd: "window", action: "mini", enabled });
  let panel, name, meter, action, bar, previousFocus, locate, scrollTop;
  let active = false, busy = false, pinned = false, index = 0;
  let queue, transfers = [];

  function enter() {
    if (active || $("dialog").open) return;
    closeMenu(true);
    // The native resize can reach the list's ResizeObserver before set(true).
    // Preserve its virtual row height and focused row before either happens.
    const list = $("rows");
    previousFocus = document.activeElement;
    scrollTop = list.scrollTop;
    list.style.setProperty("--mini-row-height", getComputedStyle(list).getPropertyValue("--row-height"));
    request(true);
  }
  function exit() {
    if (active) request(false);
  }
  function step(direction) {
    if (transfers.length < 2) return;
    pinned = true;
    index = (index + direction + transfers.length) % transfers.length;
    update();
  }
  async function toggle() {
    const job = transfers[index];
    if (!job || busy || job.status === "completed") return;
    pinned = busy = true;
    update();
    try {
      await act(running(job) || job.status === "queued" ? "pause" : "resume", [job.id]);
    } finally {
      busy = false;
      update();
    }
  }

  function mount() {
    panel = document.createElement("section");
    panel.id = "mini";
    panel.setAttribute("aria-label", "Rill mini mode, always on top");
    // Only static icons and markup here. Every queue value uses textContent.
    panel.innerHTML = `
      <div class="mini-bar">
        <div id="mini-grip" title="Drag to move" aria-hidden="true"><span>Rill</span></div>
        <div id="mini-pages">
          <button id="mini-prev" aria-label="Previous download" title="Previous download (Left)" aria-keyshortcuts="ArrowLeft">${ico("next", 15)}</button>
          <span id="mini-index"></span>
          <button id="mini-next" aria-label="Next download" title="Next download (Right)" aria-keyshortcuts="ArrowRight">${ico("next", 15)}</button>
        </div>
        <button id="mini-restore" aria-label="Restore full window" title="Restore full window (Esc)" aria-keyshortcuts="Escape Control+M">
          <svg width="17" height="17" viewBox="0 0 24 24" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none" aria-hidden="true">
            <path d="M14 4h6v6M20 4l-7 7M10 20H4v-6m0 6 7-7"/>
          </svg>
        </button>
        <button id="mini-close" aria-label="Close" title="Close">${ico("close", 17)}</button>
      </div>
      <div class="mini-content">
        <button id="mini-name" dir="auto"></button>
        <div id="mini-meter" role="progressbar" aria-labelledby="mini-name" aria-valuemin="0" aria-valuemax="100"><div></div></div>
        <button id="mini-action"></button>
        <div class="mini-details">
          <strong id="mini-status"></strong>
          <span id="mini-amount"></span>
          <span id="mini-speed">${ico("arrowdown", 13)}<b></b></span>
          <span id="mini-eta"></span>
        </div>
        <span id="mini-announcement" role="status" aria-atomic="true"></span>
      </div>`;
    document.body.append(panel);
    name = $("mini-name");
    action = $("mini-action");
    meter = $("mini-meter");
    bar = meter.firstElementChild;
    const grip = $("mini-grip");
    const mark = document.querySelector(".brand-icon").cloneNode(true);
    mark.querySelector("linearGradient").id = "mini-shine";
    mark.querySelector('[fill="url(#mark-shine)"]').setAttribute("fill", "url(#mini-shine)");
    grip.prepend(mark);
    if (!CSS.supports("app-region", "drag")) {
      grip.onmousedown = (e) => {
        if (e.button === 0) run(() => send({ cmd: "window", action: "drag" }));
      };
    }
    $("mini-prev").onclick = () => step(-1);
    $("mini-next").onclick = () => step(1);
    $("mini-restore").onclick = () => run(exit);
    $("mini-close").onclick = () => run(() => send({ cmd: "window", action: "close" }));
    name.onclick = () => {
      locate = transfers[index]?.id;
      run(exit);
    };
    action.onclick = () => run(toggle);
  }

  // Full snapshots replace the array. Progress updates mutate only the live
  // jobs, so a long completed history costs nothing on the 250 ms ticks.
  function sync() {
    const next = jobs();
    if (queue === next) return;
    const id = queue ? transfers[index]?.id : selected.size === 1 ? selected.values().next().value : null;
    if (!queue) pinned = !!id;
    queue = next;
    transfers = queue.filter((j) => j.status !== "completed");
    if (!transfers.length && queue.length) {
      const latest = one(id) || queue.reduce((a, b) => (a.finished >= b.finished ? a : b));
      transfers.push(latest);
    }
    index = transfers.findIndex((j) => j.id === id);
    if (index < 0) pinned = false;
    if (!pinned && !running(transfers[index])) {
      const live = transfers.findIndex(running);
      if (live >= 0) index = live;
    }
    if (index < 0) index = 0;
    $("mini-pages").hidden = transfers.length < 2;
  }

  function update() {
    if (!active) return false;
    sync();
    const job = transfers[index];
    const status = job?.status || "empty";
    const done = status === "completed";
    const live = status === "downloading";
    const phase = !job ? "No downloads" : job.note === "Waiting for network" ? "Offline"
      : status === "verifying" && job.expected ? "Verifying" : labels[status];
    const title = job?.name || "Open Rill to add a download";
    const percent = done ? "100%" : job?.total ? fmt.percent(job.done, job.total) : "";
    const amount = !job ? "" : done ? fmt.bytes(job.done)
      : job.total ? fmt.bytes(job.done) + " / " + fmt.bytes(job.total) : fmt.bytes(job.done);
    const summary = [phase, percent, amount].filter(Boolean).join(" · ");
    const showSpeed = live && job.note !== "Waiting for network";
    if (panel.dataset.status !== status) {
      panel.dataset.status = status;
      const [icon, title] = status === "failed" ? ["refresh", "Retry"]
        : status === "scheduled" ? ["play", "Start now"]
        : ["paused", "pausing"].includes(status) ? ["play", "Resume"]
        : ["pause", "Pause"];
      action.innerHTML = ico(icon, 17);
      action.ariaLabel = action.title = title;
      action.hidden = !job || done;
      meter.hidden = !job;
    }
    show($("mini-index"), transfers.length > 1 ? (index + 1) + " / " + transfers.length : "");
    show(name, title);
    const hint = job ? title + " · Show in Rill" : "Restore full window";
    if (name.title !== hint) name.title = hint;
    show($("mini-announcement"), job ? title + " · " + phase : phase);
    show($("mini-status"), showSpeed && percent ? percent : phase);
    show($("mini-amount"), !showSpeed && !done && percent ? percent + " · " + amount : amount);
    $("mini-speed").hidden = !showSpeed;
    if (showSpeed) show($("mini-speed").lastElementChild, fmt.speed(job.speed));
    const eta = showSpeed && job.eta > 0 ? fmt.duration(job.eta) + " left" : "";
    $("mini-eta").hidden = !eta;
    if (eta) show($("mini-eta"), eta);
    action.setAttribute("aria-disabled", String(busy));
    meter.setAttribute("aria-valuetext", summary);
    if (percent) meter.setAttribute("aria-valuenow", percent.slice(0, -1));
    else meter.removeAttribute("aria-valuenow");
    meter.classList.toggle("unknown", !percent && running(job));
    const fraction = done ? 1 : job?.total ? Math.min(1, job.done / job.total) : 0;
    bar.style.width = 100 * fraction + "%";
    return true;
  }

  function set(on) {
    if (on === active) return;
    if (on && $("dialog").open) return request(false);
    if (on) {
      closeMenu();
      if (!panel) mount();
    }
    active = on;
    panel.hidden = !on;
    document.body.classList.toggle("mini-mode", on);
    if (on) {
      update();
      (action.hidden ? $("mini-restore") : action).focus({ preventScroll: true });
    } else {
      queue = null;
      transfers = [];
      const id = locate, focus = previousFocus, list = $("rows");
      if (!id && scrollTop != null) list.scrollTop = scrollTop;
      previousFocus = locate = scrollTop = null;
      // The shell renders the full queue immediately after set(false). A
      // virtualized item may have a new DOM node by the time it returns.
      queueMicrotask(() => {
        if (active || $("dialog").open) return;
        if (id) return window.rill.locate(id);
        if (document.activeElement !== document.body && !panel.contains(document.activeElement)) return;
        const row = focus?.closest(".item");
        const target = focus?.isConnected && focus !== document.body ? focus
          : row && [...list.children].find((el) => el.dataset.id === row.dataset.id);
        (target || $("options")).focus({ preventScroll: true });
      });
    }
  }

  // Keep the full list's shortcuts (especially Delete) away from hidden rows.
  document.addEventListener("keydown", (e) => {
    if ($("dialog").open || e.isComposing) return;
    const ctrl = e.ctrlKey || e.metaKey, key = e.key.toLowerCase();
    const shortcut = ctrl && !e.altKey && !e.shiftKey && key === "m";
    if (!active && !shortcut) return;
    if (ctrl && key === "q") return;
    e.stopImmediatePropagation();
    if (e.repeat && (key === "enter" || key === " ")) return e.preventDefault();
    if (shortcut || key === "escape") {
      e.preventDefault();
      if (!e.repeat) run(active ? exit : enter);
    } else if (!ctrl && !e.altKey && ["arrowleft", "arrowright"].includes(key)) {
      e.preventDefault();
      step(key === "arrowleft" ? -1 : 1);
    } else if (key === " " && !e.target.closest("button")) {
      e.preventDefault();
      if (!e.repeat) run(toggle);
    }
  }, true);

  return { enter, exit, set, update, get active() { return active; } };
};
