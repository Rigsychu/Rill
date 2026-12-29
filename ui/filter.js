(() => {
  "use strict";

  const active = new Set(["connecting", "downloading", "retrying", "verifying", "pausing"]);
  const viewOf = (status) => (active.has(status) ? "active" : status);
  const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
  const fold = (text) => text.toLowerCase().normalize("NFD").replace(/\p{M}/gu, "");
  const known = (n) => Number.isFinite(n) && n >= 0;

  function hostname(url) {
    try {
      const host = new URL(url).hostname;
      // URL encodes internationalized domains as Punycode. Keep the original
      // hostname searchable too, excluding credentials, port and the rest of the URL.
      if (!host.includes("xn--")) return host;
      const raw = /^[a-z][a-z\d+.-]*:\/\/(?:[^/?#\\]*@)?([^:/?#\\]+)/i.exec(url.trim());
      return raw ? host + " " + raw[1] : host;
    } catch {
      return "";
    }
  }

  function sortValue(job, sort) {
    switch (sort) {
      case "name":
      case "status":
        return job[sort] || null;
      case "size":
        return known(job.total) ? job.total : null;
      case "progress":
        return known(job.done) && known(job.total) && job.total > 0 ? job.done / job.total : null;
      case "speed":
        return known(job.speed) ? job.speed : null;
      case "added":
        return Number.isFinite(job.created) ? job.created : null;
      default:
        return null;
    }
  }

  function filter(jobs, { view = "all", category = "all", search = "", sort = "queue", desc = false } = {}) {
    const terms = fold(search).match(/\S+/g) || [];
    const result = jobs.filter((job) => {
      if (view !== "all" && viewOf(job.status) !== view) return false;
      if (category !== "all" && job.category !== category) return false;
      if (!terms.length) return true;
      const text = fold([job.name, hostname(job.url), job.folder].join(" "));
      return terms.every((term) => text.includes(term));
    });

    if (sort === "queue") return result;
    return result.sort((left, right) => {
      const a = sortValue(left, sort);
      const b = sortValue(right, sort);
      // Missing values stay at the end in either direction.
      if (a === null) return b === null ? 0 : 1;
      if (b === null) return -1;
      const order = typeof a === "string" ? collator.compare(a, b) : a - b;
      return desc ? -order : order;
    });
  }

  function counts(jobs) {
    const result = {
      all: jobs.length,
      active: 0,
      queued: 0,
      scheduled: 0,
      paused: 0,
      failed: 0,
      completed: 0,
    };
    for (const job of jobs) result[viewOf(job.status)]++;
    return result;
  }

  window.RillList = Object.freeze({ filter, counts });
})();
