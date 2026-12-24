// 波形视口：纯逻辑（无 DOM / 无 uPlot），缩放、平移、跟随、量程都在这里算。
//
// 视口一律用「绝对样本序号」表示：引擎给每个样本一个单调递增的序号，换算成秒 / Hz
// 只影响刻度文字。这样无论数据怎么滚动、抽稀怎么变，用户看的都是同一批样本。
import type { PlotViewQuery } from "./types";

/** 最小可见跨度（样本数）：再放大只剩一两段折线，没有信息量 */
export const MIN_SPAN = 4;

export interface XRange {
  lo: number;
  hi: number;
}

/** 引擎报告的数据范围 [first, head) */
export interface Extent {
  first: number;
  head: number;
}

/** 两种模式的视口行为不同：逐点会滚动、可冻结；分包是固定横轴、整组刷新 */
export class Viewport {
  package = false;
  extent: Extent = { first: 0, head: 0 };
  /** 引擎缓冲容量；窗口比它还大时永远填不满，按容量显示 */
  capacity = Infinity;
  /**
   * 跟随态。逐点 = 贴着最新数据滚动；分包 = 始终显示整组（组长变化时自动适应）。
   * 用户缩放 / 平移后变为 false，此时以 range 为准。
   */
  follow = true;
  /** 逐点跟随时显示的样本数，0 = 全部缓冲 */
  span = 0;
  private range: XRange = { lo: 0, hi: 1 };
  /** 离开跟随前的窗口设置与当时的可见宽度：没缩放过就原样还给用户 */
  private before = { span: 0, width: 0 };

  /** 当前可见范围 */
  get x(): XRange {
    const { first, head } = this.extent;
    if (!this.follow) return { ...this.range };
    if (this.package || this.span <= 0) return { lo: first, hi: Math.max(head - 1, first + 1) };
    // 数据还不够一屏时从左往右填，填满后再滚动
    const span = Math.min(this.span, this.capacity - 1);
    const hi = Math.max(head - 1, first + span);
    return { lo: Math.max(hi - span, first), hi };
  }

  /** 新数据到达后更新范围；分包组长变短使视口落空时回到整组 */
  setExtent(e: Extent) {
    this.extent = e;
    if (!this.follow && this.package && this.range.lo >= e.head - 1) this.follow = true;
  }

  /**
   * 离开跟随、停在指定范围（收拢到数据范围内）。
   * 数据还没填满一屏时，右侧空白也算在范围内：否则一碰就跳成「铺满」，光标下的点不知去向。
   */
  private park(lo: number, hi: number) {
    const { first, head } = this.extent;
    const cur = this.x;
    const last = Math.max(head - 1, first + 1, cur.hi);
    const full = last - first;
    if (this.follow) this.before = { span: this.span, width: cur.hi - cur.lo };
    const span = Math.min(Math.max(hi - lo, Math.min(MIN_SPAN, full)), full);
    // 分包看到了整组 = 回到自动适应组长，组变长时才不会被截掉
    if (this.package && span >= full) {
      this.follow = true;
      return;
    }
    lo = Math.min(Math.max(lo, first), last - span);
    this.range = { lo, hi: lo + span };
    this.follow = false;
  }

  /**
   * 以 frac（0 = 左缘，1 = 右缘）处为不动点缩放，factor < 1 为放大。
   * 逐点跟随时，缩小或在最右端放大只改跨度、继续跟随：盯着最新数据调疏密是常见动作。
   */
  zoom(factor: number, frac: number) {
    const { lo, hi } = this.x;
    const { first, head } = this.extent;
    const last = Math.max(head - 1, first + 1);
    const span = Math.max((hi - lo) * factor, MIN_SPAN);
    if (this.follow && !this.package && (frac > 0.97 || factor > 1)) {
      // 数据已填满窗口、又缩到看得见全部时才算「全部」；还没填满就只是窗口变宽
      const all = hi <= last && span >= last - first;
      this.span = all ? 0 : Math.min(Math.round(span), this.capacity);
      return;
    }
    const at = lo + (hi - lo) * frac;
    const nlo = at - span * frac;
    this.park(nlo, nlo + span);
  }

  /** 平移，单位为视口宽度的比例；正数看更新的数据 */
  pan(frac: number) {
    const { lo, hi } = this.x;
    const d = (hi - lo) * frac;
    this.park(lo + d, hi + d);
  }

  /** 框选放大（0..1 的视口比例） */
  box(f0: number, f1: number) {
    const { lo, hi } = this.x;
    const [a, b] = f0 < f1 ? [f0, f1] : [f1, f0];
    this.park(lo + (hi - lo) * a, lo + (hi - lo) * b);
  }

  /** 停在当前画面（冻结） */
  hold() {
    const { lo, hi } = this.x;
    this.park(lo, hi);
  }

  /** 铺满全部数据但不恢复跟随（冻结时用） */
  showAll() {
    this.park(this.extent.first, this.extent.head - 1);
  }

  /** 停在最前 / 最后 */
  jump(to: "start" | "end") {
    const { lo, hi } = this.x;
    const { first, head } = this.extent;
    if (to === "start") this.park(first, first + (hi - lo));
    else this.park(head - 1 - (hi - lo), head - 1);
  }

  /** 恢复跟随；逐点模式保留当前缩放倍率，继续以同样的疏密滚动 */
  resume() {
    if (!this.follow && !this.package) {
      const s = this.range.hi - this.range.lo;
      const { first, head } = this.extent;
      const data = head - 1 - first;
      const same = (w: number) => Math.abs(s - w) < 1;
      // 没缩放过，或只是在还没填满的窗口里点了「铺满」：原来的窗口设置不变
      if (same(this.before.width) || (same(data) && data <= this.before.width)) this.span = this.before.span;
      else this.span = s >= data && data > this.before.width ? 0 : Math.max(Math.round(s), MIN_SPAN);
    }
    this.follow = true;
  }

  /** 全部复位：看全部数据并跟随 */
  reset() {
    this.follow = true;
    this.span = 0;
  }

  query(maxPoints: number, held: boolean): PlotViewQuery {
    if (this.follow) {
      const last = this.package ? 0 : this.span > 0 ? Math.ceil(this.span) + 1 : 0;
      return { last, max_points: maxPoints, held };
    }
    return {
      start: Math.max(0, Math.floor(this.range.lo)),
      end: Math.ceil(this.range.hi) + 1,
      max_points: maxPoints,
      held,
    };
  }
}

// ── 纵轴 ──

export type YRange = [number, number];

/** 一组数据的有限值范围；全空返回 null */
export function finiteRange(rows: ArrayLike<number | null>[]): YRange | null {
  let lo = Infinity;
  let hi = -Infinity;
  for (const r of rows) {
    for (let i = 0; i < r.length; i++) {
      const v = r[i];
      if (v == null || !Number.isFinite(v)) continue;
      if (v < lo) lo = v;
      if (v > hi) hi = v;
    }
  }
  return lo <= hi ? [lo, hi] : null;
}

function padded([lo, hi]: YRange): YRange {
  const span = hi - lo;
  // 恒定信号给一个与量级相称的窗口，否则直线会贴在边框上
  const pad = span > 0 ? span * 0.08 : Math.max(Math.abs(hi) * 0.1, 1e-3);
  return [lo - pad, hi + pad];
}

/**
 * 自动量程。
 * 实时刷新时带迟滞：越界立即放大，数据缩到不足六成才收紧 —— 否则噪声会让整张图上下抖。
 * 静止画面（sticky=false）总是贴合可见数据，放大后的小纹波才看得清。
 */
export function autoRange(prev: YRange | null, data: YRange | null, sticky: boolean): YRange {
  if (!data) return prev ?? [0, 1];
  const want = padded(data);
  if (!prev || !sticky) return want;
  const inside = data[0] >= prev[0] && data[1] <= prev[1];
  const roomy = want[1] - want[0] < (prev[1] - prev[0]) * 0.6;
  return inside && !roomy ? prev : want;
}

export function zoomRange([lo, hi]: YRange, factor: number, frac: number): YRange {
  const at = lo + (hi - lo) * frac;
  const span = Math.max((hi - lo) * factor, Math.max(Math.abs(at), 1e-9) * 1e-9);
  return [at - span * frac, at + span * (1 - frac)];
}

export function panRange([lo, hi]: YRange, frac: number): YRange {
  const d = (hi - lo) * frac;
  return [lo + d, hi + d];
}

// ── 横轴换算 ──

export interface XAxisCfg {
  /** 序号 0 对应的横坐标 */
  start: number;
  /** 相邻样本间隔 */
  step: number;
  unit: string;
}

export const X_INDEX: XAxisCfg = { start: 0, step: 1, unit: "" };

/** 逐点模式：给了采样率就按秒显示 */
export function streamAxis(fs: number): XAxisCfg {
  return fs > 0 && Number.isFinite(fs) ? { start: 0, step: 1 / fs, unit: "s" } : X_INDEX;
}

/** 步进允许写成 "10000/1024"：FFT 的频率分辨率就是 采样率 / 点数，不必先按计算器 */
export function parseStep(s: string): number {
  const m = s.trim().split("/");
  if (m.length > 2 || m.some((p) => !p.trim())) return NaN;
  const [a, b] = m.map(Number);
  const v = b === undefined ? a : a / b;
  return Number.isFinite(v) && v > 0 ? v : NaN;
}

/** 横轴就是样本序号本身，没有换算 */
export const isIndexAxis = (c: XAxisCfg) => c.start === 0 && c.step === 1 && !c.unit;

export const toX = (i: number, c: XAxisCfg) => c.start + i * c.step;

// ── 数值文字 ──

/** 去掉小数末尾的 0；科学计数只动尾数，不能碰指数（e+10） */
const trimZeros = (s: string) => {
  const [m, e] = s.split("e");
  const t = m.includes(".") ? m.replace(/\.?0+$/, "") : m;
  return e === undefined ? t : `${t}e${Number(e)}`;
};

/** 读数：小数取 6 位有效数字、去掉末尾的 0，整数逐位显示（计数器、24 位 ADC 要看末位）；null / NaN 显示 — */
export function fmtVal(v: number | null | undefined): string {
  if (v == null || !Number.isFinite(v)) return "—";
  if (v === 0) return "0";
  const a = Math.abs(v);
  if (a >= 1e15 || a < 1e-4) return v.toExponential(3);
  return a >= 1e5 ? trimZeros(v.toFixed(1)) : trimZeros(v.toPrecision(6));
}

/** 横坐标读数：至少 6 位有效数字，并保证相邻样本读得出差别（跑了半小时后 6 位只剩 10ms） */
export function fmtX(v: number, c: XAxisCfg): string {
  if (isIndexAxis(c)) return String(Math.round(v));
  const int = Math.floor(Math.log10(Math.max(Math.abs(v), c.step))) + 1;
  const digits = Math.min(15, Math.max(6, int + Math.ceil(-Math.log10(c.step) - 1e-9)));
  const s = Math.abs(v) < c.step * 1e-6 ? "0" : trimZeros(v.toPrecision(digits));
  return c.unit ? `${s} ${c.unit}` : s;
}

/** 能把间隔写准确所需的小数位（0.25 要两位，否则 0.75 会显示成 0.8） */
function decimalsOf(step: number): number {
  let d = 0;
  for (let s = step; d < 9 && Math.abs(s - Math.round(s)) > 1e-4 * s; s *= 10) d++;
  return d;
}

/** 坐标轴刻度：按刻度间隔决定小数位，同一根轴上位数一致；宽度受控以便多图左缘对齐 */
export function fmtTicks(vals: (number | null)[]): string[] {
  const nums = vals.filter((v): v is number => v != null);
  const top = Math.max(0, ...nums.map(Math.abs));
  let step = Infinity;
  for (let i = 1; i < nums.length; i++) step = Math.min(step, Math.abs(nums[i] - nums[i - 1]) || Infinity);
  if (!Number.isFinite(step)) step = top || 1;
  const e = top > 0 ? Math.floor(Math.log10(top)) : 0;
  const ed = decimalsOf(step / 10 ** e);
  // 大数上的小波动（8388600 ± 8）用科学计数会让每根刻度都一样，改为逐位显示
  if ((e >= 6 && ed <= 4) || (top > 0 && e < -3)) {
    const d = ed;
    return vals.map((v) => (v == null ? "" : v === 0 ? "0" : `${(v / 10 ** e).toFixed(d)}e${e}`));
  }
  const d = decimalsOf(step);
  return vals.map((v) => {
    if (v == null) return "";
    const s = v.toFixed(d);
    return Number(s) === 0 ? "0" : s;
  });
}

// ── 速率估计（仅作提示）──

/**
 * 由累计计数估算到达速率。USB / 串口驱动成批交付，单次间隔没有意义，
 * 只取近几秒的平均；这也是它只能当提示、不能擅自拿去换算时间轴的原因。
 */
export class RateMeter {
  private pts: [number, number][] = [];
  push(now: number, count: number) {
    const last = this.pts[this.pts.length - 1];
    if (last && count < last[1]) this.pts = [];
    this.pts.push([now, count]);
    while (this.pts.length > 2 && now - this.pts[0][0] > 3000) this.pts.shift();
  }
  reset() {
    this.pts = [];
  }
  /** `now`：给了就检查是否已经停收，停了不再报旧速率 */
  perSec(now?: number): number {
    if (this.pts.length < 2) return 0;
    const [t0, c0] = this.pts[0];
    const [t1, c1] = this.pts[this.pts.length - 1];
    const gap = (t1 - t0) / (this.pts.length - 1);
    if (now !== undefined && now - t1 > Math.max(2000, gap * 3)) return 0;
    return t1 - t0 < 500 ? 0 : ((c1 - c0) * 1000) / (t1 - t0);
  }
}
