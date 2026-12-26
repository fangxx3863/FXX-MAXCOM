// 波形图导出为 PNG：把格子里的画布、DOM 柱状表与图例合成一张图（跟随主题或论文白底风格）。
import { CH_COLORS } from "./plot";
import { cssVar } from "../cssvar";

/** 图表导出样式：theme=跟随主题；paper=论文风格（白底仿 LaTeX） */
export type ChartStyle = "theme" | "paper";

interface ExportPalette {
  bg: string;
  track: string;
  border: string;
  fg: string;
  dim: string;
  fontTitle: string;
  fontLabel: string;
  fontMono: string;
}

const FONT_SANS_TITLE = '700 13px "Segoe UI", "Microsoft YaHei", sans-serif';
const FONT_SANS_LABEL = '12px "Segoe UI", "Microsoft YaHei", sans-serif';
const FONT_SANS_MONO = '600 12px Consolas, "Cascadia Mono", monospace';
const FONT_SERIF_TITLE = '700 13px "Times New Roman", "Cambria Math", Georgia, serif';
const FONT_SERIF_LABEL = '12px "Times New Roman", Georgia, serif';
const FONT_SERIF_MONO = '600 12px "Times New Roman", "Cambria Math", Georgia, serif';

export function getChartStyle(): ChartStyle {
  try {
    const raw = localStorage.getItem("maxcom.settings");
    if (raw) {
      const st = JSON.parse(raw) as { chartStyle?: ChartStyle };
      if (st.chartStyle === "paper") return "paper";
    }
  } catch {
    /* ignore */
  }
  return "theme";
}

/** 导出图像色板：跟随主题（读当前 CSS 变量）或论文风格（白底灰字衬线） */
function getExportPalette(style: ChartStyle = getChartStyle()): ExportPalette {
  if (style === "paper") {
    return {
      bg: "#ffffff",
      track: "#f2f2f2",
      border: "#c9c9c9",
      fg: "#000000",
      dim: "#555555",
      fontTitle: FONT_SERIF_TITLE,
      fontLabel: FONT_SERIF_LABEL,
      fontMono: FONT_SERIF_MONO,
    };
  }
  return {
    bg: cssVar("--bg2") || "#1b1e24",
    track: cssVar("--bg3") || "#23272f",
    border: cssVar("--border") || "#2c313a",
    fg: cssVar("--fg") || "#dce0e8",
    dim: cssVar("--fg-dim") || "#8b919c",
    fontTitle: FONT_SANS_TITLE,
    fontLabel: FONT_SANS_LABEL,
    fontMono: FONT_SANS_MONO,
  };
}

/** 论文风格下 uPlot 画布自己的颜色：先按它重画一遍再合成，见 PlotPage.copyChartPng */
export const PAPER_CANVAS = { grid: "#d9d9d9", axis: "#333333", fg: "#000000" };

/** 圆角矩形路径（避免依赖 ctx.roundRect） */
function roundRectPath(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, r: number): void {
  const rr = Math.min(r, w / 2, h / 2);
  ctx.beginPath();
  ctx.moveTo(x + rr, y);
  ctx.arcTo(x + w, y, x + w, y + h, rr);
  ctx.arcTo(x + w, y + h, x, y + h, rr);
  ctx.arcTo(x, y + h, x, y, rr);
  ctx.arcTo(x, y, x + w, y, rr);
  ctx.closePath();
}

/** 同屏(子图)模式：把格子右侧柱状表(.bar-side)按实际渲染合成到 PNG 上 */
function drawBarSide(ctx: CanvasRenderingContext2D, side: HTMLElement, cellRect: DOMRect, pal: ExportPalette): void {
  const pad = 10;
  side.querySelectorAll<HTMLElement>(".bar-meter").forEach((m) => {
    if (m.classList.contains("hidden")) return;
    const mr = m.getBoundingClientRect();
    if (mr.width <= 1 || mr.height <= 1) return;
    const mx = mr.left - cellRect.left;
    const my = mr.top - cellRect.top;
    roundRectPath(ctx, mx, my, mr.width, mr.height, 8);
    ctx.fillStyle = pal.bg;
    ctx.fill();
    ctx.strokeStyle = pal.border;
    ctx.lineWidth = 1;
    ctx.stroke();
    // 头部：色标 + 通道名（长标题按表体宽度截断「…」防溢出）
    const head = m.querySelector<HTMLElement>(".bar-head");
    let hy = my + pad;
    if (head) {
      const swatch = head.querySelector<HTMLElement>(".bar-swatch");
      const sw = swatch ? getComputedStyle(swatch).backgroundColor : CH_COLORS[0];
      const label = head.textContent?.trim() ?? "";
      ctx.fillStyle = sw;
      ctx.fillRect(mx + pad, hy, 9, 9);
      ctx.fillStyle = pal.dim;
      ctx.font = pal.fontLabel;
      ctx.textAlign = "left";
      ctx.textBaseline = "middle";
      const headLeft = mx + pad;
      const headRight = mx + mr.width - pad;
      const labelX = headLeft + 15; // 色标 9 + 间距 6
      const maxW = Math.max(0, headRight - labelX);
      let text = label;
      if (ctx.measureText(text).width > maxW) {
        while (text.length && ctx.measureText(text + "…").width > maxW) text = text.slice(0, -1);
        text += "…";
      }
      ctx.fillText(text, labelX, hy + 5);
      hy += 9 + 6;
    }
    // 轨道 + 填充条 + 当前值
    const track = m.querySelector<HTMLElement>(".bar-track");
    if (track) {
      const tr = track.getBoundingClientRect();
      const tx = tr.left - cellRect.left;
      const ty = tr.top - cellRect.top;
      const tw = tr.width;
      const th = tr.height;
      roundRectPath(ctx, tx, ty, tw, th, 5);
      ctx.fillStyle = pal.track;
      ctx.fill();
      ctx.strokeStyle = pal.border;
      ctx.stroke();
      const fill = track.querySelector<HTMLElement>(".bar-fill");
      if (fill) {
        const fc = getComputedStyle(fill).backgroundColor;
        const pct = Math.max(0, Math.min(1, (parseFloat(fill.style.height) || 0) / 100));
        const fh = pct * th;
        ctx.fillStyle = fc;
        ctx.globalAlpha = 0.9;
        ctx.fillRect(tx + 1, ty + th - fh, tw - 2, fh);
        ctx.globalAlpha = 1;
      }
      const val = track.querySelector<HTMLElement>(".bar-val");
      if (val) {
        ctx.fillStyle = pal.fg;
        ctx.font = pal.fontMono;
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.fillText(val.textContent ?? "", tx + tw / 2, ty + th / 2);
        ctx.textAlign = "left";
      }
    }
    // 量程（低/高）
    const range = m.querySelector<HTMLElement>(".bar-range");
    if (range) {
      const rr = range.getBoundingClientRect();
      const rcX = rr.left - cellRect.left;
      const rcY = rr.top - cellRect.top + rr.height / 2;
      ctx.fillStyle = pal.dim;
      ctx.font = pal.fontMono;
      ctx.textBaseline = "middle";
      ctx.textAlign = "left";
      ctx.fillText(range.querySelector<HTMLElement>(".lo")?.textContent ?? "", rcX, rcY);
      ctx.textAlign = "right";
      ctx.fillText(range.querySelector<HTMLElement>(".hi")?.textContent ?? "", rr.right - cellRect.left, rcY);
      ctx.textAlign = "left";
    }
  });
}

/** 把图表格子（标题 + 画布 + 图例标签）合成为一张 PNG。画布在调用时就同步拷走，之后可以立即重画 */
export async function composePng(
  charts: { cell: HTMLElement; series: { label: string; color: string }[] }[],
): Promise<Blob | null> {
  // 各图按屏幕上的相对位置贴到一张上
  const rects = charts.map((c) => c.cell.getBoundingClientRect());
  const [x0, y0] = [Math.min(...rects.map((r) => r.left)), Math.min(...rects.map((r) => r.top))];
  const rect = new DOMRect(x0, y0, Math.max(...rects.map((r) => r.right)) - x0, Math.max(...rects.map((r) => r.bottom)) - y0);
  if (!(rect.width > 0 && rect.height > 0)) return null;
  const cv = document.createElement("canvas");
  // 按屏幕像素密度出图，高分屏上导出的字和线才不糊
  const k = Math.max(1, devicePixelRatio || 1);
  cv.width = Math.round(rect.width * k);
  cv.height = Math.round(rect.height * k);
  const ctx = cv.getContext("2d")!;
  ctx.scale(k, k);
  const pal = getExportPalette();
  ctx.fillStyle = pal.bg; // 与主题底色一致（paper 为白）
  ctx.fillRect(0, 0, rect.width, rect.height);
  charts.forEach(({ cell, series }, i) => {
    ctx.save();
    ctx.translate(rects[i].left - x0, rects[i].top - y0);
    drawChart(ctx, cell, series, rects[i], pal);
    ctx.restore();
  });
  return await new Promise<Blob | null>((res) => cv.toBlob(res, "image/png"));
}

function drawChart(
  ctx: CanvasRenderingContext2D,
  cell: HTMLElement,
  series: { label: string; color: string }[],
  rect: DOMRect,
  pal: ReturnType<typeof getExportPalette>,
) {
  // 画布逐个按位置贴上
  cell.querySelectorAll("canvas").forEach((c) => {
    const r = c.getBoundingClientRect();
    ctx.drawImage(c, r.left - rect.left, r.top - rect.top, r.width, r.height);
  });
  // 同屏(子图)模式：格子右侧的柱状表是 DOM（非 canvas），需按实际渲染手动合到图上
  cell.querySelectorAll<HTMLElement>(".bar-side").forEach((side) => drawBarSide(ctx, side, rect, pal));
  // 图例：通道名是 DOM 元素，不在画布里，手动画色标 + 标签
  ctx.textBaseline = "middle";
  let lx = 12;
  for (const s of series) {
    ctx.strokeStyle = s.color;
    ctx.lineWidth = 3;
    ctx.beginPath();
    ctx.moveTo(lx, 14);
    ctx.lineTo(lx + 16, 14);
    ctx.stroke();
    ctx.fillStyle = pal.dim;
    ctx.font = pal.fontLabel;
    ctx.fillText(s.label, lx + 21, 14.5);
    lx += 21 + ctx.measureText(s.label).width + 18;
    if (lx > rect.width - 60) break; // 放不下就截断
  }
}

export function downloadBlob(blob: Blob, name: string) {
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = name;
  a.click();
  window.setTimeout(() => URL.revokeObjectURL(a.href), 5000);
}
