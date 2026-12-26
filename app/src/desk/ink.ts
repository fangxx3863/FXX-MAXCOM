// 有几套配色的次要字、红字太淡（Solarized 浅色只有 2:1）。配色本身不动：换配色时量一遍，
// 不够 4.5:1 的往前景色靠，写进新界面自己的 --dim / --red，日志的 ANSI 色同理。
import { cssVar } from "../cssvar";

const root = document.documentElement;
type Rgb = [number, number, number];
let pen: CanvasRenderingContext2D | null | undefined;

function rgb(c: string): Rgb | null {
  const hex = /^#([0-9a-f]{6})$/i.exec(c.trim());
  if (hex) return [0, 2, 4].map((i) => parseInt(hex[1].slice(i, i + 2), 16)) as Rgb;
  if (pen === undefined) pen = document.createElement("canvas").getContext?.("2d", { willReadFrequently: true }) ?? null;
  if (!pen) return null; // 没有画布的环境（jsdom）：不处理
  pen.fillStyle = c;
  pen.fillRect(0, 0, 1, 1);
  const px = pen.getImageData(0, 0, 1, 1) as ImageData | undefined;
  return px ? ([...px.data].slice(0, 3) as Rgb) : null;
}
const lum = (c: Rgb) => {
  const [r, g, b] = c.map((x) => ((x /= 255) <= 0.03928 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const ratio = (a: Rgb, b: Rgb) => {
  const [x, y] = [lum(a), lum(b)];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
};

/** 把 c 往前景色靠，直到它在三档底色上都够 4.5:1；本来就够的原样返回 */
function lift(c: string): string {
  const from = rgb(c);
  const to = rgb(cssVar("--fg"));
  const bgs = ["--bg", "--bg2", "--bg3"].map((k) => rgb(cssVar(k)));
  if (!from || !to || bgs.some((b) => !b)) return c;
  let v = from;
  for (let k = 0; k < 1 && bgs.some((b) => ratio(v, b!) < 4.5); ) {
    k += 0.05;
    v = from.map((x, i) => Math.round(x + (to[i] - x) * k)) as Rgb;
  }
  return v === from ? c : `rgb(${v.join(",")})`;
}

const seen = new Map<string, string>();
/** 用户自己选的颜色（染色规则）写成字时用：太淡就加深一点 */
export function legible(c: string): string {
  if (!/^(#|rgb)/i.test(c)) return c;
  let v = seen.get(c);
  if (!v) seen.set(c, (v = lift(c)));
  return v;
}

const ANSI = ["red", "gray", "cyan", "magenta", "yellow", "green", "blue"].map((n) => `--ansi-${n}`);
let last = "";
/** 换了配色后调用；返回颜色是否真的变了 */
export function refreshInk(): boolean {
  const now = ["--bg", "--fg", "--fg-dim", "--err"].map(cssVar).join();
  if (now === last) return false;
  last = now;
  seen.clear();
  for (const k of ANSI) root.style.removeProperty(k);
  root.style.setProperty("--dim", lift(cssVar("--fg-dim")));
  root.style.setProperty("--red", lift(cssVar("--err-text") || cssVar("--err")));
  for (const k of ANSI) {
    const c = cssVar(k);
    const v = c && lift(c);
    if (v && v !== c) root.style.setProperty(k, v);
  }
  const danger = rgb(cssVar("--danger"));
  if (danger) root.style.setProperty("--on-danger", ratio(danger, [255, 255, 255]) >= 4.5 ? "#fff" : "#000");
  return true;
}
