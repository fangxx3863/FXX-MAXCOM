import { cssVar } from "../cssvar";
import { fmtVal } from "../plotview";
import type { Analysis, Mode, Row } from "./types";

function range(series: Row[]): [number, number] {
  let lo = Infinity;
  let hi = -Infinity;
  for (const values of series) {
    for (const v of values) if (v != null && Number.isFinite(v)) {
      lo = Math.min(lo, v);
      hi = Math.max(hi, v);
    }
  }
  if (lo > hi) return [0, 1];
  const pad = lo === hi ? Math.max(1, Math.abs(lo) * 0.05) : (hi - lo) * 0.08;
  return [lo - pad, hi + pad];
}

/** XY 必须按照到达顺序连接，不能按 X 排序或把两个通道独立抽稀。 */
export function drawAnalysis(
  canvas: HTMLCanvasElement, data: Analysis, mode: Mode, dots: boolean, xStep: number, overlay: boolean,
) {
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  const w = canvas.clientWidth, h = canvas.clientHeight;
  if (w < 110 || h < 64) return;
  const dpr = Math.min(3, window.devicePixelRatio || 1);
  const width = Math.round(w * dpr), height = Math.round(h * dpr);
  if (canvas.width !== width) canvas.width = width;
  if (canvas.height !== height) canvas.height = height;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  if (!data.count || !data.series.length) return;
  const [first, second, derived] = data.series;
  const xy = mode === "xy";
  const lines = xy ? [second] : overlay ? [first, derived] : [first];
  const [ymin, ymax] = range(lines);
  const [xmin, xmax] = xy ? range([first]) : [0, Math.max(1, first.length - 1) * xStep];
  const ax = 64, ay = 18, bw = w - ax - 30, bh = h - ay - 30;
  const x = (v: number) => ax + bw * (v - xmin) / (xmax - xmin);
  const y = (v: number) => ay + bh * (ymax - v) / (ymax - ymin);
  const grid = cssVar("--border"), fg = cssVar("--fg-dim"), accent = cssVar("--accent"), ok = cssVar("--ok");
  ctx.font = "12px Consolas, monospace";
  ctx.lineWidth = 1;
  ctx.strokeStyle = grid;
  ctx.fillStyle = fg;
  ctx.beginPath();
  ctx.textAlign = "right";
  const rows = Math.min(8, Math.max(1, Math.floor(bh / 45)));
  for (let i = 0; i <= rows; i++) {
    const py = ay + (i / rows) * bh;
    ctx.moveTo(ax, py);
    ctx.lineTo(ax + bw, py);
    ctx.fillText(fmtVal(ymax - (ymax - ymin) * i / rows), ax - 7, py + 4, ax - 9);
  }
  ctx.textAlign = "center";
  const columns = Math.min(10, Math.max(1, Math.floor(bw / 95)));
  for (let i = 0; i <= columns; i++) {
    const px = ax + (i / columns) * bw;
    ctx.moveTo(px, ay);
    ctx.lineTo(px, ay + bh);
    ctx.fillText(fmtVal(xmin + (xmax - xmin) * i / columns), px, ay + bh + 19, 56);
  }
  ctx.stroke();
  lines.forEach((values, index) => {
    ctx.fillStyle = ctx.strokeStyle = index ? ok : accent;
    ctx.lineWidth = 1.6;
    ctx.beginPath();
    let drawing = false;
    for (let i = 0; i < values.length; i++) {
      const vx = xy ? first[i] : i * xStep, vy = values[i];
      if (vx == null || vy == null || !Number.isFinite(vx) || !Number.isFinite(vy)) {
        drawing = false;
        continue;
      }
      const px = x(vx), py = y(vy);
      if (xy && dots) {
        ctx.fillRect(px - 1.5, py - 1.5, 3, 3);
      } else if (drawing) {
        ctx.lineTo(px, py);
      } else {
        ctx.moveTo(px, py);
        ctx.fillRect(px - 1, py - 1, 2, 2);
        drawing = true;
      }
    }
    ctx.stroke();
  });
  const marker = mode === "time" ? data.trigger : data.peak?.bin;
  if (marker != null) {
    const px = x(marker * xStep);
    ctx.strokeStyle = ctx.fillStyle = cssVar("--warn") || "#ffb340";
    ctx.setLineDash([5, 4]);
    ctx.beginPath();
    ctx.moveTo(px, ay);
    ctx.lineTo(px, ay + bh);
    ctx.stroke();
    ctx.setLineDash([]);
    ctx.textAlign = px > w * 0.65 ? "right" : "left";
    ctx.fillText(data.peak ? fmtVal(data.peak.frequency) : "T", px, ay - 4);
    if (data.peak) {
      ctx.beginPath();
      ctx.arc(px, y(data.peak.amplitude), 3, 0, Math.PI * 2);
      ctx.fill();
    }
  }
}
