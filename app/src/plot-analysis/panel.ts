import { t } from "../i18n";
import { fmtVal } from "../plotview";
import type { PlotViewDto } from "../types";
import type { Analysis, AnalysisApi, AnalysisQuery, Mode, Row } from "./types";
import { drawAnalysis } from "./chart";

const label = (key: string) => t("plot.analysis." + key);
const CAPACITY = 8192;
const choices = {
  time: ["time", "fft", "xy"],
  length: ["64", "128", "256", "512", "1024", "2048", "4096", "8192"],
  window: ["rect", "hann", "hamming"],
  unit: ["linear", "db"],
  style: ["path", "dots"],
  trigger: ["off", "auto", "normal", "single"],
  edge: ["rising", "falling", "above", "below"],
  pre: ["0", "10", "25", "50", "75", "90"],
  source: ["stream", "protocol"],
} as const;
type OptionKey = keyof typeof choices;
type Channel = "x" | "y" | "channel";

function el<K extends keyof HTMLElementTagNameMap>(tag: K, cls = "", text = "") {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text) node.textContent = text;
  return node;
}

function choice(select: HTMLSelectElement, value: string, text: string) {
  const option = el("option", "", text);
  option.value = value;
  select.append(option);
}

function field(name: string, input: HTMLElement) {
  const node = el("label");
  node.append(el("span", "", name), input);
  return node;
}

/** 单独保存已解码的协议记录，不写回传输层，也不与同一批原始字节的解析结果拼接。 */
class ProtocolRows {
  names: string[] = [];
  private last: Row = [];
  private records: Row[] = [];
  head = 0;

  append(values: Readonly<Record<string, number>>) {
    let changed = false;
    for (const [key, value] of Object.entries(values)) {
      if (!key || !Number.isFinite(value)) continue;
      let i = this.names.indexOf(key);
      if (i < 0) {
        if (this.names.length >= 64) continue;
        i = this.names.push(key) - 1;
      }
      this.last[i] = value;
      changed = true;
    }
    if (changed) this.records[this.head++ % CAPACITY] = this.last.slice();
  }

  slice(start: number) {
    const rows: Row[] = [];
    for (let i = Math.max(start, this.head - CAPACITY); i < this.head; i++) rows.push(this.records[i % CAPACITY]);
    return rows;
  }
}

/** 共享原绘图页的刷新节拍和采样率。默认时域模式不申请分析缓冲。 */
export class AnalysisPanel {
  private bar = el("div", "analysis-bar");
  private panel = el("div", "analysis-panel");
  private canvas = el("canvas");
  private status = el("div", "analysis-status");
  private legend = el("div", "analysis-legend");
  private fields = new Map<string, HTMLLabelElement>();
  private selects = new Map<OptionKey | Channel, HTMLSelectElement>();
  private math = el("input");
  private expression = el("input");
  private threshold = el("input");
  private rate = el("input");
  private fs: HTMLInputElement;
  private arm = el("button", "plot-btn", label("arm"));
  private modes = el("div", "seg");
  private mode: Mode = "time";
  private selected = { x: "0", y: "1", channel: "0" };
  private rawNames: string[] = [];
  private channelsKey = "";
  private protocol = new ProtocolRows();
  private delivered = 0;
  private seed = 0;
  private revision = 0;
  private armed = 0;
  private requested = false;
  private last: Analysis | null = null;
  private renderedKey = "";
  private size: ResizeObserver;
  private disposed = false;

  constructor(
    private root: HTMLElement,
    private api: AnalysisApi,
    private refresh: () => void,
  ) {
    this.fs = root.querySelector<HTMLInputElement>("#plot-fs")!;
    root.querySelector("#plot-controls")!.after(this.bar);
    root.querySelector("#plot-main")!.after(this.panel);
    const head = el("div", "analysis-header");
    head.append(this.legend, this.status);
    const body = el("div", "analysis-canvas");
    body.append(this.canvas);
    this.panel.append(head, body);
    this.size = new ResizeObserver(() => this.repaint());
    this.size.observe(body);
    this.bar.append(this.modes);
    for (const mode of choices.time) {
      const b = el("button", "", label(mode));
      b.type = "button";
      b.dataset.analysis = mode;
      b.addEventListener("click", () => {
        this.mode = mode;
        this.changed(false);
      });
      this.modes.append(b);
    }
    const add = (key: string, input: HTMLElement, title = label(key)) => {
      input.dataset.analysis = key;
      const wrapper = field(title, input);
      this.fields.set(key, wrapper);
      this.bar.append(wrapper);
    };
    const select = (key: OptionKey | Channel) => {
      const s = el("select");
      if (key in choices) for (const v of choices[key as OptionKey]) {
        choice(s, v, key === "length" ? v : key === "pre" ? v + "%" : label(v));
      }
      add(key, s);
      this.selects.set(key, s);
      return s;
    };
    select("source");
    select("x");
    select("y");
    select("style");
    select("length").value = "256";
    select("window").value = "hann";
    select("unit");
    this.rate.type = "number";
    this.rate.min = "0";
    this.rate.step = "any";
    this.rate.placeholder = "f/Fs";
    add("rate", this.rate, "Fs (Hz)");
    this.fs.addEventListener("change", () => { this.rate.value = this.fs.value; this.changed(false); });
    this.math.type = "checkbox";
    add("math", this.math);
    this.expression.maxLength = 256;
    this.expression.spellcheck = false;
    this.expression.value = "avg(CH1, 8)";
    this.expression.title = label("formulaHelp");
    add("formula", this.expression, "M =");
    select("trigger");
    select("channel");
    select("edge");
    this.threshold.type = "number";
    this.threshold.value = "0";
    this.threshold.step = "any";
    add("level", this.threshold);
    select("pre").value = "25";
    this.arm.type = "button";
    this.arm.dataset.analysis = "arm";
    this.arm.addEventListener("click", () => this.changed(true));
    this.bar.append(this.arm);
    this.bar.addEventListener("change", (e) => {
      const target = e.target as HTMLInputElement;
      const key = target.dataset.analysis!;
      if (key === "rate") {
        this.fs.value = Number(target.value) > 0 ? target.value : "";
        this.fs.dispatchEvent(new Event("change"));
        return;
      }
      if (key === "x" || key === "y" || key === "channel") this.selected[key] = target.value;
      if (!this.math.checked) {
        if (this.selected.x === "math") this.selected.x = "0";
        if (this.selected.y === "math") this.selected.y = "1";
      }
      this.changed(!["style", "unit", "window"].includes(key));
    });
    this.sync();
  }

  private value(key: OptionKey) {
    return this.selects.get(key)!.value;
  }

  private get external() {
    return this.value("source") === "protocol";
  }

  get active() {
    return this.mode !== "time" || this.math.checked || this.value("trigger") !== "off" || this.external;
  }

  private sync() {
    this.rate.value = this.fs.value;
    const show = (key: string, on: boolean) => this.fields.get(key)!.classList.toggle("hidden", !on);
    const trig = this.value("trigger") !== "off";
    for (const b of this.modes.children) {
      const active = (b as HTMLElement).dataset.analysis === this.mode;
      b.classList.toggle("on", active);
      b.setAttribute("aria-pressed", String(active));
    }
    show("source", this.protocol.head > 0);
    show("x", this.active);
    show("y", this.mode === "xy");
    show("style", this.mode === "xy");
    show("length", this.active);
    for (const k of ["window", "unit", "rate"]) show(k, this.mode === "fft");
    for (const k of ["channel", "edge", "level", "pre"]) show(k, trig);
    show("formula", this.math.checked);
    this.arm.classList.toggle("hidden", !trig);
    this.root.classList.toggle("plot-analyzing", this.active);
    this.syncChannels();
  }

  private syncChannels() {
    const names = this.external ? this.protocol.names : this.rawNames;
    const key = JSON.stringify([names, this.math.checked, this.selected]);
    if (key === this.channelsKey) return;
    this.channelsKey = key;
    for (const field of ["x", "y", "channel"] as const) {
      const select = this.selects.get(field)!;
      select.replaceChildren();
      const amount = Math.max(names.length, Number(this.selected[field]) + 1 || 1);
      for (let i = 0; i < amount; i++) {
        const ch = "CH" + (i + 1);
        choice(select, String(i), names[i] && names[i] !== ch ? ch + " · " + names[i] : ch);
      }
      if (field !== "channel" && this.math.checked) choice(select, "math", "M");
      select.value = this.selected[field];
    }
  }

  private changed(arm: boolean) {
    if (arm) {
      this.armed++;
      this.delivered = 0;
      this.seed = this.protocol.head;
    }
    this.last = null;
    this.revision++;
    this.sync();
    this.render();
    this.refresh();
  }

  /** 顶栏的计数和速率取自正在显示的信号源。冻结时保留最后一次绘制的序号。 */
  protocolInfo(held: boolean) {
    if (!this.external) return null;
    const head = held && this.last ? this.delivered : this.protocol.head;
    return { head, first: Math.max(0, head - CAPACITY), package: false, skipped: 0 };
  }

  appendSignals(values: Readonly<Record<string, number>>) {
    const fresh = this.protocol.head === 0;
    this.protocol.append(values);
    if (fresh && this.protocol.head) {
      this.selects.get("source")!.value = "protocol";
      this.changed(true);
    }
  }

  clear() {
    this.protocol = new ProtocolRows();
    this.selects.get("source")!.value = "stream";
    this.changed(true);
  }

  snapshot() {
    const out: Record<string,string> = { mode: this.mode, math: this.math.checked ? "1" : "", formula: this.expression.value, level: this.threshold.value };
    for (const [key, input] of this.selects) if (key !== "source") out[key] = input.value;
    return JSON.stringify(out);
  }

  restore(text: string) {
    try {
      const st = JSON.parse(text || "{}") as Record<string, string>;
      if (choices.time.includes(st.mode as Mode)) this.mode = st.mode as Mode;
      this.math.checked = st.math === "1";
      if (typeof st.formula === "string") this.expression.value = st.formula.slice(0, 256);
      if (Number.isFinite(Number(st.level))) this.threshold.value = String(Number(st.level));
      for (const [key, input] of this.selects) {
        const v = st[key];
        if (key === "source") continue;
        if (key === "x" || key === "y" || key === "channel") {
          if (Number.isInteger(Number(v)) && Number(v) >= 0 && Number(v) < 512) this.selected[key] = String(Number(v));
          else if (key !== "channel" && this.math.checked && v === "math") this.selected[key] = v;
        } else if ([...input.options].some((o) => o.value === v)) input.value = v;
      }
    } catch { /* 旧快照保留默认时域 */ }
    this.sync();
  }

  private query(held: boolean): AnalysisQuery {
    const length = Number(this.value("length"));
    const channel = (s: string) => s === "math" ? null : Number(s);
    const start = Math.max(this.delivered, this.protocol.head - CAPACITY);
    const rows = this.external ? this.protocol.slice(start) : [];
    const requestedRate = Number(this.fs.value);
    return {
      config: {
        x: channel(this.selected.x),
        y: channel(this.selected.y),
        formula: this.math.checked ? this.expression.value.trim() : "",
        external: this.external,
        length,
        trigger: {
          mode: this.value("trigger") as AnalysisQuery["config"]["trigger"]["mode"],
          edge: this.value("edge") as AnalysisQuery["config"]["trigger"]["edge"],
          channel: Number(this.selected.channel),
          level: Number(this.threshold.value),
          pre: Math.floor(length * Number(this.value("pre")) / 100),
          arm: this.armed,
        },
      },
      fft: this.mode === "fft" ? {
        window: this.value("window") as NonNullable<AnalysisQuery["fft"]>["window"],
        db: this.value("unit") === "db",
        rate: requestedRate > 0 ? requestedRate : 1,
      } : null,
      held, rows, seed: Math.max(0, this.seed - start),
    };
  }

  async tick(dto: PlotViewDto, held: boolean) {
    if (this.disposed) return;
    if (!this.active) {
      if (this.requested) {
        this.requested = false;
        await this.api.plotAnalysis?.(null);
      }
      return;
    }
    this.rawNames = dto.channels.map((ch) => ch.name);
    this.syncChannels();
    if (document.activeElement !== this.rate) this.rate.value = this.fs.value;
    if (held && this.last) return;
    const rev = this.revision;
    const key = [rev, this.external ? this.protocol.head : dto.rev, dto.epoch, this.fs.value].join("/");
    if (key === this.renderedKey && this.last) return;
    const head = this.protocol.head;
    const q = this.query(held);
    try {
      if (!this.external && dto.package) throw "package";
      if (this.math.checked && !q.config.formula) throw "formula";
      if (!this.api.plotAnalysis) throw "unavailable";
      this.requested = true;
      const result = await this.api.plotAnalysis(q);
      if (this.disposed || rev !== this.revision) return;
      if (!result) throw "unavailable";
      if (q.config.external) this.delivered = head;
      this.last = result;
      this.renderedKey = key;
      this.render();
    } catch (err) {
      if (this.disposed || rev !== this.revision) return;
      this.last = null;
      this.render();
      const code = String(err);
      this.status.textContent = label(["package", "formula", "gap", "rate", "length", "level"].includes(code) ? "error." + code : "error");
    }
  }

  private render() {
    const data = this.last;
    const name = (key: "x" | "y") => this.selects.get(key)!.selectedOptions[0]?.textContent ?? "";
    const rate = Number(this.fs.value);
    const unit = rate > 0 ? "Hz" : "f/Fs";
    const fft = this.mode === "fft";
    const overlay = this.mode === "time" && this.math.checked && this.selected.x !== "math";
    const legend = [name("x")];
    if (this.mode === "xy") legend.push(name("y"));
    if (overlay) legend.push("M = " + this.expression.value);
    if (fft) legend.push(unit, label(this.value("unit")));
    this.legend.textContent = legend.join("   /   ");
    this.legend.title = this.legend.textContent;
    this.canvas.classList.toggle("hidden", !data?.count);
    this.status.textContent = data ? label(data.status) : "";
    if (!data) return;
    if (!data.count && data.status === "live") this.status.textContent = label("filling");
    if (data.peak) this.status.textContent += " · " + label("peak") + " " + fmtVal(data.peak.frequency) + " " + unit + " · " + fmtVal(data.peak.amplitude);
    const step = fft && data.count ? (rate > 0 ? rate : 1) / data.count : 1;
    drawAnalysis(this.canvas, data, this.mode, this.value("style") === "dots", step, overlay);
  }

  repaint() {
    if (this.last) this.render();
  }

  destroy() {
    this.disposed = true;
    this.size.disconnect();
  }
}
