import katex from "katex";
import type { IconName } from "../../icons";

// ── 类型 ──
export interface ToolController {
  destroy?(): void;
  snapshot?(): Record<string, string>;
  applySnapshot?(snap: Record<string, string>): void;
}

export interface ToolDef {
  id: string;
  icon: IconName;
  title: string;
  desc: string;
  build: (host: HTMLElement) => ToolController;
}

export function math(src: string): string {
  return katex.renderToString(src, { throwOnError: false, displayMode: false });
}

// ── 小工具 ──
export function num(v: string): number | null {
  const n = Number.parseFloat(v);
  return Number.isFinite(n) ? n : null;
}

export function fmt(v: number, digits = 6): string {
  if (!Number.isFinite(v)) return "—";
  if (v === 0) return "0";
  if (Math.abs(v) >= 1e12 || (Math.abs(v) < 1e-6 && Math.abs(v) > 0)) return v.toExponential(4);
  // 小于 1 时按有效数字留位：固定 6 位小数会把 0.0000025 显示成 0.000003
  const lead = Math.abs(v) < 1 ? -1 - Math.floor(Math.log10(Math.abs(v))) : 0;
  const s = v.toFixed(digits + lead);
  return s.replace(/(\.\d*?)0+$/, "$1").replace(/\.$/, "");
}

export function esc(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

// 电阻/电容的可读单位格式化（避免一大串 0）
export function fmtOhm(v: number): string {
  if (!Number.isFinite(v)) return "—";
  if (v >= 1e6) return `${fmt(v / 1e6)} MΩ`;
  if (v >= 1e3) return `${fmt(v / 1e3)} kΩ`;
  if (v >= 1) return `${fmt(v)} Ω`;
  if (v >= 1e-3) return `${fmt(v * 1e3)} mΩ`;
  if (v >= 1e-6) return `${fmt(v * 1e6)} µΩ`;
  return `${fmt(v)} Ω`;
}

export function fmtCap(pf: number): string {
  if (!Number.isFinite(pf)) return "—";
  if (pf >= 1e12) return `${fmt(pf / 1e12)} F`;
  if (pf >= 1e9) return `${fmt(pf / 1e9)} mF`;
  if (pf >= 1e6) return `${fmt(pf / 1e6)} µF`;
  if (pf >= 1e3) return `${fmt(pf / 1e3)} nF`;
  return `${fmt(pf)} pF`;
}

// ── 通用工程计数法 ──
// 把数值缩放进 [1e-3, 1e3) 的尾数并配 SI 前缀：0.00002 F → 20 µF、500000 Ω → 500 kΩ、
// 5000 W → 5 kW；而 0.5 W、6 W、0.1 s、0.005 J、0.0628 Ω 等本例原值保持不动，
// 避免把已可读的小数值强行压成 mW/mJ/mΩ。
function engScale(v: number): { m: number; p: string } {
  if (!Number.isFinite(v)) return { m: v, p: "" };
  if (v === 0) return { m: 0, p: "" };
  const a = Math.abs(v);
  if (a >= 1e9) return { m: v / 1e9, p: "G" };
  if (a >= 1e6) return { m: v / 1e6, p: "M" };
  if (a >= 1e3) return { m: v / 1e3, p: "k" };
  if (a >= 1e-3) return { m: v, p: "" };
  if (a >= 1e-6) return { m: v * 1e6, p: "µ" };
  if (a >= 1e-9) return { m: v * 1e9, p: "n" };
  return { m: v * 1e12, p: "p" };
}

// 值+单位 一体字符串：如 20 µF、500 kΩ、5 kW。
export function fmtEng(v: number, unit: string): string {
  if (!Number.isFinite(v)) return "—";
  const { m, p } = engScale(v);
  return `${fmt(m)} ${p}${unit}`.trim();
}

// 把「数值放 input、单位放 tool-suffix span」的输出赋值：数值按工程计数缩放到尾数，
// span 文字设为 前缀+单位（如 500 | kΩ）。返回一个 setter 供 update 复用。
export function setEng(input: HTMLInputElement, baseUnit: string): (v: number) => void {
  const sfx = input.parentElement?.querySelector<HTMLElement>(".tool-suffix");
  return (v: number) => {
    if (!Number.isFinite(v)) { input.value = ""; if (sfx) sfx.textContent = baseUnit; return; }
    if (v === 0) { input.value = "0"; if (sfx) sfx.textContent = baseUnit; return; }
    const { m, p } = engScale(v);
    input.value = fmt(m);
    if (sfx) sfx.textContent = p + baseUnit;
  };
}
