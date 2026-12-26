// 演示模式的绘图后端：与 maxcom-core 的 PlotBuffer 同语义（绝对序号、冻结、min/max 分桶），
// 数据由序号唯一决定，截图和回归脚本每次看到的都是同一条曲线。
import type { ChannelMetrics, DataFormat, PlotCsvQuery, PlotViewDto, PlotViewQuery } from "./types";

interface Wave {
  package: boolean;
  epoch: number;
  rev: number;
  first: number;
  names: string[];
  units: string[];
  data: number[][];
  seq: number;
}

const RATE = 200; // 逐点：每秒点数
const PACK_RATE = 5; // 分包：每秒组数
const PACK_LEN = 512;

/** 可复现的伪随机噪声 */
function noise(i: number, k: number): number {
  const x = Math.sin(i * 12.9898 + k * 78.233) * 43758.5453;
  return (x - Math.floor(x)) * 2 - 1;
}

/** 速度环阶跃：目标每 600 点换一次，实际值二阶欠阻尼跟上，电流在瞬态出尖峰 */
function step(i: number): number[] {
  const n = i % 600;
  const [from, to] = Math.floor(i / 600) % 2 ? [1500, 500] : [500, 1500];
  const e = Math.exp(-n / 45);
  const actual = to + (from - to) * e * (Math.cos(n / 22) + 0.45 * Math.sin(n / 22));
  const current = 0.8 + ((to - from) / 1000) * 3.2 * e * Math.cos(n / 22) + 0.15 * Math.sin((2 * Math.PI * i) / 4);
  return [to, actual + noise(i, 1) * 4, current + noise(i, 2) * 0.05];
}

/** 一组频谱：两根谱峰 + 底噪，峰高随组号轻微起伏 */
function spectrum(seq: number): number[] {
  return Array.from({ length: PACK_LEN }, (_, k) => {
    const peak = (c: number, a: number) => a / (1 + ((k - c) / 1.2) ** 2);
    return peak(51, 80 + 6 * Math.sin(seq / 3)) + peak(153, 22 + 4 * Math.cos(seq / 4)) + 1.5 + noise(k, seq);
  });
}

/** `at`：d[0] 的绝对序号 */
export function metricsOf(d: number[], at = 0): ChannelMetrics | null {
  if (!d.length) return null;
  let [min, max, sum, sq] = [Infinity, -Infinity, 0, 0];
  for (const v of d) {
    min = Math.min(min, v);
    max = Math.max(max, v);
    sum += v;
    sq += v * v;
  }
  const mean = sum / d.length;
  const variance = Math.max(0, sq / d.length - mean * mean);
  return {
    count: d.length, last: d[d.length - 1], mean, std: Math.sqrt(variance), variance,
    min, max, peak_to_peak: max - min, rms: Math.sqrt(sq / d.length),
    min_at: at + d.indexOf(min), max_at: at + d.indexOf(max),
  };
}

export class MockPlot {
  private live = this.fresh(false);
  private held: Wave | null = null;
  private heldAt = 0;
  private capacity = 100_000;
  private fmtKey = "";
  private started = 0;
  /** 停表：回归脚本用 feed() 手动推进 */
  manual = false;

  private fresh(pkg: boolean, epoch = 0): Wave {
    return {
      package: pkg, epoch: epoch + 1, rev: 0, first: 0, seq: 0,
      names: pkg ? ["fft"] : ["target", "speed", "iq"],
      units: pkg ? ["mV"] : ["rpm", "rpm", "A"],
      data: pkg ? [[]] : [[], [], []],
    };
  }

  setFormat(f: DataFormat) {
    const key = JSON.stringify(f);
    if (key === this.fmtKey) return;
    this.fmtKey = key;
    this.live = this.fresh(f.type === "ascii_delimited" && f.split === "package", this.live.epoch);
    this.held = null;
    this.started = 0;
  }

  setCapacity(n: number) {
    this.capacity = Math.max(100, Math.min(1_000_000, Math.floor(n)));
    this.trim();
    this.live.rev++;
  }

  /** 刚清空的波形，供撤销 */
  private cleared: Wave | null = null;

  undoClear(): boolean {
    const was = this.cleared;
    if (!was) return false;
    this.cleared = null;
    if (!was.package) was.data.forEach((d, i) => d.push(...this.live.data[i]));
    this.live = { ...was, epoch: this.live.epoch + 1 };
    this.held = null;
    return true;
  }

  clear() {
    if (this.head) this.cleared = this.live;
    this.live = this.fresh(this.live.package, this.live.epoch);
    this.held = null;
    this.started = 0;
  }

  private get head(): number {
    return this.live.first + this.live.data[0].length;
  }

  private count(w: Wave): number {
    return w.package ? w.seq : w.first + w.data[0].length;
  }

  hold(on: boolean) {
    if (!on) this.held = null;
    else if (!this.held) {
      this.held = { ...this.live, data: this.live.data.map((d) => d.slice()) };
      this.heldAt = this.count(this.live);
    }
  }

  private trim() {
    const w = this.live;
    if (w.package) return;
    const drop = w.data[0].length - this.capacity;
    if (drop > 0) {
      for (const d of w.data) d.splice(0, drop);
      w.first += drop;
    }
  }

  /** 推进 n 个点（分包模式为 n 组） */
  feed(n: number) {
    if (n <= 0) return;
    const w = this.live;
    for (let k = 0; k < n; k++) {
      if (w.package) w.data = [spectrum(w.seq++)];
      else step(this.head).forEach((v, c) => w.data[c].push(v));
    }
    w.rev++;
    this.trim();
  }

  private advance() {
    if (this.manual) return;
    const now = performance.now();
    if (!this.started) this.started = now;
    const rate = this.live.package ? PACK_RATE : RATE;
    this.feed(Math.floor(((now - this.started) * rate) / 1000) + 1 - this.count(this.live));
  }

  private window(w: Wave, q: { start?: number; end?: number; last?: number }): [number, number] {
    const head = w.first + w.data[0].length;
    if (q.last != null) return [q.last ? Math.max(w.first, head - q.last) : w.first, head];
    const s = Math.min(head, Math.max(w.first, q.start ?? w.first));
    return [s, Math.max(s, Math.min(head, q.end ?? head))];
  }

  view(q: PlotViewQuery): PlotViewDto {
    this.advance();
    const w = q.held && this.held ? this.held : this.live;
    const head = w.first + w.data[0].length;
    const [start, end] = this.window(w, q);
    const base = {
      package: w.package, epoch: w.epoch, rev: w.rev, held: w === this.held,
      pending: this.held ? this.count(this.live) - this.heldAt : 0,
      first: w.first, head, start, end, capacity: this.capacity, errors: 0, config_error: null,
    };
    if (q.since && q.since[0] === w.epoch && q.since[1] === w.rev) {
      return { ...base, unchanged: true, bucket: 1, x0: 0, dx: 1, channels: [], series: [], metrics: [], preview: null };
    }
    const span = end - start;
    let bucket = 1;
    if (q.max_points && span > q.max_points) while ((span / bucket) * 2 > q.max_points) bucket *= 2;
    const from = bucket > 1 ? Math.max(w.first, Math.floor(start / bucket) * bucket) : start;
    const cut = w.data.map((d) => d.slice(start - w.first, end - w.first));
    const series = !q.max_points
      ? []
      : bucket === 1
        ? cut
        : w.data.map((d) => {
            const out: number[] = [];
            for (let i = from; i < end; i += bucket) {
              const b = d.slice(i - w.first, i - w.first + bucket);
              const lo = Math.min(...b);
              const hi = Math.max(...b);
              out.push(...(b.indexOf(lo) <= b.indexOf(hi) ? [lo, hi] : [hi, lo]));
            }
            return out;
          });
    const last = w.data.map((d) => (d.length ? d[d.length - 1] : null));
    const fields = w.names.map((name, i) => ({ name, value: last[i], unit: w.units[i] }));
    const raw = w.package
      ? `fft: ${w.data[0].slice(0, 24).map((v) => v.toFixed(1)).join(", ")}, …`
      : fields.map((f) => `${f.name}=${(f.value ?? 0).toFixed(2)}${f.unit}`).join(", ");
    return {
      ...base, unchanged: false, bucket, x0: from, dx: bucket > 1 ? bucket / 2 : 1,
      channels: w.names.map((name, i) => ({
        name, unit: w.units[i], last: last[i], len: w.data[i].length, seq: w.package ? w.seq : 0,
      })),
      series,
      metrics: cut.map((d) => metricsOf(d, start)),
      preview: head > w.first ? { raw, fields: fields.slice(0, 8), accepted: true, reason: null } : null,
    };
  }

  csv(q: PlotCsvQuery): string {
    const w = q.held && this.held ? this.held : this.live;
    const [start, end] = this.window(w, q);
    const pick = q.channels.length ? q.channels : w.names.map((_, i) => i);
    const head = ["index", ...(q.x_name ? [q.x_name] : []), ...pick.map((i) => `${w.names[i]}(${w.units[i]})`)];
    const rows = [head.join(",")];
    for (let i = start; i < end; i++) {
      const x = q.x_name ? [(q.x_start ?? 0) + i * (q.x_step ?? 1)] : [];
      rows.push([i, ...x, ...pick.map((c) => w.data[c][i - w.first])].join(","));
    }
    return `\ufeff${rows.join("\r\n")}\r\n`;
  }
}
