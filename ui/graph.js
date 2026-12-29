// A minute of real observations, independent of the visible filters and rows.
// Only nonzero file speeds are stored, so the history stays small for large queues.
window.SpeedGraph = class SpeedGraph {
  constructor(canvas, describe) {
    this.canvas = canvas;
    this.describe = describe;
    this.samples = new Map();
    this.latest = { rate: 0, rates: new Map() };
    this.selected = null;
    this.cursor = null;
    this.timer = 0;
    this.frame = 0;
    const leave = () => {
      this.cursor = null;
      this.draw();
    };
    canvas.addEventListener("pointermove", (event) => {
      if (!this.span) return;
      this.cursor = Math.max(0, Math.min(120, Math.round(120 * (event.offsetX - this.left) / this.span)));
      this.draw();
    });
    for (const type of ["pointerleave", "pointercancel", "blur"]) canvas.addEventListener(type, leave);
    canvas.addEventListener("keydown", (event) => {
      if (!["Home", "End", "ArrowLeft", "ArrowRight", "Escape"].includes(event.key)) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.key === "Escape") return leave();
      const delta = event.key === "ArrowLeft" ? -2 : 2;
      this.cursor = event.key === "Home" ? 0 : event.key === "End" ? 120
        : Math.max(0, Math.min(120, (this.cursor ?? 120) + delta));
      this.draw();
    });
    new ResizeObserver(() => this.draw()).observe(canvas);
    new MutationObserver(() => this.draw()).observe(document.documentElement, { attributeFilter: ["class", "style"] });
    document.addEventListener("visibilitychange", () => this.draw());
  }

  select(job) {
    const id = job?.id || null;
    if (this.selected === id) return;
    this.selected = id;
    this.draw();
  }

  // A filter change must never add a sample. Called only on desktop observations.
  push(jobs, epochMs = Date.now()) {
    let rate = 0;
    const rates = new Map();
    for (const j of jobs) {
      if (j.status !== "downloading" || !Number.isFinite(j.speed) || j.speed <= 0) continue;
      rates.set(j.id, j.speed);
      rate += j.speed;
    }
    if (!rate && !this.latest.rate) return;
    this.latest = { rate, rates };
    const slot = Math.floor(epochMs / 500);
    this.samples.set(slot, this.latest);
    for (const at of this.samples.keys()) if (at < slot - 120 || at > slot) this.samples.delete(at);
    this.draw();
  }

  draw() {
    if (this.frame || document.hidden) return;
    this.frame = requestAnimationFrame(() => {
      this.frame = 0;
      this.paint();
    });
  }

  paint() {
    const canvas = this.canvas;
    const { width: w, height: h } = canvas.getBoundingClientRect();
    if (w < 80 || h < 40) return;
    const now = Date.now(), end = Math.floor(now / 500);
    for (const at of this.samples.keys()) if (at < end - 120 || at > end) this.samples.delete(at);
    // Only age off history while there is history left. A stopped queue can
    // go completely idle. A gap after the window was hidden has no samples.
    if (this.samples.size && !this.timer) {
      this.timer = setTimeout(() => {
        this.timer = 0;
        this.draw();
      }, 1000 - now % 1000);
    }
    const dpr = window.devicePixelRatio || 1;
    const width = Math.round(w * dpr), height = Math.round(h * dpr);
    if (canvas.width !== width) canvas.width = width;
    if (canvas.height !== height) canvas.height = height;
    const ctx = canvas.getContext("2d");
    const style = getComputedStyle(canvas);
    const ink = style.getPropertyValue("--text").trim(), accent = style.getPropertyValue("--flow-b").trim();
    ctx.setTransform(width / w, 0, 0, height / h, 0, 0);
    ctx.clearRect(0, 0, w, h);
    const samples = Array.from({ length: 121 }, (_, i) => this.samples.get(end - 120 + i));
    const peak = Math.max(0, ...samples.map(s => s?.rate || 0));
    canvas.classList.toggle("quiet", !peak);
    const unit = peak ? Math.max(0, Math.min(6, Math.floor(Math.log(peak) / Math.log(1024)))) : 2;
    const unitText = ["B", "KB", "MB", "GB", "TB", "PB", "EB"][unit];
    const factor = 1024 ** unit;
    const ceiling = peak / factor || 1;
    const decade = 10 ** Math.floor(Math.log10(ceiling));
    const topRate = ([1, 1.5, 2, 3, 4, 5, 6, 8, 10].find(n => n * decade >= ceiling) || 10) * decade;
    const left = this.left = topRate >= 1000 ? 44 : 35;
    const span = this.span = w - left - 13, top = 10, base = h - 23;
    const x = i => left + i / 120 * span;
    const y = value => base - (base - top) * value / factor / topRate;
    const n = value => String(Math.round(value * 100) / 100);
    ctx.font = '12px Bahnschrift, "Segoe UI", sans-serif';
    ctx.textBaseline = "middle";
    ctx.fillStyle = style.color;
    ctx.strokeStyle = style.color;
    ctx.lineWidth = 1;
    ctx.textAlign = "right";
    for (const fraction of [0, 0.5, 1]) {
      const line = Math.round(base - (base - top) * fraction) + 0.5;
      if (peak || fraction === 0) ctx.fillText(n(topRate * fraction), left - 9, line);
      ctx.beginPath();
      ctx.moveTo(left, line);
      ctx.lineTo(x(120), line);
      ctx.setLineDash(fraction ? [2, 4] : []);
      ctx.globalAlpha = fraction ? 0.28 : 0.45;
      ctx.stroke();
      ctx.globalAlpha = 1;
    }
    ctx.setLineDash([]);
    ctx.textAlign = "left";
    if (peak) ctx.fillText(unitText + "/s", 0, h - 7);
    for (let i = 0; i <= 120; i += span < 400 ? 60 : 30) {
      ctx.textAlign = i === 0 ? "left" : i === 120 ? "right" : "center";
      ctx.fillText(i === 120 ? "now" : (120 - i) / 2 + "s", x(i), h - 7);
    }

    ctx.lineCap = ctx.lineJoin = "round";
    const series = (value, color, fill, weight, markers) => {
      ctx.strokeStyle = color;
      ctx.lineWidth = weight;
      for (let i = 0; i <= 120; i++) {
        if (!samples[i]) continue;
        const first = i;
        const line = new Path2D();
        line.moveTo(x(i), y(value(samples[i])));
        while (samples[i + 1]) {
          i++;
          line.lineTo(x(i), y(value(samples[i])));
        }
        if (fill) {
          const area = new Path2D(line);
          area.lineTo(x(i), base);
          area.lineTo(x(first), base);
          ctx.fillStyle = fill;
          ctx.fill(area);
        }
        ctx.stroke(line);
        if (markers && (first === i || i >= 119)) {
          ctx.beginPath();
          ctx.arc(x(i), y(value(samples[i])), weight + 1, 0, 2 * Math.PI);
          ctx.fillStyle = color;
          ctx.fill();
          if (markers === "total" && i >= 119 && value(samples[i])) {
            ctx.beginPath();
            ctx.arc(x(i), y(value(samples[i])), 6, 0, 2 * Math.PI);
            ctx.lineWidth = 1;
            ctx.globalAlpha = .44;
            ctx.stroke();
            ctx.globalAlpha = 1;
          }
        }
      }
    };
    if (peak) {
      const shade = ctx.createLinearGradient(0, top, 0, base);
      shade.addColorStop(0, accent + "66");
      shade.addColorStop(1, accent + "06");
      const hasSelected = this.selected && samples.some(s => s?.rates.has(this.selected));
      // Draw boundaries between concurrent transfers. Stack the chosen file
      // at the bottom so its height always reads directly against the axis.
      const fileRate = s => s.rates.get(this.selected) || 0;
      if (hasSelected) series(fileRate, accent, shade, 1.6, "file");
      const layers = [...this.latest.rates.keys()].filter(id => id !== this.selected);
      if (layers.length > 1) {
        const sum = new Map();
        for (const s of samples) if (s) sum.set(s, fileRate(s));
        ctx.globalAlpha = .32;
        // The final boundary is the total drawn below.
        for (const id of layers.slice(0, -1)) {
          for (const [sample, value] of sum) sum.set(sample, value + (sample.rates.get(id) || 0));
          series(s => sum.get(s), accent, null, 1);
        }
        ctx.globalAlpha = 1;
      }
      series(s => s.rate, ink, hasSelected ? null : shade, 1.75, "total");
    }

    const cursor = this.cursor;
    if (cursor != null) {
      ctx.globalAlpha = .55;
      ctx.fillStyle = style.color;
      ctx.fillRect(x(cursor), top, 1, base - top);
      ctx.globalAlpha = 1;
      const sample = samples[cursor];
      if (sample) {
        ctx.beginPath();
        ctx.arc(x(cursor), y(sample.rate), 3.5, 0, 2 * Math.PI);
        ctx.fillStyle = ink;
        ctx.fill();
      }
    }
    const current = cursor == null ? this.latest : samples[cursor];
    this.describe(current?.rate, current ? current.rates.get(this.selected) || 0 : null,
      cursor == null ? null : (120 - cursor) / 2, unitText);
  }
};
