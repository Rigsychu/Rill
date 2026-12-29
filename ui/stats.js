(() => {
  "use strict";

  const number = new Intl.NumberFormat();
  const dates = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" });
  const dayLabel = new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" });
  const weekday = new Intl.DateTimeFormat(undefined, { weekday: "short" });
  const midnight = (time) => new Date(time).setHours(0, 0, 0, 0);
  const periods = [7, 30, 90];
  const known = (size) => Number.isFinite(size) && size >= 0;
  const downloads = (n) => number.format(n) + (n === 1 ? " download" : " downloads");

  // A completion records the final file size, not traffic during retries or partial transfers.
  // Advance calendar dates, since a local day can have more or fewer than 24 hours.
  function history(jobs, period = 30, now = Date.now()) {
    const today = new Date(now);
    const ago = (n) => new Date(today.getFullYear(), today.getMonth(), today.getDate() - n).getTime();
    const earliest = ago(periods.at(-1) - 1);
    const days = Array.from({ length: period }, (_, index) => ({
      date: ago(period - 1 - index), count: 0, bytes: 0, missing: 0,
    }));
    const byDay = new Map(days.map((day) => [day.date, day]));
    const result = { days, count: 0, bytes: 0, missing: 0, undated: 0, earlier: false };
    for (const job of jobs) {
      if (job.status !== "completed") continue;
      if (!Number.isFinite(job.finished) || job.finished <= 0 || job.finished > now) {
        result.undated++;
        continue;
      }
      if (job.finished < days[0].date) {
        if (job.finished >= earliest) result.earlier = true;
        continue;
      }
      const day = byDay.get(midnight(job.finished));
      if (!day) continue;
      result.count++;
      day.count++;
      const size = known(job.done) ? job.done : job.total;
      if (known(size)) {
        result.bytes += size;
        day.bytes += size;
      } else {
        result.missing++;
        day.missing++;
      }
    }
    return result;
  }

  function source(job) {
    if (job.torrent || /^\s*magnet:/i.test(job.url)) return "BitTorrent";
    try {
      const url = new URL(job.url);
      if (url.protocol === "http:" || url.protocol === "https:") {
        return url.hostname.replace(/\.$/, "") || "Unknown source";
      }
    } catch {
      // Never fall back to a raw link, which may include credentials or a private path.
    }
    return "Unknown source";
  }

  function breakdown(jobs, categories) {
    const types = new Map(), sites = new Map();
    const add = (map, name) => map.set(name, (map.get(name) || 0) + 1);
    for (const job of jobs) {
      add(types, Object.hasOwn(categories, job.category) ? job.category : "other");
      add(sites, source(job));
    }
    const rank = (a, b) => b[1] - a[1] || a[0].localeCompare(b[0]);
    const status = Object.entries(window.RillList.counts(jobs)).filter(([key, n]) => key !== "all" && n > 0);
    const sources = [...sites].sort(rank);
    if (sources.length > 5) {
      const rest = sources.splice(4).reduce((sum, [, n]) => sum + n, 0);
      sources.push(["Other sources", rest]);
    }
    return { status: status.sort(rank), types: [...types].sort(rank), sources };
  }

  function choices(name, label, values, selected) {
    return `<div class="stats-switch" role="radiogroup" aria-label="${label}">
      ${values.map(([value, text]) => `<label><input type="radio" name="${name}" value="${value}"
        ${value === selected ? "checked" : ""}>${text}</label>`).join("")}</div>`;
  }

  function open({ jobs, dialog, modalBox, doneButton, categories, views }) {
    const body = `
      <div id="stats-empty" hidden>
        ${window.ico("download", 30)}<h3>No downloads yet</h3>
        <p>Start a download to see your list by status, file type and source.
        Finished downloads also appear in the daily graph.</p>
      </div>
      <div id="stats-content">
        <div class="stats-line">
          <h3 id="stats-range"></h3>
          ${choices("stats-period", "History period", periods.map((n) => [n, n + " days"]), 30)}
        </div>
        <div class="stats-history">
          <div class="stats-line">
            <div class="stats-totals" role="status" aria-atomic="true">
              <div><strong id="stats-count"></strong>Completed</div>
              <div><strong id="stats-size"></strong><span id="stats-size-label"></span></div>
            </div>
            <div id="stats-metric">
              ${choices("stats-unit", "Daily graph", [["count", "Count"], ["bytes", "Size"]], "count")}
            </div>
          </div>
          <div id="stats-plot">
            <div class="stats-scale" aria-hidden="true"><span id="stats-peak"></span><span>0</span></div>
            <div id="stats-bars" role="slider" tabindex="0" aria-valuemin="1"
              aria-describedby="stats-keys" aria-label="Daily completions"></div>
            <div id="stats-axis" aria-hidden="true"></div>
          </div>
          <div class="stats-line" id="stats-reading">
            <span id="stats-day"></span><span id="stats-keys">Use arrow keys to explore days</span>
          </div>
          <p id="stats-none" hidden></p>
          <p id="stats-missing" hidden></p>
        </div>
        <div class="stats-line"><h3 id="stats-list"></h3><span>All dates</span></div>
        <div class="stats-groups" role="region" aria-labelledby="stats-list" tabindex="0">
          <section><h4>Status</h4><ul id="stats-status"></ul></section>
          <section><h4>File type</h4><ul id="stats-types"></ul></section>
          <section><h4>Source</h4><ul id="stats-sources"></ul></section>
        </div>
      </div>`;
    const note = '<p class="stats-note">Only downloads still in your list count. History uses local completion dates and final file sizes.</p>';
    modalBox("stats", "Download statistics", "meter", body, note + doneButton, true);

    const get = (id) => dialog.querySelector("#stats-" + id);
    const bars = get("bars");
    let period = 30, unit = "count", index = period - 1, totals;
    let previous, watched, today, timer;

    function renderGroup(id, entries, labels, total) {
      const list = get(id);
      list.replaceChildren();
      for (const [key, value] of entries) {
        const row = document.createElement("li");
        const label = document.createElement("span");
        const count = document.createElement("b");
        label.textContent = label.title = labels ? labels[key] : key;
        count.textContent = number.format(value);
        if (id === "types") row.dataset.kind = key;
        if (id === "status") row.dataset.state = key;
        row.style.setProperty("--share", (100 * value) / total + "%");
        row.append(label, count);
        list.append(row);
      }
    }

    function selectDay(next) {
      bars.children[index]?.classList.toggle("current", false);
      index = Math.max(0, Math.min(period - 1, next));
      bars.children[index].classList.toggle("current", true);
      const day = totals.days[index];
      const size = day.missing && day.missing === day.count ? "Unknown size"
        : window.fmt.bytes(day.bytes) + (day.missing ? " known" : "");
      const text = [weekday.format(day.date), dates.format(day.date), downloads(day.count), size].join(" · ");
      get("day").textContent = text;
      bars.setAttribute("aria-valuenow", index + 1);
      bars.setAttribute("aria-valuetext", text);
    }

    function plot() {
      const { days, count, missing } = totals;
      const peak = Math.max(...days.map((day) => day[unit]));
      const axis = get("axis");
      bars.replaceChildren();
      axis.replaceChildren();
      get("metric").hidden = !count;
      get("plot").hidden = get("reading").hidden = !peak;
      get("none").hidden = !!peak;
      if (!peak) {
        if (!count) {
          get("none").textContent = "No downloads finished in this period." +
            (totals.earlier ? " Choose 90 days to see earlier downloads." : "");
        } else {
          get("none").textContent = missing === count ? "No final sizes were recorded." : "All known final sizes are zero.";
        }
        return;
      }
      get("peak").textContent = unit === "bytes" ? window.fmt.bytes(peak) : number.format(peak);
      bars.setAttribute("aria-label", unit === "bytes" ? "Size of completed downloads per day" : "Daily completions");
      bars.setAttribute("aria-valuemax", period);
      axis.classList.toggle("week", period === 7);
      for (const [i, day] of days.entries()) {
        const bar = document.createElement("span");
        bar.dataset.day = i;
        if (day[unit]) bar.style.setProperty("--height", `max(2px, ${(100 * day[unit]) / peak}%)`);
        bars.append(bar);
        if (period === 7 || i === 0 || i === period - 1 || i === Math.floor(period / 2)) {
          const tick = document.createElement("span");
          tick.textContent = (period === 7 ? weekday : dayLabel).format(day.date);
          axis.append(tick);
        }
      }
      selectDay(index);
    }

    function renderHistory() {
      totals = history(jobs(), period);
      get("range").textContent = dates.formatRange(totals.days[0].date, totals.days.at(-1).date);
      get("count").textContent = number.format(totals.count);
      get("size").textContent = totals.missing && totals.missing === totals.count ? "—" : window.fmt.bytes(totals.bytes);
      get("size-label").textContent = totals.missing ? "Known size" : "Total size";
      const notes = [];
      if (totals.undated) notes.push("Daily totals exclude entries without a valid completion date.");
      if (totals.missing) notes.push("Size totals exclude " + downloads(totals.missing) + " with unknown size.");
      get("missing").hidden = !notes.length;
      get("missing").textContent = notes.join(" ");
      plot();
    }

    function refresh() {
      const all = jobs(), date = midnight(Date.now());
      // Polls mutate active rows in place. Speed and partial bytes never change these reports.
      if (previous === all && date === today && all.length === watched.length &&
          all.every((job, i) => job.status === watched[i].status && job.category === watched[i].category)) return;
      previous = all;
      watched = all.map(({ status, category }) => ({ status, category }));
      today = date;
      const focus = document.activeElement;
      get("empty").hidden = !!all.length;
      get("content").hidden = !all.length;
      const { status, types, sources } = breakdown(all, categories);
      get("list").textContent = downloads(all.length) + " in your list";
      renderGroup("status", status, views, all.length);
      renderGroup("types", types, categories, all.length);
      renderGroup("sources", sources, null, all.length);
      renderHistory();
      clearTimeout(timer);
      if (!all.length) {
        dialog.querySelector("#cancel").focus();
        return;
      }
      if (get("plot").hidden && (focus === bars || (!totals.count && get("metric").contains(focus)))) {
        dialog.querySelector("input[name=stats-period]:checked").focus();
      }
      timer = setTimeout(() => {
        if (bars.isConnected) refresh();
      }, new Date().setHours(24, 0, 0, 0) - Date.now() + 1);
    }

    dialog.addEventListener("close", () => clearTimeout(timer), { once: true });
    get("content").onchange = ({ target }) => {
      if (target.name === "stats-period") {
        period = Number(target.value);
        index = period - 1;
        renderHistory();
      } else if (target.name === "stats-unit") {
        unit = target.value;
        plot();
      }
    };
    bars.onpointermove = bars.onpointerdown = ({ target }) => {
      if (target.dataset.day != null && Number(target.dataset.day) !== index) selectDay(Number(target.dataset.day));
    };
    bars.onkeydown = (event) => {
      const keys = { ArrowLeft: index - 1, ArrowDown: index - 1, ArrowRight: index + 1,
        ArrowUp: index + 1, Home: 0, End: period - 1, PageUp: index + 7, PageDown: index - 7 };
      if (!Object.hasOwn(keys, event.key)) return;
      event.preventDefault();
      selectDay(keys[event.key]);
    };
    refresh();
    if (previous.length) dialog.querySelector("input[name=stats-period]:checked").focus({ preventScroll: true });
    return refresh;
  }

  window.RillStats = Object.freeze({ history, breakdown, open });
})();
