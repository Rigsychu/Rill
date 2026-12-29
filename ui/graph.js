// The current: the last 60 seconds of combined speed, drawn as a stream.
// It repaints on new samples, once a second while samples remain, and on hover.
window.SpeedGraph = class SpeedGraph {
  constructor(canvas) {
    this.canvas = canvas;
    this.samples = new Map();
    canvas.addEventListener("pointermove", (e) => {
      this.hover = e.offsetX;
      this.draw();
    });
    const leave = () => {
      this.hover = null;
      this.draw();
    };
    canvas.addEventListener("pointerleave", leave);
    canvas.addEventListener("pointercancel", leave);
    new ResizeObserver(() => this.draw()).observe(canvas);
    // An idle graph has no other reason to repaint when the theme changes.
    new MutationObserver(() => this.draw()).observe(document.documentElement, { attributeFilter: ["class", "style"] });
    this.draw();
  }

  push(bytesPerSecond, epochMs = Date.now()) {
    if (!Number.isFinite(bytesPerSecond) || bytesPerSecond < 0 || !Number.isFinite(epochMs)) return;
    const second = Math.floor(epochMs / 1000);
    const sample = this.samples.get(second) || { mean: 0, count: 0 };
    sample.mean += (bytesPerSecond - sample.mean) / ++sample.count;
    this.samples.set(second, sample);
    this.draw();
  }

  draw() {
    const now = Date.now(),
      end = Math.floor(now / 1000);
    for (const t of this.samples.keys()) {
      if (t < end - 59 || t > end) this.samples.delete(t);
    }
    const canvas = this.canvas;
    const { width: w, height: h } = canvas.getBoundingClientRect();
    if (w <= 40 || h <= 30) return;
    const dpr = window.devicePixelRatio || 1;
    const width = Math.round(w * dpr),
      height = Math.round(h * dpr);
    if (canvas.width !== width) canvas.width = width;
    if (canvas.height !== height) canvas.height = height;
    const ctx = canvas.getContext("2d"),
      style = getComputedStyle(canvas),
      ink = style.color,
      // Six-digit hex values, so an alpha pair can be appended.
      tail = style.getPropertyValue("--flow-a").trim(),
      head = style.getPropertyValue("--flow-b").trim();
    ctx.setTransform(width / w, 0, 0, height / h, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const left = 2,
      top = 19,
      base = h - 11,
      step = (w - left - 14) / 59,
      x = (i) => left + step * i;
    // Still water: a baseline with a mark every ten seconds.
    ctx.fillStyle = ink;
    ctx.globalAlpha = 0.28;
    ctx.fillRect(left, base, x(59) - left, 1);
    for (let i = 59; i >= 0; i -= 10) ctx.fillRect(x(i) - 0.5, base, 1, 5);
    ctx.globalAlpha = 1;
    if (!this.samples.size) return;

    // Advance the window even when the source goes quiet.
    if (!this.timer)
      this.timer = setTimeout(
        () => {
          this.timer = null;
          this.draw();
        },
        1000 - (now % 1000),
      );

    const values = Array.from({ length: 60 }, (_, i) => this.samples.get(end - 59 + i)?.mean);
    const peak = Math.max(1, ...values.filter(Number.isFinite));
    const y = values.map((v) => (v == null ? null : base - (base - top) * (v / peak)));
    ctx.font = '500 11px Bahnschrift, "Segoe UI", sans-serif';
    ctx.textBaseline = "middle";
    if (peak > 1) {
      ctx.fillStyle = ink;
      ctx.globalAlpha = 0.22;
      for (let at = left; at < x(59); at += 7) ctx.fillRect(at, top, 2, 1);
      ctx.globalAlpha = 1;
      if (this.hover == null) ctx.fillText("Peak " + window.fmt.speed(peak), left, 10);
    }

    const flow = ctx.createLinearGradient(left, 0, x(59), 0);
    flow.addColorStop(0, tail + "40");
    flow.addColorStop(0.55, tail);
    flow.addColorStop(1, head);
    const depth = ctx.createLinearGradient(0, top, 0, base);
    depth.addColorStop(0, head + "4d");
    depth.addColorStop(1, tail + "08");
    ctx.lineCap = ctx.lineJoin = "round";
    const dot = (i) => {
      ctx.beginPath();
      ctx.arc(x(i), y[i], 3, 0, Math.PI * 2);
      ctx.fillStyle = head;
      ctx.fill();
    };
    // Limit tangents to the smaller adjacent slope, flattening local extrema.
    const slope = (i) => {
      const a = y[i] - (y[i - 1] ?? y[i]),
        b = (y[i + 1] ?? y[i]) - y[i];
      return a * b > 0 ? (Math.sign(a) * Math.min(Math.abs(a), Math.abs(b))) / 3 : 0;
    };
    // The surface, or a layer below it at a fraction of its height.
    const layer = (from, to, scale) => {
      const path = new Path2D(),
        at = (v) => base - (base - v) * scale;
      path.moveTo(x(from), at(y[from]));
      for (let i = from; i < to; i++)
        path.bezierCurveTo(
          x(i) + step / 3,
          at(y[i] + slope(i)),
          x(i + 1) - step / 3,
          at(y[i + 1] - slope(i + 1)),
          x(i + 1),
          at(y[i + 1]),
        );
      return path;
    };
    const last = y.findLastIndex((v) => v != null);
    for (let i = 0; i <= last; i++) {
      if (y[i] == null) continue;
      const start = i;
      while (y[i + 1] != null) i++;
      const surface = layer(start, i, 1);
      const area = new Path2D(surface);
      area.lineTo(x(i), base);
      area.lineTo(x(start), base);
      ctx.fillStyle = depth;
      ctx.fill(area);
      ctx.strokeStyle = flow;
      ctx.lineWidth = 1;
      [0.76, 0.52, 0.28].forEach((scale, n) => {
        ctx.globalAlpha = 0.5 - n * 0.13;
        ctx.stroke(layer(start, i, scale));
      });
      ctx.globalAlpha = 1;
      ctx.lineWidth = 2.25;
      ctx.stroke(surface);
      if (start === i || i === last) dot(i);
    }
    // Ripples mark a live reading, never a stale or stopped one.
    if (last >= 58 && values[last] > 0) {
      ctx.strokeStyle = head;
      ctx.lineWidth = 1;
      for (const [r, alpha] of [
        [6.5, 0.6],
        [10.5, 0.28],
      ]) {
        ctx.globalAlpha = alpha;
        ctx.beginPath();
        ctx.arc(x(last), y[last], r, 0, Math.PI * 2);
        ctx.stroke();
      }
      ctx.globalAlpha = 1;
    }

    if (this.hover == null) return;
    const i = Math.max(0, Math.min(59, Math.round((this.hover - left) / step)));
    ctx.globalAlpha = 0.5;
    ctx.fillStyle = ink;
    ctx.fillRect(x(i) - 0.5, top - 3, 1, base - top + 3);
    ctx.globalAlpha = 1;
    if (y[i] == null) return;
    dot(i);
    // The label sits above the plot, so it never covers the reading.
    const label = window.fmt.speed(values[i]) + (i === 59 ? " now" : " · " + (59 - i) + "s ago");
    const size = ctx.measureText(label).width;
    ctx.fillStyle = ink;
    ctx.fillText(label, Math.max(left, Math.min(w - size - 2, x(i) - size / 2)), 10);
  }
};
