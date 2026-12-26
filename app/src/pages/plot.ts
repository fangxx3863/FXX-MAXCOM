// 绘图页：uPlot 波形（纵向子图 / 单图叠加）+ 垂直柱状表。
//
// 两种数据模式（由引擎的格式配置决定）：
//   逐点 —— 每行追加一个点，波形随时间滚动；看历史时冻结一份快照，后台继续采集
//   分包 —— 每行是一整组数据（FFT、一段 ADC 采样…），新组整体替换；缩放范围跨刷新保持
//
// 数据由本页主动拉取：视口变化即取对应窗口，引擎按像素预算抽稀，本页不留全量数据。
// 视口数学在 plotview.ts，手势在 plotinteract.ts，这里只做编排与渲染。
import uPlot from "uplot";
import "uplot/dist/uPlot.min.css";
import type { ChannelMetrics, PlotCsvQuery, PlotViewDto, PlotViewQuery } from "../types";
import { pickSavePath } from "../api";
import { icon } from "../icons";
import { t } from "../i18n";
import { attachAxisGestures, attachPlotGestures, wheelFactor } from "../plotinteract";
import {
  autoRange, finiteRange, fmtTicks, fmtVal, fmtX, isIndexAxis, panRange, RateMeter, toX, Viewport, X_INDEX, zoomRange,
  type XAxisCfg, type YRange,
} from "../plotview";
import { composePng, downloadBlob, getChartStyle, PAPER_CANVAS } from "./plotexport";
import { cssVar } from "../cssvar";
import { DESK } from "../skin";

export const CH_COLORS = ["#4da3ff", "#33cc70", "#ffb340", "#ff5544", "#c792ea", "#33d1d1", "#f7a8b8", "#a3e635"];

export type ViewMode = "waveform" | "bars" | "both";
export type PlotLayout = "subplots" | "overlay";

/** 绘图页用到的后端能力（SessionApi 的子集，便于测试替身） */
export interface PlotApi {
  plotView(q: PlotViewQuery): Promise<PlotViewDto>;
  plotHold(on: boolean): Promise<void>;
  plotClear(): Promise<void>;
  plotUndoClear(): Promise<boolean>;
  plotSkipByte(): Promise<void>;
  /** 返回行数；浏览器演示模式下 path 为 null，返回 CSV 文本 */
  plotExportCsv(path: string | null, q: PlotCsvQuery): Promise<number | string>;
}

/** Y 轴范围预设（key 与下拉 value 一致；null = 自动缩放） */
export const Y_PRESETS: Record<string, [number, number] | null> = {
  auto: null,
  s8: [-128, 127],
  u8: [0, 255],
  s16: [-32768, 32767],
  u16: [0, 65535],
  s32: [-2147483648, 2147483647],
  u32: [0, 4294967295],
  pm1: [-1, 1],
  pm100: [-100, 100],
  pm1000: [-1000, 1000],
};

/** 通道显示设置。按通道名记忆：设备换了打印顺序，颜色与增益仍跟着同名信号走 */
export interface ChState {
  visible: boolean;
  gain: number;
  offset: number;
  color: string;
  /** 用户改的名字，空 = 用设备给的 */
  alias: string;
  /** 叠加图里用右侧 Y 轴（转速与电流同图时量级差太多） */
  right: boolean;
}

interface Meter {
  root: HTMLElement;
  swatch: HTMLElement;
  fill: HTMLElement;
  val: HTMLElement;
  loEl: HTMLElement;
  hiEl: HTMLElement;
  range: YRange | null;
}

type YKey = "y" | "y2";

/** 一张图：叠加模式承载全部通道，子图模式各一个 */
interface Chart {
  u: uPlot;
  cell: HTMLElement;
  body: HTMLElement;
  tag: HTMLElement | null;
  channels: number[];
  auto: Record<YKey, YRange | null>;
  manual: Record<YKey, YRange | null>;
  detach: (() => void)[];
}

/** 测量光标 A / B 的位置（绝对样本序号，数据滚动时跟着样本走） */
interface Marks {
  a: number;
  b: number;
}

/** 子图数不超过它时纵向堆叠共用时间轴；更多则排成网格 */
const STACK_MAX = 6;
/** 网格布局的最小列宽 */
const PLOT_MIN_COL = 340;
/** 每个波形的最小高度：放不下就让容器滚动，不把波形压扁 */
const MIN_PLOT_H = 120;
/** Y 轴固定宽度：堆叠的子图左缘才能对齐 */
const Y_AXIS_W = 58;
/** 能放心发给前端的每通道点数上下限 */
const POINTS_MIN = 400;
/** 通道不多时至少取这么多点：默认窗口（2000）内就是原始样本，悬停读数才准 */
const POINTS_RAW = 2400;
const POINTS_MAX = 8000;

/** 横轴刻度间隔候选；按样本序号显示时只用整数 */
const X_INCRS = Array.from({ length: 27 }, (_, k) => [1, 2, 5].map((m) => m * 10 ** (k - 12))).flat();
const X_INCRS_INT = X_INCRS.filter((v) => v >= 1);

let syncSeq = 0;

export function defaultChState(i: number): ChState {
  return { visible: true, gain: 1, offset: 0, color: CH_COLORS[i % CH_COLORS.length], alias: "", right: false };
}

export class PlotPage {
  /** 视口（测试与控件只读访问） */
  readonly view = new Viewport();

  private holder: HTMLElement;
  private barsEl: HTMLElement;
  private chbar: HTMLElement;
  private info: HTMLElement;
  private liveBtn: HTMLButtonElement;
  private empty: HTMLElement;
  private measureEl: HTMLElement;

  private charts: Chart[] = [];
  private meters: Meter[] = [];
  private sideBars = false;
  private sync = uPlot.sync(`plot-${++syncSeq}`);
  private pal = { grid: "", axis: "", fg: "" };

  private ch: ChState[] = [];
  /** 按名字保存的通道设置（随标签页持久化） */
  /** 键来自设备：无原型对象，名字叫 constructor / __proto__ 也只是普通键 */
  private chMap: Record<string, ChState> = Object.create(null);
  /** 手动量程按图的身份保存，隐藏别的通道、切换显示方式都不影响 */
  private manual = new Map<string, Chart["manual"]>();
  /** 实际 Y 轴宽度：刻度文字放不下时加宽，所有图一起变，左缘保持对齐 */
  private axisW = Y_AXIS_W;
  /** 测量光标处的原始样本：图上可能已抽稀，光标也可能在可见范围之外 */
  private markVals = new Map<number, { rev: string; vals: (number | null)[] }>();
  private markBusy = new Set<number>();
  private expanded = new Set<string>();

  private yPreset: YRange | null = null;
  private viewMode: ViewMode = "waveform";
  private layout: PlotLayout = "subplots";
  private xCfg: XAxisCfg = X_INDEX;
  private marks: Marks | null = null;

  private dto: PlotViewDto | null = null;
  private held = false;
  private holdChain: Promise<unknown> = Promise.resolve();
  private lastKey = "";
  private busy = false;
  private dirty = false;
  private structure = "";
  private rate = new RateMeter();
  /** 视口 / 冻结 / 模式变化时通知控件条（窗口下拉、冻结按钮、分包开关） */
  onViewChange: (() => void) | null = null;
  /** 点击信息栏的速率提示：采用为采样率 */
  onAdoptRate: ((hz: number) => void) | null = null;
  /** 解析预览 / 错误计数更新 */
  onStatus: ((d: PlotViewDto) => void) | null = null;
  /** 需要告诉用户的事（导出失败等） */
  onNotice: ((msg: string, isError: boolean) => void) | null = null;
  private cleanup: (() => void)[] = [];

  constructor(
    private root: HTMLElement,
    private api: PlotApi,
    /** 控件所在的范围：新界面的通道表在右栏，不在绘图页里 */
    private host: HTMLElement = root,
  ) {
    const q = <T extends HTMLElement>(s: string) => host.querySelector<T>(s)!;
    this.holder = q("#plot-holder");
    this.barsEl = q("#plot-bars");
    this.chbar = q("#plot-chbar");
    this.info = q("#plot-info");
    this.liveBtn = q<HTMLButtonElement>("#plot-live");
    this.empty = q("#plot-empty");
    this.measureEl = q("#plot-measure");

    this.refreshPalette();
    // 主题切换只换颜色，不必重建图
    const themeOb = new MutationObserver(() => {
      this.refreshPalette();
      for (const c of this.charts) c.u.redraw(false);
    });
    themeOb.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });

    const ro = new ResizeObserver(() => this.fitCharts());
    ro.observe(this.holder);

    this.chbar.addEventListener("input", (e) => this.onChInput(e));
    this.chbar.addEventListener("change", (e) => this.onChInput(e));
    this.chbar.addEventListener("click", (e) => this.onChClick(e));
    this.liveBtn.addEventListener("click", () => this.resume());
    const onKey = (e: KeyboardEvent) => this.onKey(e);
    window.addEventListener("keydown", onKey);
    this.cleanup.push(() => window.removeEventListener("keydown", onKey), () => themeOb.disconnect(), () => ro.disconnect());
    // 切换语言会重载页面而引擎侧会话还在：上一个页面留下的冻结在这里解除
    this.holdChain = this.api.plotHold(false).catch(() => {});
  }

  /** 关闭标签页：全局监听与画布不释放，整页 DOM 都会被它们留住 */
  destroy() {
    for (const f of this.cleanup.splice(0)) f();
    this.dropCharts();
    this.dto = null;
  }

  private dropCharts() {
    for (const c of this.charts) {
      for (const d of c.detach) d();
      this.sync.unsub(c.u);
      c.u.destroy();
    }
    this.charts = [];
  }

  private resetY(manual: boolean) {
    for (const c of this.charts) c.auto = { y: null, y2: null };
    if (!manual) return;
    this.manual.clear();
    for (const c of this.charts) c.manual = this.manualOf(c.channels);
  }

  private manualOf(channels: number[]): Chart["manual"] {
    const k = this.layout === "overlay" ? "overlay" : `ch:${this.keyOf(channels[0])}`;
    let m = this.manual.get(k);
    if (!m) this.manual.set(k, (m = { y: null, y2: null }));
    return m;
  }

  // ── 外部配置入口（plotcontrols.ts 调用）──

  setViewMode(m: ViewMode) {
    this.viewMode = m;
    this.rebuild();
  }

  setLayout(l: PlotLayout) {
    this.layout = l;
    this.rebuild();
  }

  setYRange(key: string) {
    this.setYFixed(Y_PRESETS[key] ?? null);
  }

  setYRangeCustom(lo: number, hi: number) {
    if (Number.isFinite(lo) && Number.isFinite(hi) && lo < hi) this.setYFixed([lo, hi]);
  }

  private setYFixed(r: YRange | null) {
    this.yPreset = r;
    this.resetY(true);
    this.viewMoved(false);
  }

  setXAxis(cfg: XAxisCfg) {
    this.xCfg = cfg;
    this.render();
    // 只改单位时坐标范围没变，uPlot 会沿用旧的刻度文字与边距
    for (const c of this.charts) c.u.redraw(false, true);
  }

  /** 逐点跟随时显示的样本数，0 = 全部 */
  setSpan(n: number) {
    this.view.span = Math.max(0, Math.floor(n) || 0);
    if (this.held) this.resumeWithSpan();
    else this.viewMoved(true);
  }

  private resumeWithSpan() {
    this.view.follow = true;
    this.setHeld(false);
    this.viewMoved(true);
  }

  get isHeld(): boolean {
    return this.held;
  }

  /** 回归脚本读取的内部状态 */
  debugState() {
    const c = this.charts[0];
    return {
      x: this.view.x,
      follow: this.view.follow,
      span: this.view.span,
      held: this.held,
      package: this.view.package,
      charts: this.charts.length,
      scaleX: c ? [c.u.scales.x.min, c.u.scales.x.max] : null,
      scaleY: this.charts.map((k) => [k.u.scales.y.min, k.u.scales.y.max]),
      points: this.dto?.series[0]?.length ?? 0,
      bucket: this.dto?.bucket ?? 0,
      head: this.dto?.head ?? 0,
      marks: this.marks ? { ...this.marks } : null,
      measuring: this.measuring,
    };
  }

  /** 切到绘图页时调用：隐藏期间量不到尺寸，显示后按真实容器贴合 */
  onShow() {
    // 焦点留在侧栏按钮上时快捷键不起作用，空格还会再按一次侧栏
    const el = document.activeElement;
    if (el instanceof HTMLButtonElement && !this.host.contains(el)) el.blur();
    requestAnimationFrame(() => {
      if (!this.charts.length) this.rebuild();
      this.fitCharts();
      void this.tick();
    });
  }

  // ── 冻结 / 实时 ──

  private setHeld(on: boolean) {
    if (this.held === on) return;
    this.held = on;
    // 连续快速切换时必须按点击顺序落到后端，否则界面与引擎状态相反
    this.holdChain = this.holdChain.then(() => this.api.plotHold(on)).catch(() => {});
    this.onViewChange?.();
  }

  toggleHold() {
    if (this.held) {
      this.resume();
      return;
    }
    if (!this.view.package) this.view.hold();
    this.setHeld(true);
    this.viewMoved(false);
  }

  /** 回到实时；逐点模式沿用当前疏密继续滚动，分包模式缩放范围不变 */
  resume() {
    if (!this.view.package) this.view.resume();
    this.setHeld(false);
    this.viewMoved(true);
  }

  async clear() {
    this.view.follow = true;
    this.setHeld(false);
    this.marks = null;
    this.rate.reset();
    await this.holdChain;
    const had = !!this.dto?.head;
    const ok = await this.api.plotClear().then(() => true, () => false);
    this.onViewChange?.();
    void this.refresh();
    if (ok && had) this.onCleared?.();
  }

  /** 清掉了有内容的波形时通知一声，好给出「撤销」 */
  onCleared: (() => void) | null = null;

  /** 撤销清空；撤不回来返回 false */
  async undoClear(): Promise<boolean> {
    const ok = await this.api.plotUndoClear().catch(() => false);
    if (ok) {
      this.setHeld(false);
      this.view.reset();
      this.onViewChange?.();
      await this.refresh();
    }
    return ok;
  }

  /** 看全部：冻结时铺满冻结的那一段，实时则显示整个缓冲 */
  fit() {
    if (this.held && !this.view.package) this.view.showAll();
    else this.view.reset();
    this.resetY(true);
    this.viewMoved(true);
  }

  // ── 取数 ──

  /** 轮询入口（main.ts 定时调用）。上一次没回来就跳过，慢机器上不会越积越多 */
  async tick(): Promise<void> {
    // 不在绘图页时不取数：隐藏的画布量不到尺寸，画了也是白画；切回来由 onShow 补上
    if (this.busy || this.root.classList.contains("hidden")) return;
    this.busy = true;
    try {
      const q = this.view.query(this.maxPoints(), this.held);
      const key = JSON.stringify(q);
      if (this.dto && key === this.lastKey) q.since = [this.dto.epoch, this.dto.rev];
      const dto = await this.api.plotView(q);
      this.receive(dto, key);
    } catch {
      /* 会话未就绪：下个节拍再来 */
    } finally {
      this.busy = false;
    }
    if (this.dirty) {
      this.dirty = false;
      void this.tick();
    }
  }

  /** 视口刚变：立刻取新窗口；若正有请求在途，等它回来马上补一次 */
  private refresh() {
    if (this.busy) this.dirty = true;
    else void this.tick();
  }

  private maxPoints(): number {
    const w = this.charts.find((c) => c.body.clientWidth)?.body.clientWidth ?? 1200;
    return Math.max(this.ch.length <= 8 ? POINTS_RAW : POINTS_MIN, Math.min(POINTS_MAX, Math.round(w * 2)));
  }

  private receive(dto: PlotViewDto, key: string) {
    if (dto.unchanged && this.dto) {
      // 波形没变，但认不出的行不会改动波形：预览与原因仍要更新
      const { errors, preview, config_error, pending } = dto;
      Object.assign(this.dto, { errors, preview, config_error, pending });
      this.onStatus?.(this.dto);
      this.updateLive(pending);
      this.updateInfo(this.dto, false);
      this.updateEmpty(this.dto);
      return;
    }
    this.onStatus?.(dto);
    const fresh = !this.dto || dto.epoch !== this.dto.epoch || dto.package !== this.dto.package;
    if (fresh) {
      // 序号体系换了：旧视口、旧量程、旧光标都没有意义
      this.view.package = dto.package;
      this.view.follow = true;
      this.setHeld(false);
      this.marks = null;
      this.markVals.clear();
      this.rate.reset();
      this.resetY(true);
      this.onViewChange?.();
    }
    this.view.capacity = dto.capacity;
    this.dto = dto;
    this.lastKey = key;
    this.view.setExtent({ first: dto.first, head: dto.head });
    this.syncChannels(dto);
    const s = this.structureKey(dto);
    if (s !== this.structure) {
      this.rebuild();
    } else {
      this.render();
    }
    this.updateLive(dto.pending);
    this.updateInfo(dto, true);
    this.updateEmpty(dto);
  }

  // ── 通道 ──

  private keyOf(i: number): string {
    return this.dto?.channels[i]?.name || `#${i + 1}`;
  }

  labelFor(i: number): string {
    return this.ch[i]?.alias || this.dto?.channels[i]?.name || `CH${i + 1}`;
  }

  /** 现有的通道名，按编号排 */
  get channelLabels(): string[] {
    return (this.dto?.channels ?? []).map((_, i) => this.labelFor(i));
  }

  /** 来不及画而跳过的字节数 */
  get skipped(): number {
    return this.dto?.skipped ?? 0;
  }

  /** 通道显示成什么样：别处列同一批通道时用同样的名字、颜色和换算 */
  lookOf(i: number): { name: string; color: string; gain: number; offset: number } | null {
    const st = this.ch[i];
    return st ? { name: st.alias || this.dto?.channels[i]?.name || "", color: st.color, gain: st.gain, offset: st.offset } : null;
  }

  /** 波形快捷键此刻归波形管。日志和波形同屏时，在日志里按键不该动波形 */
  keysOn: () => boolean = () => true;

  /** 有通道设了增益或偏移 */
  get scaled(): boolean {
    return this.ch.some((c) => c.gain !== 1 || c.offset !== 0);
  }

  /** 通道统计每格放得下几个字符；0 = 不限 */
  statChars = 0;

  /** 所有通道回到原始值 */
  resetScale() {
    this.ch.forEach((c, i) => {
      c.gain = 1;
      c.offset = 0;
      const chip = this.chbar.querySelector<HTMLElement>(`.ch-chip[data-ch="${i}"]`);
      const set = (sel: string, v: string) => {
        const el = chip?.querySelector<HTMLInputElement>(sel);
        if (el) el.value = v;
      };
      set(".ch-gain", "1");
      set(".ch-off", "0");
    });
    this.resetY(false);
    this.render();
    this.updateReadout();
  }

  /** 名字 + 单位，用于图上标签与导出 */
  private titleFor(i: number): string {
    const unit = this.dto?.channels[i]?.unit;
    return unit ? `${this.labelFor(i)} (${unit})` : this.labelFor(i);
  }

  private syncChannels(dto: PlotViewDto) {
    const keys = dto.channels.map((c, i) => c.name || `#${i + 1}`);
    const used = new Set(keys.map((k) => this.chMap[k]?.color));
    this.ch = keys.map((k, i) => {
      if (!this.chMap[k]) {
        const st = defaultChState(i);
        // 颜色跟着名字走，新名字要避开正在用的颜色，否则叠加时两条线分不清
        if (used.has(st.color)) st.color = CH_COLORS.find((c) => !used.has(c)) ?? st.color;
        used.add(st.color);
        this.chMap[k] = st;
      }
      return this.chMap[k];
    });
  }

  /** 决定要不要重建图：通道集合、单位、子图显隐、左右轴归属 */
  private structureKey(dto: PlotViewDto): string {
    const right = this.layout === "overlay" ? this.ch.map((c) => (c.right ? (c.visible ? 2 : 1) : 0)) : 0;
    const vis = this.layout === "subplots" ? this.ch.map((c) => (c.visible ? 1 : 0)).join("") : "";
    return JSON.stringify([dto.package, dto.channels.map((c) => [c.name, c.unit]), this.layout, this.viewMode, right, vis]);
  }

  channelSnapshot(): string {
    return JSON.stringify(this.chMap);
  }

  restoreChannels(json: string) {
    try {
      const raw = JSON.parse(json) as Record<string, Partial<ChState>>;
      let i = 0;
      for (const [k, v] of Object.entries(raw)) {
        const d = defaultChState(i++);
        this.chMap[k] = {
          visible: v.visible !== false,
          gain: Number.isFinite(v.gain) && v.gain !== 0 ? v.gain! : 1,
          offset: Number.isFinite(v.offset) ? v.offset! : 0,
          color: /^#[0-9a-f]{6}$/i.test(v.color ?? "") ? v.color! : d.color,
          alias: typeof v.alias === "string" ? v.alias.slice(0, 64) : "",
          right: v.right === true,
        };
      }
    } catch {
      /* 忽略坏数据 */
    }
  }

  // ── 结构重建 ──

  private rebuild() {
    this.dropCharts();
    this.meters = [];
    this.axisW = Y_AXIS_W;
    this.holder.replaceChildren();
    this.barsEl.replaceChildren();
    const dto = this.dto;
    if (!dto) return;
    this.structure = this.structureKey(dto);
    this.root.querySelector("#plot-main")!.classList.toggle("overlay", this.layout === "overlay");
    this.root.querySelector("#plot-main")!.classList.toggle("package", dto.package);
    const n = dto.channels.length;
    this.buildChPanel();
    const shown = this.ch.map((_, i) => i).filter((i) => this.layout === "overlay" || this.ch[i].visible);
    // 同屏 + 子图 + 通道不多：柱状表放在对应波形右侧；否则走顶部横条
    this.sideBars = this.viewMode === "both" && this.layout === "subplots" && n <= STACK_MAX;
    this.root.querySelector("#plot-main")!.classList.toggle("with-side-bars", this.sideBars);
    this.barsEl.classList.toggle("hidden", this.viewMode === "waveform" || this.sideBars);
    this.barsEl.classList.toggle("full", this.viewMode === "bars");
    this.holder.classList.toggle("hidden", this.viewMode === "bars");
    if (this.viewMode !== "waveform" && !this.sideBars) {
      for (let i = 0; i < n; i++) this.barsEl.appendChild(this.makeMeter(i));
    }
    if (this.viewMode !== "bars") {
      this.layoutGrid(this.layout === "overlay" ? 1 : shown.length);
      const groups = this.layout === "overlay" ? [this.ch.map((_, i) => i)] : shown.map((i) => [i]);
      groups.forEach((g, k) => {
        this.charts.push(this.makeChart(g, k === groups.length - 1 || groups.length > STACK_MAX));
      });
    }
    this.render();
    requestAnimationFrame(() => this.fitCharts());
  }

  private layoutGrid(count: number) {
    let cols = 1;
    if (count > STACK_MAX) {
      const w = this.holder.clientWidth - 16;
      cols = Math.max(1, Math.min(count, Math.floor((w + 8) / (PLOT_MIN_COL + 8))));
      while (cols > 1 && Math.ceil(count / (cols - 1)) <= Math.ceil(count / cols)) cols--;
    }
    this.holder.style.gridTemplateColumns = `repeat(${cols}, minmax(0, 1fr))`;
    // 日志同屏时高度紧：图不多就让它们一起变矮，横轴始终留在画面里
    const min = DESK && Math.ceil(count / cols) <= 4 ? 60 : MIN_PLOT_H;
    this.holder.style.gridAutoRows = `minmax(${min}px, 1fr)`;
  }

  private makeChart(channels: number[], showX: boolean): Chart {
    const overlay = this.layout === "overlay";
    const cell = document.createElement("div");
    cell.className = overlay ? "plot-cell" : "plot-cell sub";
    if (overlay) cell.dataset.overlay = "1";
    else cell.dataset.ch = String(channels[0]); // 右键菜单识别单通道
    const row = document.createElement("div");
    row.className = "plot-body";
    const body = document.createElement("div");
    body.className = "plot-canvas";
    row.appendChild(body);
    if (this.sideBars) {
      cell.classList.add("side-bars");
      const side = document.createElement("div");
      side.className = "bar-side";
      side.appendChild(this.makeMeter(channels[0]));
      row.appendChild(side);
    }
    cell.appendChild(row);
    this.holder.appendChild(cell);
    let tag: HTMLElement | null = null;
    if (!overlay) {
      tag = document.createElement("div");
      tag.className = "plot-tag";
      body.appendChild(tag);
    }

    const chart = {
      cell, body, tag, channels,
      auto: { y: null, y2: null },
      manual: this.manualOf(channels),
      detach: [],
    } as unknown as Chart;
    const useRight = overlay && this.ch.some((c) => c.right && c.visible);
    const yScale = (key: YKey): uPlot.Scale => ({ range: () => this.yRangeOf(chart, key) });
    const yAxis = (key: YKey): uPlot.Axis => ({
      scale: key,
      side: key === "y" ? 3 : 1,
      size: (_u, values) => {
        const need = Math.max(0, ...(values ?? []).map((s) => s?.length ?? 0)) * 6.8 + 12;
        if (need > this.axisW) this.axisW = Math.min(160, Math.ceil(need));
        return this.axisW;
      },
      space: 26,
      stroke: () => this.pal.axis,
      grid: { show: key === "y", stroke: () => this.pal.grid, width: 1 },
      ticks: { show: false },
      values: (_u, splits) => fmtTicks(splits),
    });
    chart.u = new uPlot(
      {
        width: Math.max(120, body.clientWidth),
        height: Math.max(80, body.clientHeight),
        // 右侧要放得下末尾刻度的后半截（它带着单位）
        padding: [20, () => (useRight ? 0 : this.xCfg.unit ? 22 + this.xCfg.unit.length * 4 : 14), showX ? 0 : 8, 0],
        legend: { show: false },
        scales: {
          x: { time: false, range: (_u, min, max) => (min == null || max == null ? [0, 1] : [min, max]) },
          y: yScale("y"),
          ...(useRight ? { y2: yScale("y2") } : {}),
        },
        axes: [
          {
            show: true,
            size: showX ? 30 : 0,
            space: 70,
            stroke: () => this.pal.axis,
            grid: { stroke: () => this.pal.grid, width: 1 },
            ticks: { show: false },
            incrs: () => (isIndexAxis(this.xCfg) ? X_INCRS_INT : X_INCRS),
            values: (_u, splits) => (showX ? this.xTicks(splits) : splits.map(() => "")),
          },
          yAxis("y"),
          ...(useRight ? [yAxis("y2")] : []),
        ],
        cursor: {
          // 自带的拖选会与平移打架，且松手后按数据全范围重置坐标；手势全部由 plotinteract 接管
          drag: { x: false, y: false, setScale: false },
          bind: { mousedown: () => null, mouseup: () => null, click: () => null, dblclick: () => null },
          sync: { key: this.sync.key, setSeries: false, scales: ["x", null] },
          points: { size: 6 },
        },
        series: [
          {},
          ...channels.map(
            (i): uPlot.Series => ({
              scale: useRight && this.ch[i].right ? "y2" : "y",
              // 用函数取色：换色只需重绘
              stroke: () => this.ch[i]?.color ?? CH_COLORS[0],
              width: 1.4,
              show: this.ch[i].visible,
              points: {
                size: 5,
                fill: () => this.ch[i]?.color ?? CH_COLORS[0],
                // 放大到看得清单个样本时画出采样点，区分「真数据」与「连线」
                show: (u) => this.pointsVisible(u),
              },
            }),
          ),
        ],
        hooks: {
          draw: [(u) => this.drawMarks(u)],
          setCursor: [() => this.updateReadout()],
        },
      },
      [[], ...channels.map(() => [])] as unknown as uPlot.AlignedData,
      body,
    );
    this.bindGestures(chart, useRight, showX);
    return chart;
  }

  private bindGestures(chart: Chart, useRight: boolean, showX: boolean) {
    const keys: YKey[] = useRight ? ["y", "y2"] : ["y"];
    const zoomY = (ks: YKey[], f: number, at: number) => {
      for (const k of ks) chart.manual[k] = zoomRange(this.yRangeOf(chart, k), f, at);
      this.render();
    };
    const resetY = (ks: YKey[]) => {
      for (const k of ks) {
        chart.manual[k] = null;
        chart.auto[k] = null;
      }
      this.render();
    };
    chart.detach.push(
      attachPlotGestures(chart.u.over, {
        zoomX: (f, at) => {
          this.view.zoom(f, at);
          this.viewMoved(true);
        },
        panX: (d) => {
          if (this.view.follow && this.view.package && d) return; // 整组已全部可见，没有可平移的余地
          this.view.pan(d);
          this.viewMoved(true);
        },
        zoomY: (f, at) => zoomY(keys, f, at),
        panY: (d) => {
          // 量程自动时上下拖没有意义；手动放大过才跟着走
          const ks = keys.filter((k) => chart.manual[k]);
          if (!ks.length) return;
          for (const k of ks) chart.manual[k] = panRange(chart.manual[k]!, d);
          this.render();
        },
        boxStart: () => {
          // 框选期间画面不能继续滚动，否则松手时框住的已不是当初那一段
          if (this.view.follow && !this.view.package) this.toggleHold();
        },
        box: (x0, x1, y0, y1) => {
          if (y1 - y0 < 1) {
            for (const k of keys) {
              const [lo, hi] = this.yRangeOf(chart, k);
              chart.manual[k] = [lo + (hi - lo) * y0, lo + (hi - lo) * y1];
            }
          }
          this.view.box(x0, x1);
          this.viewMoved(true);
        },
        reset: () => this.fit(),
        resetY: () => resetY(keys),
        grab: (f, w) => this.grabMark(f, w),
      }),
    );
    const axes = [...chart.u.root.querySelectorAll<HTMLElement>(".u-axis")];
    // 不显示横轴的子图里 uPlot 不会创建横轴元素
    const ax = showX ? axes.shift() : undefined;
    if (ax) {
      chart.detach.push(
        attachAxisGestures(ax, "x", {
          zoom: (f, at) => {
            this.view.zoom(f, at);
            this.viewMoved(true);
          },
          reset: () => this.fit(),
        }),
      );
    }
    axes.forEach((el, i) => {
      const k = keys[i];
      if (k) {
        chart.detach.push(
          attachAxisGestures(el, "y", { zoom: (f, at) => zoomY([k], f, at), reset: () => resetY([k]) }),
        );
      }
    });
  }

  /** 视口被用户改动：离开跟随即冻结（逐点），立刻按旧数据重画一次，再去取新窗口 */
  private viewMoved(refitY: boolean) {
    if (!this.view.package && !this.view.follow) this.setHeld(true);
    if (refitY) for (const c of this.charts) c.auto = { y: null, y2: null };
    this.render();
    this.onViewChange?.();
    this.refresh();
  }

  // ── 渲染 ──

  private refreshPalette() {
    this.pal = {
      grid: cssVar("--grid") || cssVar("--border") || "#2c313a",
      axis: cssVar("--dim") || cssVar("--fg-dim") || "#8b919c", // --dim：新界面按底色加深过的次要文字色
      fg: cssVar("--fg") || "#dce0e8",
    };
  }

  /** 尺寸贴合容器。画布绝对定位，不参与格子的高度计算，不会出现「内容撑大容器」的循环 */
  private fitCharts() {
    for (const c of this.charts) {
      const w = c.body.clientWidth;
      const h = c.body.clientHeight;
      if (w > 0 && h > 0 && (c.u.width !== w || c.u.height !== h)) c.u.setSize({ width: w, height: h });
    }
  }

  private xTicks(splits: number[]): string[] {
    if (isIndexAxis(this.xCfg)) return splits.map((v) => String(Math.round(v)));
    const s = fmtTicks(splits);
    if (s.length && this.xCfg.unit) s[s.length - 1] += ` ${this.xCfg.unit}`;
    return s;
  }

  /** 增益 / 偏移变换；缺测保持 null（曲线断开），绝不能变成 0 */
  private values(i: number): (number | null)[] {
    const src = this.dto?.series[i] ?? [];
    const { gain, offset } = this.ch[i];
    if (gain === 1 && offset === 0) return src;
    return src.map((v) => (v == null ? null : v * gain + offset));
  }

  private yRangeOf(chart: Chart, key: YKey): YRange {
    return chart.manual[key] ?? this.yPreset ?? chart.auto[key] ?? [0, 1];
  }

  /** 用手头的数据按当前视口重画。拖动时先画旧数据，新窗口几毫秒后补上 */
  private render() {
    const dto = this.dto;
    if (!dto) return;
    const { lo, hi } = this.view.x;
    const n = dto.series[0]?.length ?? 0;
    const xs = new Array<number>(n);
    for (let k = 0; k < n; k++) xs[k] = toX(dto.x0 + k * dto.dx, this.xCfg);
    const k0 = Math.max(0, Math.floor((lo - dto.x0) / dto.dx));
    const k1 = Math.min(n, Math.ceil((hi - dto.x0) / dto.dx) + 1);
    const [min, max] = [toX(lo, this.xCfg), toX(hi, this.xCfg)];
    const sticky = !this.held;
    const axisW = this.axisW;
    for (const c of this.charts) {
      const rows = c.channels.map((i) => this.values(i));
      for (const key of ["y", "y2"] as YKey[]) {
        const seen = rows
          .filter((_, j) => {
            const st = this.ch[c.channels[j]];
            return st.visible && (st.right && this.layout === "overlay" ? "y2" : "y") === key;
          })
          .map((r) => r.slice(k0, k1));
        c.auto[key] = autoRange(c.auto[key], finiteRange(seen), sticky);
      }
      const data = [xs, ...rows] as unknown as uPlot.AlignedData;
      c.u.batch(() => {
        c.u.setData(data, false); // 不让 uPlot 按数据重置横轴，视口由我们说了算
        c.u.setScale("x", { min, max });
      });
      if (c.tag) this.renderTag(c.tag, c.channels[0]);
    }
    // 某张图加宽了 Y 轴：其余图跟上，左缘保持对齐（uPlot 在微任务里才排版，等一帧再比）
    requestAnimationFrame(() => {
      if (this.axisW === axisW) return;
      this.holder.style.setProperty("--plot-yw", `${this.axisW}px`);
      for (const c of this.charts) c.u.redraw(false, true);
    });
    if (this.viewMode !== "waveform") this.updateMeters(dto);
    this.updateReadout();
  }

  private renderTag(tag: HTMLElement, i: number) {
    const text = this.titleFor(i);
    if (tag.textContent !== text) tag.textContent = text;
    tag.style.setProperty("--c", this.ch[i].color);
  }

  private pointsVisible(u: uPlot): boolean {
    const dto = this.dto;
    if (!dto || dto.bucket !== 1) return false;
    const { lo, hi } = this.view.x;
    return u.over.clientWidth / Math.max(1, hi - lo) > 7;
  }

  // ── 测量光标 ──

  get measuring(): boolean {
    return this.marks !== null;
  }

  toggleMeasure() {
    if (this.marks) {
      this.marks = null;
    } else {
      const { lo, hi } = this.view.x;
      this.marks = { a: Math.round(lo + (hi - lo) / 3), b: Math.round(lo + ((hi - lo) * 2) / 3) };
    }
    for (const c of this.charts) c.u.redraw(false);
    this.updateReadout();
    this.onViewChange?.();
  }

  private grabMark(frac: number, width: number): ((f: number) => void) | null {
    const m = this.marks;
    if (!m) return null;
    const x0 = this.view.x;
    const at = (i: number) => Math.abs((i - x0.lo) / (x0.hi - x0.lo) - frac) * width;
    const near = at(m.a) <= at(m.b) ? "a" : "b";
    if (at(m[near]) > 8) return null;
    return (f) => {
      const { lo, hi } = this.view.x; // 实时滚动时视口一直在动
      m[near] = Math.round(lo + (hi - lo) * f);
      for (const c of this.charts) c.u.redraw(false);
      this.updateReadout();
    };
  }

  private drawMarks(u: uPlot) {
    const m = this.marks;
    if (!m) return;
    const named = !DESK || u === this.charts[0]?.u; // 名字只写一次，写在最上面那张图里
    const { ctx, bbox } = u;
    const dpr = devicePixelRatio || 1;
    ctx.save();
    ctx.font = `600 ${11 * dpr}px "Segoe UI", system-ui, sans-serif`;
    ctx.textBaseline = "top";
    for (const [name, i] of [["A", m.a], ["B", m.b]] as const) {
      const x = Math.round(u.valToPos(toX(i, this.xCfg), "x", true));
      if (x < bbox.left || x > bbox.left + bbox.width) continue;
      ctx.strokeStyle = this.pal.fg;
      ctx.lineWidth = dpr;
      ctx.setLineDash([4 * dpr, 3 * dpr]);
      ctx.beginPath();
      ctx.moveTo(x, bbox.top);
      ctx.lineTo(x, bbox.top + bbox.height);
      ctx.stroke();
      if (!named) continue;
      ctx.fillStyle = this.pal.fg;
      if (DESK) ctx.textAlign = "left";
      ctx.fillText(name, x + 4 * dpr, bbox.top + 2 * dpr);
    }
    ctx.restore();
  }

  /** 序号处的读数：取最近的已载入点；抽稀时是该处的近似值 */
  private valueAt(i: number, at: number): number | null {
    const dto = this.dto!;
    const k = Math.round((at - dto.x0) / dto.dx);
    const v = dto.series[i]?.[k];
    if (v == null) return null;
    const st = this.ch[i];
    return v * st.gain + st.offset;
  }

  /** 测量光标处的准确读数；还没取到时先给图上的近似值 */
  private markValue(i: number, at: number): number | null {
    const dto = this.dto!;
    if (at < dto.first || at >= dto.head) return null;
    const k = at - dto.x0;
    if (dto.bucket === 1 && k >= 0 && k < (dto.series[i]?.length ?? 0)) return this.valueAt(i, at);
    // 逐点模式同一序号的样本不会再变（新增通道除外）；分包每来一组都要重取
    const rev = `${dto.epoch}/${dto.package ? dto.rev : dto.channels.length}/${this.held}`;
    const hit = this.markVals.get(at);
    if (hit?.rev !== rev) void this.fetchMark(at, rev);
    if (!hit) return this.valueAt(i, at);
    const v = hit.vals[i];
    return v == null ? null : v * this.ch[i].gain + this.ch[i].offset;
  }

  private async fetchMark(at: number, rev: string) {
    if (this.markBusy.has(at)) return;
    this.markBusy.add(at);
    try {
      const d = await this.api.plotView({ start: at, end: at + 1, max_points: 100, held: this.held });
      if (this.markVals.size > 200) this.markVals.clear(); // 拖动光标时每个位置都会留一份
      if (d.epoch === this.dto?.epoch) this.markVals.set(at, { rev, vals: d.series.map((s) => s[at - d.x0] ?? null) });
    } catch {
      /* 下次刷新再取 */
    } finally {
      this.markBusy.delete(at);
    }
    this.updateMeasure();
  }

  private fmtX(i: number): string {
    return fmtX(toX(i, this.xCfg), this.xCfg);
  }

  // ── 读数：通道面板数值、测量栏 ──

  /** 十字线所在样本序号；鼠标不在图上返回 null */
  private hoverIndex(): number | null {
    for (const c of this.charts) {
      const left = c.u.cursor.left ?? -1;
      if (left < 0 || !this.dto?.series.length) continue;
      const x = c.u.posToVal(left, "x");
      return (x - this.xCfg.start) / this.xCfg.step;
    }
    return null;
  }

  private updateReadout() {
    const dto = this.dto;
    if (!dto) return;
    const h = this.hoverIndex();
    const rows = this.chbar.querySelectorAll<HTMLElement>(".ch-chip");
    rows.forEach((row) => {
      const i = Number(row.dataset.ch);
      const st = this.ch[i];
      const c = dto.channels[i];
      if (!st || !c) return;
      const last = c.last == null ? null : c.last * st.gain + st.offset;
      // 整组数据没有「当前值」，不指着图时留空
      const v = h !== null ? this.valueAt(i, h) : dto.package ? null : last;
      // 抽稀后的点是一段里的最大 / 最小值，不是指针处的样本
      const approx = h !== null && v !== null && dto.bucket > 1 ? "≈" : "";
      setText(row.querySelector(".ch-val"), approx + fmtVal(v));
      setText(row.querySelector(".ch-unit"), c.unit);
      (row.querySelector(".ch-num") as HTMLElement).title = c.unit;
      const m = scaleMetrics(dto.metrics[i], st);
      for (const k of ["min", "max", "mean", "peak_to_peak", "std", "rms"] as const) {
        const cell = row.querySelector<HTMLElement>(`[data-m="${k}"]`)!;
        const full = m ? fmtVal(m[k]) : "—";
        const text = m && this.statChars ? fitNum(full, m[k], this.statChars) : full;
        setText(cell, text);
        if (this.statChars) cell.title = text === full ? "" : full;
      }
      if (dto.package) setText(row.querySelector('[data-m="peak"]'), this.peakText(i));
    });
    this.chbar.classList.toggle("hovering", h !== null);
    setText(this.root.querySelector("#plot-cursor"), h === null ? "" : `x = ${this.fmtX(h)}`);
    this.updateMeasure();
  }

  /** 可见范围内最大值所在的横坐标 */
  private peakText(i: number): string {
    const m = scaleMetrics(this.dto!.metrics[i], this.ch[i]);
    return m ? this.fmtX(m.max_at) : "—";
  }

  private updateMeasure() {
    const m = this.marks;
    this.measureEl.classList.toggle("hidden", !m);
    if (!m || !this.dto) return;
    const d = m.b - m.a;
    const parts: [string, string][] = [
      ["A", this.fmtX(m.a)],
      ["B", this.fmtX(m.b)],
      ["Δ", fmtX(d * this.xCfg.step, this.xCfg)],
    ];
    if (this.xCfg.unit === "s" && d) parts.push(["1/Δ", `${fmtVal(Math.abs(1 / (d * this.xCfg.step)))} Hz`]);
    this.ch.forEach((st, i) => {
      if (!st.visible) return;
      const [a, b] = [this.markValue(i, m.a), this.markValue(i, m.b)];
      const diff = a == null || b == null ? null : b - a;
      const unit = this.dto!.channels[i].unit;
      parts.push([this.labelFor(i), `${fmtVal(a)} → ${fmtVal(b)}  Δ ${fmtVal(diff)}${unit ? ` ${unit}` : ""}`]);
    });
    // 名字来自设备，只能走 textContent
    this.measureEl.replaceChildren(
      ...parts.map(([k, v]) => {
        const el = document.createElement("span");
        const b = document.createElement("b");
        b.textContent = k;
        el.append(b, ` ${v}`);
        return el;
      }),
    );
  }

  private updateLive(pending: number) {
    this.liveBtn.classList.toggle("hidden", !this.held);
    if (!this.held) return;
    const key = this.view.package ? "plot.live.package" : "plot.live.stream";
    setText(this.liveBtn.querySelector("span"), pending ? t(key, { n: pending }) : t("plot.live"));
  }

  private updateInfo(dto: PlotViewDto, changed: boolean) {
    const now = performance.now();
    const seqs = dto.channels.reduce((a, c) => a + c.seq, 0);
    if (!this.held && changed) this.rate.push(now, dto.package ? seqs : dto.head);
    // 冻结期间不再计数，显示冻结那一刻的速率
    const hz = this.rate.perSec(this.held ? undefined : now);
    const text = dto.package
      ? t("plot.info.package", { len: dto.head, seq: seqs })
      : t("plot.totalPoints", { n: dto.head - dto.first });
    setText(this.info.querySelector(".n"), dto.skipped ? `${text} · ${t("plot.skipped", { n: dto.skipped })}` : text);
    const rateEl = this.info.querySelector<HTMLButtonElement>(".rate");
    if (!rateEl) return;
    rateEl.classList.toggle("hidden", !(hz > 0));
    setText(rateEl, dto.package ? t("plot.rate.package", { n: fmtVal(round3(hz)) }) : t("plot.rate.stream", { n: fmtVal(round3(hz)) }));
    rateEl.disabled = dto.package;
    rateEl.onclick = () => this.onAdoptRate?.(round3(hz));
  }

  /** 没有波形时说明原因：配置错误 > 收到了数据但认不出 > 还没有数据 */
  private updateEmpty(dto: PlotViewDto) {
    const none = dto.head === dto.first;
    this.empty.classList.toggle("hidden", !none);
    if (!none) return;
    const p = dto.preview;
    setText(
      this.empty.querySelector(".msg"),
      dto.config_error
        ? t("plot.empty.config", { e: configErrorText(dto.config_error) })
        : p?.raw && !p.accepted
          ? t("plot.empty.unparsed", { why: reasonText(p.reason) })
          : t("plot.empty.waiting"),
    );
    setText(this.empty.querySelector(".raw"), p?.raw ?? "");
  }

  // ── 通道面板 ──

  private buildChPanel() {
    const chips = this.ch.map((st, i) => {
      const chip = document.createElement("div");
      chip.className = "ch-chip";
      chip.dataset.ch = String(i);
      chip.dataset.key = this.keyOf(i);
      chip.classList.toggle("off", !st.visible);
      chip.classList.toggle("open", this.expanded.has(this.keyOf(i)));
      const m = (k: string) => `<span><i>${t(`plot.m.${k}`)}</i><b data-m="${k}">—</b></span>`;
      chip.innerHTML =
        `<div class="ch-row">` +
        `<input type="color" class="ch-color" title="${t("plot.chColor")}" />` +
        `<input type="text" class="ch-name" maxlength="64" spellcheck="false" title="${t("plot.chRename")}" />` +
        `<span class="ch-num"><b class="ch-val">—</b><span class="ch-unit"></span></span>` +
        `<label class="ch-eye" title="${t("plot.chShow")}"><input type="checkbox" class="ch-vis" />${icon("eye")}${icon("eye-off")}</label>` +
        `<button type="button" class="ch-more" title="${t("plot.chMore")}">${icon("chevron-down")}</button>` +
        `</div>` +
        `<div class="ch-stats">${m("min")}${m("max")}${m("mean")}${m("peak_to_peak")}` +
        `<span class="ch-peak"><i>${t("plot.m.peak")}</i><b data-m="peak">—</b></span></div>` +
        `<div class="ch-detail">` +
        `<div class="ch-stats">${m("std")}${m("rms")}</div>` +
        `<div class="ch-ios"><label title="${t("plot.chGain")}">${DESK ? t("plot.chGain") : "×"}<input type="number" class="ch-gain" step="any" /></label>` +
        `<label title="${t("plot.chOffset")}">${DESK ? t("plot.chOffset") : "+"}<input type="number" class="ch-off" step="any" /></label>` +
        `<label class="ch-axis" title="${t("plot.chRight.title")}"><input type="checkbox" class="ch-right" /><span>${t("plot.chRight")}</span></label></div>` +
        `</div>`;
      const q = <T extends HTMLElement>(s: string) => chip.querySelector<T>(s)!;
      q<HTMLInputElement>(".ch-color").value = st.color;
      q<HTMLInputElement>(".ch-name").value = st.alias;
      q<HTMLInputElement>(".ch-name").placeholder = this.dto?.channels[i]?.name || `CH${i + 1}`;
      q<HTMLInputElement>(".ch-vis").checked = st.visible;
      q<HTMLInputElement>(".ch-gain").value = String(st.gain);
      q<HTMLInputElement>(".ch-off").value = String(st.offset);
      q<HTMLInputElement>(".ch-right").checked = st.right;
      return chip;
    });
    this.swapChips(chips);
    this.chbar.classList.toggle("many", this.ch.length > 8);
  }

  /**
   * 换上新面板，但正在操作的那一格保留原节点：改名 / 填数途中冒出新通道会重建面板，
   * 只有不动节点才能完整保住焦点、插入点和还没输完的内容（数字框里单独的「-」读不出来）。
   */
  private swapChips(next: HTMLElement[]) {
    const el = document.activeElement;
    const old = el?.closest<HTMLElement>(".ch-chip");
    const at = old && this.chbar.contains(old) ? next.findIndex((c) => c.dataset.key === old.dataset.key) : -1;
    if (!old || at < 0) {
      this.chbar.replaceChildren(...next);
      return;
    }
    const fresh = next[at];
    old.dataset.ch = fresh.dataset.ch;
    old.className = fresh.className;
    const inputs = fresh.querySelectorAll("input");
    old.querySelectorAll("input").forEach((input, k) => {
      if (input === el) return;
      input.value = inputs[k].value;
      input.checked = inputs[k].checked;
    });
    for (const c of [...this.chbar.children]) if (c !== old) c.remove();
    old.before(...next.slice(0, at));
    old.after(...next.slice(at + 1));
  }

  private onChInput(e: Event) {
    const el = e.target as HTMLInputElement;
    const chip = el.closest<HTMLElement>(".ch-chip");
    if (!chip) return;
    const i = Number(chip.dataset.ch);
    const st = this.ch[i];
    if (!st) return;
    if (el.classList.contains("ch-color")) {
      st.color = el.value;
      const m = this.meters[i];
      if (m) m.swatch.style.background = m.fill.style.background = st.color;
    } else if (el.classList.contains("ch-name")) {
      st.alias = el.value.trim();
      const m = this.meters[i];
      if (m) setText(m.root.querySelector(".bar-name"), this.labelFor(i));
    } else if (el.classList.contains("ch-vis")) {
      st.visible = el.checked;
      chip.classList.toggle("off", !st.visible);
      this.meters[i]?.root.classList.toggle("hidden", !st.visible);
      this.charts.find((c) => this.layout === "overlay" && c.channels.includes(i))?.u.setSeries(i + 1, { show: st.visible });
    } else if (el.classList.contains("ch-right")) {
      st.right = el.checked;
    } else if (el.classList.contains("ch-gain")) {
      const v = Number(el.value);
      st.gain = Number.isFinite(v) && v !== 0 ? v : 1;
    } else if (el.classList.contains("ch-off")) {
      const v = Number(el.value);
      st.offset = Number.isFinite(v) ? v : 0;
    }
    for (const c of this.charts) if (c.channels.includes(i)) c.auto = { y: null, y2: null };
    // 只有增减子图、出现 / 取消右轴才需要重建；其余重画即可，正在输入的焦点不会丢
    if (this.dto && this.structureKey(this.dto) !== this.structure) this.rebuildCharts();
    else this.render();
  }

  private rebuildCharts() {
    this.rebuild();
    this.updateReadout();
  }

  private onChClick(e: Event) {
    const btn = (e.target as HTMLElement).closest(".ch-more");
    const chip = btn?.closest<HTMLElement>(".ch-chip");
    if (!chip) return;
    const k = this.keyOf(Number(chip.dataset.ch));
    if (this.expanded.has(k)) this.expanded.delete(k);
    else this.expanded.add(k);
    chip.classList.toggle("open");
  }

  // ── 柱状表 ──

  private makeMeter(i: number): HTMLElement {
    const root = document.createElement("div");
    root.className = "bar-meter";
    root.classList.toggle("hidden", !this.ch[i].visible);
    root.innerHTML =
      `<div class="bar-head"><i class="bar-swatch"></i><span class="bar-name"></span></div>` +
      `<div class="bar-track"><div class="bar-fill"></div><span class="bar-val">—</span></div>` +
      `<div class="bar-range"><span class="lo">—</span><span class="hi">—</span></div>`;
    const q = (s: string) => root.querySelector<HTMLElement>(s)!;
    q(".bar-name").textContent = this.labelFor(i);
    q(".bar-swatch").style.background = q(".bar-fill").style.background = this.ch[i].color;
    this.meters[i] = {
      root, swatch: q(".bar-swatch"), fill: q(".bar-fill"), val: q(".bar-val"), loEl: q(".lo"), hiEl: q(".hi"),
      range: null,
    };
    return root;
  }

  private updateMeters(dto: PlotViewDto) {
    this.meters.forEach((m, i) => {
      const st = this.ch[i];
      const x = scaleMetrics(dto.metrics[i], st);
      // 整组数据的最后一个点没有意义，柱高取组内最大值
      const last = dto.package ? dto.metrics[i]?.max : dto.channels[i]?.last;
      m.range = this.yPreset ?? autoRange(m.range, x ? [x.min, x.max] : null, true);
      const [lo, hi] = m.range;
      const v = last == null ? null : last * st.gain + st.offset;
      const pct = v == null ? 0 : Math.max(0, Math.min(1, (v - lo) / (hi - lo || 1))) * 100;
      m.fill.style.height = `${pct.toFixed(1)}%`;
      setText(m.val, fmtVal(v));
      setText(m.loEl, fmtVal(Number(lo.toPrecision(3))));
      setText(m.hiEl, fmtVal(Number(hi.toPrecision(3))));
    });
  }

  // ── 键盘 ──

  private onKey(e: KeyboardEvent) {
    if (!this.root.offsetParent || e.ctrlKey || e.metaKey || e.altKey || !this.keysOn()) return;
    const el = e.target as HTMLElement | null;
    if (el?.closest?.("input, textarea, select, button, [contenteditable], .dd, .ctx-menu, .modal")) return;
    const zoom = (f: number) => {
      this.view.zoom(f, 0.5);
      this.viewMoved(true);
    };
    const pan = (d: number) => {
      if (this.view.follow && this.view.package) return;
      this.view.pan(d);
      this.viewMoved(true);
    };
    const act: Record<string, () => void> = {
      " ": () => this.toggleHold(),
      ArrowLeft: () => pan(e.shiftKey ? -0.5 : -0.1),
      ArrowRight: () => pan(e.shiftKey ? 0.5 : 0.1),
      "+": () => zoom(wheelFactor({ deltaY: -100, deltaMode: 0 })),
      "=": () => zoom(wheelFactor({ deltaY: -100, deltaMode: 0 })),
      "-": () => zoom(wheelFactor({ deltaY: 100, deltaMode: 0 })),
      Home: () => {
        this.view.jump("start");
        this.viewMoved(true);
      },
      End: () => {
        if (!this.view.package) return this.resume();
        this.view.jump("end");
        this.viewMoved(true);
      },
      f: () => this.fit(),
      m: () => this.toggleMeasure(),
    };
    const fn = act[e.key] ?? act[e.key.toLowerCase()];
    if (!fn) return;
    e.preventDefault();
    fn();
  }

  // ── 导出 ──

  /** 右键菜单：把子图（ch）或叠加图（null）合成为 PNG 写剪贴板，失败转下载 */
  async copyChartPng(ch: number | null) {
    const chart = this.charts.find((c) => (ch === null ? c.cell.dataset.overlay : c.cell.dataset.ch === String(ch)));
    if (chart) await this.copyCharts([chart]);
  }

  /** 复制图片。分开子图时可以只要一个通道（ch），否则把看得见的图拼成一张；给不出要的那张就说明原因 */
  async copyImage(ch: number | null) {
    const say = (key: string, err: boolean, p?: Record<string, string>) => this.onNotice?.(t(key, p), err);
    if (this.viewMode === "bars") return say("desk.png.bars", true);
    if (ch !== null && !this.ch[ch]?.visible) return say("desk.png.hidden", true, { name: this.labelFor(ch) });
    const one = this.charts.filter((c) => c.cell.dataset.ch === String(ch));
    const how = await this.copyCharts(one.length ? one : this.charts);
    if (how) say(how === "copied" && ch !== null && !one.length ? "desk.png.overlay" : how === "copied" ? "desk.png.ok" : "desk.png.saved", false);
  }

  private async copyCharts(all: Chart[]): Promise<"copied" | "saved" | null> {
    const charts = all.filter((c) => c.cell.clientWidth && c.cell.clientHeight);
    if (!charts.length) return null;
    // 论文风格是白底，而画布上的网格与刻度是主题色：换色重画、拷走、再换回来。
    // uPlot 在微任务里落笔，全程不让出事件循环，屏幕上看不到中间状态
    const paper = getChartStyle() === "paper";
    if (paper) {
      this.pal = PAPER_CANVAS;
      for (const c of charts) c.u.redraw(false);
      await Promise.resolve();
    }
    const png = composePng(
      charts.map((c) => ({
        cell: c.cell,
        series: c.channels.filter((i) => this.ch[i].visible).map((i) => ({ label: this.titleFor(i), color: this.ch[i].color })),
      })),
    );
    if (paper) {
      this.refreshPalette();
      for (const c of charts) c.u.redraw(false);
    }
    const blob = await png;
    if (!blob) return null;
    try {
      await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
      return "copied";
    } catch {
      downloadBlob(blob, `maxcom_chart_${Date.now()}.png`); // WebView 不允许写图像 → 落盘兜底
      return "saved";
    }
  }

  /** 导出原始数据（未抽稀、不含增益偏移）。ch 为空 = 全部通道；visible = 只导出可见范围 */
  async exportCsv(ch?: number | null, visible = false) {
    const q: PlotCsvQuery = { held: this.held, channels: ch == null ? [] : [ch] };
    if (visible) {
      const { lo, hi } = this.view.x;
      q.start = Math.max(0, Math.ceil(lo));
      q.end = Math.floor(hi) + 1;
    }
    if (this.xCfg.unit || this.xCfg.step !== 1 || this.xCfg.start !== 0) {
      q.x_name = this.xCfg.unit ? `x(${this.xCfg.unit})` : "x";
      q.x_start = this.xCfg.start;
      q.x_step = this.xCfg.step;
    }
    const name = `maxcom_plot_${Date.now()}.csv`;
    let path: string | null;
    try {
      path = await pickSavePath(name);
    } catch {
      return;
    }
    try {
      const r = await this.api.plotExportCsv(path, q);
      if (typeof r === "string") downloadBlob(new Blob([r], { type: "text/csv;charset=utf-8" }), name);
      else this.onNotice?.(t("plot.export.ok", { n: r }), false);
    } catch (e) {
      this.onNotice?.(t("plot.export.fail", { e: String(e) }), true);
    }
  }
}

/** 解析失败原因代码 → 文案；新代码没有翻译时原样显示，不至于空白 */
export function reasonText(code: string | null | undefined): string {
  if (!code) return "";
  const k = `plot.reason.${code}`;
  const s = t(k);
  return s === k ? code : s;
}

/** 引擎的格式配置错误（英文短句，见 parser.rs）→ 界面文案；没收录的原样显示 */
export function configErrorText(e: string): string {
  const m = /frame_length_not_multiple: (\d+) .*? (\d+) bytes/.exec(e);
  if (m) return t("plot.cfgErr.frameLen", { len: m[1], unit: m[2] });
  if (/empty frame_header|hex header/.test(e)) return t("plot.cfgErr.header");
  return e;
}

/** 引擎计入坏行的原因（见 ascii.rs）；其余只是「这行不是数据」，不用错误色吓人 */
const BAD_REASONS = new Set(["width_mismatch", "too_many_values", "too_many_channels", "line_too_long", "malformed", "bad_element", "too_many_points"]);
export const isBadReason = (code: string | null | undefined) => BAD_REASONS.has(code ?? "");

/** 放不下就减有效数字，绝不截断：少掉末位的数看着仍像个正常的数 */
function fitNum(full: string, v: number, chars: number): string {
  if (full.length <= chars) return full;
  for (let p = 6; p > 0; p--) {
    const s = String(Number(v.toPrecision(p)));
    const e = v.toExponential(p - 1).replace(/\.?0+e/, "e").replace("e+", "e");
    const short = s.length <= e.length ? s : e;
    if (short.length <= chars) return short;
  }
  return v.toExponential(0).replace("e+", "e");
}

function round3(v: number): number {
  return v >= 100 ? Math.round(v) : Number(v.toPrecision(3));
}

function setText(el: Element | null, s: string) {
  if (el && el.textContent !== s) el.textContent = s;
}

/** 统计量随增益 / 偏移一起换算，与图上的刻度一致 */
export function scaleMetrics(m: ChannelMetrics | null | undefined, st: { gain: number; offset: number }): ChannelMetrics | null {
  if (!m || (st.gain === 1 && st.offset === 0)) return m ?? null;
  const { gain: g, offset: o } = st;
  const [a, b] = [m.min * g + o, m.max * g + o];
  const mean = m.mean * g + o;
  const variance = m.variance * g * g;
  return {
    ...m,
    last: m.last * g + o,
    min: Math.min(a, b),
    max: Math.max(a, b),
    mean,
    variance,
    std: Math.sqrt(variance),
    ...(g < 0 ? { min_at: m.max_at, max_at: m.min_at } : {}),
    peak_to_peak: Math.abs(m.peak_to_peak * g),
    rms: Math.sqrt(mean * mean + variance),
  };
}
