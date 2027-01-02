// The overview inspects one file. Its state is independent of checkboxes,
// which are reserved for actions affecting the selected group.
window.RillOverview = function RillOverview(options) {
  "use strict";
  const { $, text, visible, label, source, active, playable, torrentFile, canRenew, renewTitle, labels } = options;
  const channels = $("channels");
  const graph = new SpeedGraph($("graph"), (total, file, age, unit) => {
    text($("overall-rate"), fmt.speed(total));
    text($("series-rate"), fmt.speed(file));
    visible("sample-time", age != null);
    text($("sample-time"), age ? age + "s ago" : "Now");
    const totalText = total == null ? "No sample" : fmt.speed(total);
    const fileText = $("file-series").hidden ? "" : ", selected file " + fmt.speed(file);
    const when = age ? age + " seconds ago" : "now";
    $("graph").setAttribute("aria-label", `Last minute in ${unit}/s. ${when}, ${totalText}${fileText}. Use the arrow keys to read samples.`);
  });

  function summary(jobs, counts) {
    let remaining = 0, unknown = false, rate = 0, longest = 0;
    for (const job of jobs) {
      if (!active(job)) continue;
      if (job.status === "downloading") rate += job.speed || 0;
      // Concurrent transfers finish when the last one does. Withhold the
      // combined estimate while any active transfer has no reliable ETA.
      if (job.status !== "downloading" || !(job.eta > 0)) longest = null;
      else if (longest !== null) longest = Math.max(longest, job.eta);
      if (job.total == null) unknown = true;
      else remaining += Math.max(0, job.total - job.done);
    }
    const [amount, unit] = fmt.speed(rate).split(" ");
    text($("speed-value"), amount);
    text($("speed-unit"), unit);
    let description = "";
    if (counts.active) {
      if (unknown || !remaining) {
        description = counts.active === 1 ? "1 active download" : counts.active + " active downloads";
        if (unknown) description += " · Size unknown";
      } else {
        description = fmt.bytes(remaining) + " left";
        if (longest) description += ", about " + fmt.duration(longest);
      }
    } else if (counts.queued) description = counts.queued + " queued";
    else if (counts.paused) description = counts.paused + " paused";
    else if (counts.scheduled) description = counts.scheduled + " scheduled";
    else if (counts.failed) description = counts.failed + " failed";
    else description = counts.completed ? "All downloads complete" : "No active downloads";
    text($("summary"), description);
    $("summary").title = counts.active ? "Remaining data and time for active downloads only" : description;
  }

  // One bar per active request, including mirrors and split ranges. When no
  // requests are live, report saved range fractions without inventing speeds.
  function drawChannels(job, live) {
    const downloading = job.status === "downloading";
    let title = "", lines = [];
    if (downloading && live?.length) {
      lines = live.map(lane => [lane.total ? lane.done / lane.total : 0, fmt.speed(lane.speed)]);
      title = live.length === 1 ? "1 connection" : live.length + " connections";
      if (job.matched_mirrors > 0) {
        title += " · " + (job.matched_mirrors === 1 ? "1 mirror" : job.matched_mirrors + " mirrors");
      }
    } else if (job.parts?.length && job.status !== "completed" && job.status !== "failed") {
      const stride = Math.ceil(job.parts.length / 12);
      for (let i = 0; i < job.parts.length; i += stride) {
        const batch = job.parts.slice(i, i + stride);
        const value = batch.reduce((sum, v) => sum + v, 0) / batch.length;
        lines.push([value, fmt.percent(value, 1)]);
      }
      title = stride === 1 ? "Saved ranges" : "Range groups";
    } else if (job.total && job.status !== "completed" && job.status !== "failed") {
      const peers = job.torrent && job.connections;
      title = peers ? peers + (peers === 1 ? " peer" : " peers")
        : downloading && !job.quality && !job.torrent && job.connections === 1 ? "1 connection" : "Progress";
      lines = [[job.done / job.total, downloading ? fmt.speed(job.speed) : fmt.bytes(job.done)]];
    }
    visible("channel-map", lines.length);
    text($("channel-title"), title);
    if (channels.childElementCount !== lines.length) {
      channels.replaceChildren(...lines.map(() => {
        const row = document.createElement("div");
        row.className = "channel";
        row.innerHTML = '<i aria-hidden="true"></i><span></span>';
        return row;
      }));
    }
    lines.forEach(([fraction, detail], i) => {
      const value = Math.max(0, Math.min(1, fraction));
      const row = channels.children[i];
      row.firstElementChild.style.setProperty("--filled", (value * 100).toFixed(2) + "%");
      text(row.lastChild, detail);
      row.title = `${i + 1} · ${fmt.percent(value, 1)} · ${detail}`;
    });
  }

  function button(id, icon, name) {
    const el = $(id);
    if (el.dataset.label !== name) {
      el.innerHTML = label(icon, name, 14);
      el.dataset.label = name;
    }
  }
  function inspect(job, state, canPrioritize) {
    visible("inspector", !!job);
    visible("file-series", !!job && active(job));
    graph.select(job && active(job) ? job : null);
    if (!job) return;
    RillFiles.paint($("inspect-icon"), job);
    const done = job.status === "completed", failed = job.status === "failed";
    const focused = state.focus === job.id;
    const pane = $("inspector");
    if (pane.dataset.id !== job.id) {
      pane.dataset.id = job.id;
      pane.scrollTop = 0;
    }
    pane.dataset.status = job.status;
    const field = (key, value) => {
      const el = $("inspect-" + key);
      if (el.textContent !== value) {
        text(el, value);
        el.title = value;
      }
    };
    text($("series-name"), job.name);
    // The title on the whole icon/name area also explains file dragging.
    text($("inspect-name"), job.name);
    field("progress", done ? "100%" : job.total ? fmt.percent(job.done, job.total) : fmt.bytes(job.done));
    field("state", job.status === "downloading" && job.speed ? fmt.speed(job.speed) : fmt.phase(job, labels));
    const note = job.error || job.note || (job.retry_at ? "Retry at " + fmt.date(job.retry_at)
      : job.total == null && job.status === "downloading" ? "Waiting for a file size" : "");
    visible("inspect-note", !!note);
    field("note", note);
    drawChannels(job, state.channels?.[job.id]);
    field("saved", fmt.bytes(job.done) + (!done && job.total != null ? " of " + fmt.bytes(job.total) : ""));
    field("when", done ? "Finished" : job.scheduled ? "Scheduled" : "Time left");
    field("time", done ? fmt.date(job.finished) : job.scheduled ? fmt.date(job.scheduled) :
      fmt.etaRange(job, state.performance) || fmt.duration(job.eta));
    field("from", source(job));
    field("to", job.folder);
    const resumeInfo = job.resumable || job.torrent ? "Resumes" : "Starts over";
    const showResume = !done && job.status === "downloading" && !job.quality;
    field("mode-label", showResume ? "If interrupted" : "Transfer");
    field("mode", showResume ? resumeInfo : job.torrent ? "BitTorrent" : job.quality ? "Media"
      : job.zip ? "ZIP selection" : job.resumable ? "Resumable HTTP" : "Direct download");
    const [icon, name] = done
      ? playable(job) ? ["play", "Play in Rill"] : job.torrent?.multi ? ["folderopen", "Show folder"]
      : torrentFile(job) ? ["magnet", "Add torrent"] : ["external", "Open file"]
      : failed ? ["refresh", "Retry"] : job.status === "scheduled" ? ["play", "Start now"]
      : job.status === "paused" ? ["play", "Resume"] : ["pause", "Pause"];
    button("inspect-action", icon, name);
    $("inspect-action").disabled = job.status === "pausing";
    visible("inspect-priority", canPrioritize || focused);
    button("inspect-priority", focused ? "queued" : "sparkle", focused ? "Restore queue" : "Finish this first");
    visible("inspect-reveal", done && !job.torrent?.multi);
    visible("inspect-renew", canRenew(job));
    button("inspect-renew", "link", renewTitle(job));
  }
  return { graph, summary, inspect };
};
