(() => {
  "use strict";

  const missing = "—";
  const units = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
  const localDate = new Intl.DateTimeFormat(undefined, {
    dateStyle: "medium",
    timeStyle: "short",
  });
  const known = (n) => Number.isFinite(n) && n >= 0;

  function bytes(n) {
    if (!known(n)) return missing;
    let unit = 0;
    // Promote at the rounding boundary so a compact label never reads "1024 KB".
    while (Math.round(n) >= 1024 && unit < units.length - 1) {
      n /= 1024;
      unit++;
    }
    const scale = unit === 0 || n >= 100 ? 1 : n >= 10 ? 10 : 100;
    return `${Math.round(n * scale) / scale} ${units[unit]}`;
  }

  function speed(n) {
    const size = bytes(n);
    return size === missing ? missing : size + "/s";
  }

  function phase(job, labels) {
    if (job.status !== "verifying") return labels?.[job.status] ?? job.status;
    // The worker clears the disk-save note when it starts the checksum.
    // Other finishing steps, such as extraction, have their own notes.
    return job.expected && !job.note ? "Verifying" : "Finishing";
  }

  function duration(seconds) {
    if (!known(seconds)) return missing;
    const s = Math.ceil(seconds);
    const m = Math.floor(s / 60);
    const h = Math.floor(m / 60);
    const pad = (n) => String(n).padStart(2, "0");
    if (h >= 24) return `${Math.floor(h / 24)}d ${pad(h % 24)}h`;
    if (h) return `${h}h ${pad(m % 60)}m`;
    if (m) return `${m}m ${pad(s % 60)}s`;
    return `${s}s`;
  }

  function etaRange(job, performance) {
    const bounds = performance?.eta_ranges?.[job.id];
    if (job.status !== "downloading" || !known(job.eta) || !bounds ||
        !known(bounds.fast) || !known(bounds.slow) || bounds.fast <= 0 ||
        job.eta < bounds.fast || job.eta > bounds.slow) return "";
    const compact = (n) => duration(n).replace(/ 00[smh]$/, "");
    const first = compact(bounds.fast), last = compact(bounds.slow);
    return first === last ? "" : first + "–" + last;
  }

  function percent(done, total) {
    if (!known(done) || !known(total) || total === 0) return missing;
    if (done >= total) return "100%";
    return Math.min(99, Math.round((done / total) * 100)) + "%";
  }

  function date(epochMs) {
    if (!Number.isFinite(epochMs)) return missing;
    const value = new Date(epochMs);
    return Number.isFinite(value.getTime()) ? localDate.format(value) : missing;
  }

  function host(url) {
    if (typeof url !== "string") return missing;
    try {
      return new URL(url).host || missing;
    } catch {
      return missing;
    }
  }

  function extension(name) {
    if (typeof name !== "string") return "FILE";
    const start = Math.max(name.lastIndexOf("/"), name.lastIndexOf("\\")) + 1;
    const dot = name.lastIndexOf(".");
    if (dot <= start) return "FILE";
    const suffix = name.slice(dot + 1);
    return /^[a-z0-9]{1,8}$/i.test(suffix) ? suffix.toUpperCase() : "FILE";
  }

  window.fmt = Object.freeze({ bytes, speed, phase, duration, etaRange, percent, date, host, extension });
})();
