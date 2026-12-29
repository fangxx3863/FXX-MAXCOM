// 浏览器演示版没有 Tauri，直接从 MockPlot 的原始采样窗口取数。设备数据始终走 Rust。
import type { MockPlot } from "../mockplot";
import type { Analysis, AnalysisQuery, Row } from "./types";

type Signal = (row: Row) => number;
const value = (v: number | null | undefined) => v == null ? NaN : v;
const finite = (v: number) => Number.isFinite(v) ? v : null;

function formula(text: string): Signal {
  if (!text) return () => NaN;
  if (text.length > 256) throw "formula";
  const tokens = text.toLowerCase().match(/[a-z]+|[0-9.]+|[^\s]/g) ?? [];
  let i = 0;
  function eat(token: string) {
    if (tokens[i] !== token) return false;
    i++;
    return true;
  }
  function expr(min = 0, depth = 0): Signal {
    if (depth > 24) throw "formula";
    const op = tokens[i++];
    let fn: Signal;
    if (op === "-") {
      const right = expr(3, depth + 1);
      fn = (row) => -right(row);
    } else if (op === "ch") {
      const ch = Number(tokens[i++]);
      if (!Number.isInteger(ch) || ch <= 0) throw "formula";
      fn = (row) => value(row[ch - 1]);
    } else if (Number.isFinite(Number(op))) {
      fn = () => Number(op);
    } else {
      if (op !== "(" && !eat("(")) throw "formula";
      const arg = expr(0, depth + 1);
      if (op === "(") fn = arg;
      else if (op === "sqrt") fn = (row) => Math.sqrt(arg(row));
      else if (op === "abs") fn = (row) => Math.abs(arg(row));
      else if (op === "diff") {
        let prev = NaN;
        fn = (row) => {
          const v = arg(row), d = v - prev;
          prev = v;
          return d;
        };
      } else if (op === "avg" && eat(",")) {
        const n = Number(tokens[i++]);
        if (!Number.isInteger(n) || n < 1 || n > 8192) throw "formula";
        const buf: number[] = [];
        let sum = 0, at = 0;
        fn = (row) => {
          const v = arg(row);
          if (!Number.isFinite(v)) { buf.length = at = sum = 0; return NaN; }
          sum += v - (buf[at] ?? 0);
          buf[at] = v;
          at = (at + 1) % n;
          return sum / buf.length;
        };
      } else throw "formula";
      if (!eat(")")) throw "formula";
    }
    while (true) {
      const sign = tokens[i];
      const priority = sign === "+" || sign === "-" ? 1 : sign === "*" || sign === "/" ? 2 : -1;
      if (priority < min) break;
      i++;
      const left: Signal = fn, right = expr(priority + 1, depth + 1);
      fn = (row) => {
        const a = left(row), b = right(row);
        return sign === "+" ? a + b : sign === "-" ? a - b : sign === "*" ? a * b : b ? a / b : NaN;
      };
    }
    return fn;
  }
  const fn = expr();
  if (i !== tokens.length) throw "formula";
  return fn;
}

function spectrum(values: Row, { rate, window, db }: NonNullable<AnalysisQuery["fft"]>) {
  const n = values.length;
  const mean = values.reduce<number>((sum,v) => sum + value(v), 0) / n;
  let gain = 0;
  const real = values.map((v, i) => {
    if (v == null) throw "gap";
    const c = Math.cos(2 * Math.PI * i / n);
    const w = window === "hann" ? 0.5 - 0.5 * c : window === "hamming" ? 0.54 - 0.46 * c : 1;
    gain += w;
    return w * (v - mean);
  });
  const imag = new Float64Array(n);
  for (let i = 1, j = 0; i < n; i++) {
    let bit = n >> 1;
    for (; j & bit; bit >>= 1) j ^= bit;
    j ^= bit;
    if (i < j) [real[i], real[j]] = [real[j], real[i]];
  }
  for (let len = 2; len <= n; len *= 2) {
    for (let k = 0; k < len / 2; k++) {
      const angle = -2 * Math.PI * k / len, c = Math.cos(angle), s = Math.sin(angle);
      for (let a = k; a < n; a += len) {
        const b = a + len / 2;
        const r = c * real[b] - s * imag[b], im = c * imag[b] + s * real[b];
        real[b] = real[a] - r;
        imag[b] = imag[a] - im;
        real[a] += r;
        imag[a] += im;
      }
    }
  }
  const bins = [];
  let peak: Analysis["peak"] = null;
  for (let i = 0; i <= n / 2; i++) {
    const v = i === 0 ? Math.abs(mean) : Math.hypot(real[i], imag[i]) * (i && i < n / 2 ? 2 : 1) / gain;
    const amplitude = db ? 20 * Math.log10(Math.max(v, 1e-12)) : v;
    bins.push(amplitude);
    if (i && v > 1e-12 && (!peak || amplitude > peak.amplitude)) peak = { bin: i, frequency: rate * i / n, amplitude };
  }
  return { series: [bins], peak };
}

export class DemoAnalysis {
  private key = "";
  private seen = 0;
  private rows: Row[] = [];
  private shot: Row[] = [];
  private at = -1;
  private pending = -1;
  private prev = NaN;
  private math: Signal = () => NaN;

  sample(plot: MockPlot, q: AnalysisQuery | null): Analysis | null {
    if (!q) { this.key = ""; return null; }
    const { config: c, fft } = q;
    const { trigger: t, length: n } = c;
    const wave = c.external ? null : plot.view({ last: 8192, max_points: 8192, held: q.held });
    const key = JSON.stringify([c, wave?.epoch]);
    const fresh = key !== this.key || (wave && wave.start > this.seen && !(t.mode === "single" && this.shot.length));
    if (fresh) {
      this.math = formula(c.formula);
      this.key = key;
      this.seen = wave ? Math.max(wave.start, wave.head - n) : 0;
      this.rows = [];
      this.shot = [];
      this.pending = this.at = -1;
      this.prev = NaN;
    }
    const head = wave?.head ?? this.seen + q.rows.length;
    const first = this.seen;
    for (; this.seen < head; this.seen++) {
      if (t.mode === "single" && this.shot.length) break;
      const row = wave ? wave.series.map((s) => s[this.seen - wave.start]) : q.rows[this.seen - first];
      const m = finite(this.math(row));
      const sample = [c.x == null ? m : row[c.x] ?? null, c.y == null ? m : row[c.y] ?? null, m];
      this.rows[this.seen % n] = sample;
      const v = value(row[t.channel]), prev = this.prev;
      this.prev = v;
      if (t.mode === "off" || (wave ? fresh : this.seen - first < q.seed)) continue;
      const crossed = t.edge === "rising" ? prev < t.level && v >= t.level : t.edge === "falling" ? prev > t.level && v <= t.level
        : t.edge === "above" ? v >= t.level : v <= t.level;
      if (this.pending < 0 && crossed && this.rows.length > t.pre) this.pending = this.seen + n - t.pre - 1;
      if (this.pending === this.seen) {
        this.shot = this.latest(n, this.seen + 1);
        this.at = this.seen;
        this.pending = -1;
      }
    }
    const live = t.mode === "off" || (t.mode === "auto" && this.pending < 0 && (this.at < 0 || head - this.at > n));
    const frame = live ? this.latest(n, head) : this.shot;
    const status = live ? "live" : this.pending >= 0 ? "collecting" : !frame.length ? "waiting" : t.mode === "single" ? "latched" : "fired";
    const out: Analysis = { status, count: frame.length, trigger: live || !frame.length ? null : t.pre, series: [], peak: null };
    if (fft && frame.length < n) return { ...out, count: 0 };
    if (fft) return { ...out, ...spectrum(frame.map((r) => r[0]), fft) };
    return { ...out, series: [0, 1, 2].map((i) => frame.map((r) => r[i])) };
  }

  private latest(n: number, end: number) {
    const len = this.rows.length;
    return Array.from({ length: len }, (_, i) => this.rows[(end - len + i) % n]);
  }
}
