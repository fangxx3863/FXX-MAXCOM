// 绘图页控件条与解析设置：把控件状态翻译成引擎格式 / 视图参数，并负责随标签页保存恢复。
// 改动即时生效：引擎对相同格式不做任何事，不会误清波形。
import type { DataFormat, DType, PlotViewDto } from "./types";
import { createDropdown, type DropdownHandle } from "./dropdown";
import { applyIcons } from "./icons";
import { t } from "./i18n";
import { clampInput } from "./numinput";
import { configErrorText, isBadReason, reasonText, Y_PRESETS, type PlotLayout, type PlotPage, type ViewMode } from "./pages/plot";
import { fmtVal, parseStep, streamAxis } from "./plotview";
import { DESK } from "./skin";

type Split = "channel" | "package";

export interface PlotFormatApi {
  setPlotFormat(fmt: DataFormat): Promise<void>;
  setPlotBuffer(capacity: number): Promise<void>;
  plotSkipByte(): Promise<void>;
}

/** 各采样类型的字节数 */
const DTYPE_SIZE: Record<string, number> = { uint8: 1, int8: 1, uint16: 2, int16: 2, uint32: 4, int32: 4, float32: 4, float64: 8 };

const DEFAULT_BUFFER = 100_000;
/** 逐点跟随时默认显示的点数：全缓冲塞进一屏只会看到一片糊 */
const DEFAULT_SPAN = 2000;

export class PlotControls {
  private split: Split = "channel";
  /** 定长帧的字节数跟着「通道数 × 类型」走；用户填过别的值后不再改 */
  private frameAuto = true;
  private fmt: DropdownHandle;
  private delimiter: DropdownHandle;
  private dtype: DropdownHandle;
  private endian: DropdownHandle;
  private frameLen: DropdownHandle;
  private viewDd: DropdownHandle;
  private layoutDd: DropdownHandle;
  private yRange: DropdownHandle;
  private spanDd: DropdownHandle;

  constructor(
    root: HTMLElement,
    private page: PlotPage,
    private api: PlotFormatApi,
    /** 控件所在的范围：新界面把参数放在右栏，不在绘图页里 */
    private host: HTMLElement = root,
  ) {
    applyIcons(root);
    const dd = (id: string, items: { value: string; label: string }[], value: string, onChange: (v: string) => void) => {
      const h = createDropdown({ items, value, onChange });
      h.el.id = id;
      this.q(`#${id}`).replaceWith(h.el);
      return h;
    };
    const plain = (vs: string[]) => vs.map((v) => ({ value: v, label: v }));
    const apply = () => this.applyFormat();

    // ── 解析设置 ──
    this.fmt = dd("plot-fmt-dd", [
      { value: "ascii_delimited", label: t("plot.fmt.ascii") },
      { value: "simple_binary", label: t("plot.fmt.binary") },
      { value: "custom_frame", label: t("plot.fmt.frame") },
    ], "ascii_delimited", apply);
    this.delimiter = dd("plot-delimiter-dd", [
      { value: "auto", label: t("plot.delim.auto") },
      { value: ",", label: `${t("plot.delim.comma")}  ,` },
      { value: ";", label: `${t("plot.delim.semicolon")}  ;` },
      { value: " ", label: t("plot.delim.space") },
      { value: "\t", label: "Tab" },
      { value: "|", label: `${t("plot.delim.pipe")}  |` },
      { value: ":", label: `${t("plot.delim.colon")}  :` },
    ], "auto", apply);
    this.dtype = dd("plot-dtype-dd", plain(["uint8", "int8", "uint16", "int16", "uint32", "int32", "float32", "float64"]), "int16", apply);
    this.endian = dd("plot-endian-dd", [
      { value: "little", label: t("plot.endian.little") },
      { value: "big", label: t("plot.endian.big") },
    ], "little", apply);
    this.frameLen = dd("plot-framelen-dd", [
      { value: "fixed", label: t("plot.frameLen.fixed") },
      { value: "payload", label: t("plot.frameLen.payload") },
    ], "fixed", apply);
    this.input("plot-frame-size").addEventListener("change", (e) => {
      this.frameAuto = !(e.target as HTMLInputElement).value.trim();
    });
    for (const id of ["plot-channels", "plot-prefix", "plot-frame-header", "plot-frame-size", "plot-checksum"]) {
      this.q(`#${id}`).addEventListener("change", apply);
    }
    this.host.querySelectorAll<HTMLButtonElement>("#plot-mode button").forEach((b) =>
      b.addEventListener("click", () => {
        this.split = b.dataset.split as Split;
        this.applyFormat();
      }),
    );
    this.input("plot-buffer").addEventListener("change", () => this.applyBuffer());
    for (const id of ["plot-fs", "plot-xstart", "plot-xstep", "plot-xunit"]) {
      this.input(id).addEventListener("change", () => this.applyXAxis());
    }

    // ── 视图 ──
    this.spanDd = dd("plot-span-dd", [
      ...[200, 500, 1000, 2000, 5000, 10000, 50000].map((n) => ({ value: String(n), label: String(n) })),
      { value: "0", label: t("plot.span.all") },
    ], String(DEFAULT_SPAN), (v) => this.page.setSpan(Number(v)));
    this.viewDd = dd("plot-view-dd", [
      { value: "waveform", label: t("plot.view.waveform") },
      { value: "bars", label: t("plot.view.bars") },
      { value: "both", label: t("plot.view.both") },
    ], "waveform", (v) => this.page.setViewMode(v as ViewMode));
    this.layoutDd = dd("plot-layout-dd", [
      { value: "subplots", label: t("plot.layout.subplots") },
      { value: "overlay", label: t("plot.layout.overlay") },
    ], "subplots", (v) => this.page.setLayout(v as PlotLayout));
    this.yRange = dd("plot-yrange-dd", [
      { value: "auto", label: t("plot.yrange.auto") },
      { value: "s8", label: "int8: -128~127" },
      { value: "u8", label: "uint8: 0~255" },
      { value: "s16", label: "int16: ±32768" },
      { value: "u16", label: "uint16: 0~65535" },
      { value: "s32", label: "int32: ±2³¹" },
      { value: "u32", label: "uint32: 0~2³²" },
      { value: "pm1", label: "-1 ~ 1" },
      { value: "pm100", label: "-100 ~ 100" },
      { value: "pm1000", label: "-1000 ~ 1000" },
      { value: "custom", label: t("plot.yrange.custom") },
    ], "auto", () => this.applyYRange());
    this.input("plot-ymin").addEventListener("change", () => this.applyYRange());
    this.input("plot-ymax").addEventListener("change", () => this.applyYRange());

    // ── 按钮 ──
    const click = (id: string, fn: () => void) => this.q(`#${id}`)?.addEventListener("click", fn); // 新界面没有「设置 / 说明 / 侧栏」这三个开关
    click("plot-hold", () => this.page.toggleHold());
    click("plot-fit", () => this.page.fit());
    click("plot-measure-btn", () => this.page.toggleMeasure());
    click("plot-clear", () => void this.page.clear());
    click("plot-skip", () => void this.api.plotSkipByte().catch(() => {}));
    click("plot-settings-btn", () => this.toggle("plot-settings", "plot-settings-btn"));
    click("plot-help-btn", () => this.toggle("plot-help", "plot-help-btn"));
    click("plot-side-btn", () => {
      this.q("#plot-main").classList.toggle("side-flip");
    });
    // 鼠标点过按钮后把焦点还给波形，否则接着按空格会再次触发该按钮，其它快捷键也被它挡住
    root.addEventListener("click", (e) => {
      if (e.detail > 0) (e.target as HTMLElement).closest<HTMLElement>("button")?.blur();
    });
    // 点波形 = 结束输入：正在编辑的框失焦（同时提交），快捷键随即可用
    this.q("#plot-stage").addEventListener("pointerdown", () => {
      const el = document.activeElement;
      if (el instanceof HTMLElement && host.contains(el)) el.blur();
    });
    this.buildHelp();

    page.onViewChange = () => this.syncView();
    page.onStatus = (d) => this.syncStatus(d);
    page.onAdoptRate = (hz) => {
      this.input("plot-fs").value = String(hz);
      this.applyXAxis();
    };
    page.setSpan(DEFAULT_SPAN);
    this.syncFormat();
    this.applyXAxis();
    this.syncView();
  }

  private q<T extends HTMLElement>(s: string): T {
    return this.host.querySelector<T>(s)!;
  }
  private input(id: string): HTMLInputElement {
    return this.q<HTMLInputElement>(`#${id}`);
  }
  private toggle(id: string, btn: string) {
    const hidden = this.q(`#${id}`).classList.toggle("hidden");
    this.q(`#${btn}`).classList.toggle("on", !hidden);
  }

  // ── 引擎格式 ──

  /** 分包只对文本有意义：二进制 / 自定义帧总是逐点 */
  private get isPackage(): boolean {
    return this.fmt.value === "ascii_delimited" && this.split === "package";
  }

  /** 一轮采样（每通道一个）的字节数，定长帧必须是它的整数倍 */
  private frameUnit(): number {
    return clampInput(this.input("plot-channels"), 1) * (DTYPE_SIZE[this.dtype.value] ?? 1);
  }

  buildFormat(): DataFormat {
    const channels = clampInput(this.input("plot-channels"), 1);
    const byte_order = this.endian.value as "little" | "big";
    const dtype = this.dtype.value as DType;
    if (this.fmt.value === "simple_binary") return { type: "simple_binary", channel_count: channels, dtype, byte_order };
    if (this.fmt.value === "custom_frame") {
      return {
        type: "custom_frame",
        frame_header: this.input("plot-frame-header").value.trim(),
        frame_length: this.frameLen.value === "fixed" ? clampInput(this.input("plot-frame-size"), 1) : null,
        dtype,
        byte_order,
        checksum: this.input("plot-checksum").checked ? "checksum" : "none",
        channel_count: channels,
      };
    }
    const prefix = this.input("plot-prefix").value;
    return {
      type: "ascii_delimited",
      delimiter: this.delimiter.value,
      ...(prefix ? { filter_prefix: prefix } : {}),
      split: this.split,
      // 逐点：通道按名字 / 列自动识别；分包：没带名字的数组按此数轮流进各通道
      channel_count: this.isPackage ? channels : 0,
    };
  }

  /** 把当前设置送到引擎（改动时、恢复标签页后、链路建立时）；重复发送无副作用 */
  push() {
    void this.api.setPlotBuffer(this.bufferSize()).catch(() => {});
    void this.api.setPlotFormat(this.buildFormat()).catch(() => {});
  }

  private applyFormat() {
    if (this.frameAuto) this.input("plot-frame-size").value = String(this.frameUnit());
    this.syncFormat();
    this.applyXAxis();
    this.push();
  }

  private bufferSize(): number {
    return clampInput(this.input("plot-buffer"), DEFAULT_BUFFER);
  }

  private applyBuffer() {
    void this.api.setPlotBuffer(this.bufferSize()).catch(() => {});
  }

  /** 横轴：逐点用采样率换算成秒，分包用起点 / 步进 / 单位 */
  private applyXAxis() {
    if (!this.isPackage) {
      this.page.setXAxis(streamAxis(Number(this.input("plot-fs").value)));
      return;
    }
    const step = parseStep(this.input("plot-xstep").value);
    this.input("plot-xstep").classList.toggle("bad", !Number.isFinite(step));
    this.page.setXAxis({
      start: Number(this.input("plot-xstart").value) || 0,
      step: Number.isFinite(step) ? step : 1,
      unit: this.input("plot-xunit").value.trim(),
    });
  }

  private applyYRange() {
    const v = this.yRange.value;
    this.q("#plot-ycustom-ctl").classList.toggle("hidden", v !== "custom");
    if (v === "custom") {
      const [lo, hi] = [this.input("plot-ymin"), this.input("plot-ymax")].map((i) => (i.value.trim() ? Number(i.value) : NaN));
      const ok = lo < hi;
      this.input("plot-ymin").classList.toggle("bad", !ok);
      this.input("plot-ymax").classList.toggle("bad", !ok);
      this.page.setYRangeCustom(lo, hi);
    } else if (v in Y_PRESETS) {
      this.page.setYRange(v);
    }
  }

  // ── 控件同步 ──

  private syncFormat() {
    const ascii = this.fmt.value === "ascii_delimited";
    const custom = this.fmt.value === "custom_frame";
    const pkg = this.isPackage;
    const show = (id: string, on: boolean) => this.q(`#${id}`).classList.toggle("hidden", !on);
    show("plot-mode", ascii);
    show("plot-ascii-ctl", ascii);
    show("plot-prefix-ctl", ascii);
    show("plot-channels-ctl", !ascii || pkg);
    show("plot-bin-ctl", !ascii);
    show("plot-custom-ctl", custom);
    show("plot-skip", this.fmt.value === "simple_binary");
    show("plot-framelen-fixed", this.frameLen.value === "fixed");
    show("plot-xstream-ctl", !pkg);
    show("plot-xpack-ctl", pkg);
    show("plot-span-ctl", !pkg);
    this.host.querySelectorAll<HTMLButtonElement>("#plot-mode button").forEach((b) => {
      b.classList.toggle("on", b.dataset.split === this.split);
      b.setAttribute("aria-pressed", String(b.dataset.split === this.split));
    });
  }

  private syncView() {
    this.q("#plot-hold").classList.toggle("held", this.page.isHeld);
    this.q("#plot-measure-btn").classList.toggle("on", this.page.measuring);
    this.spanDd.setValue(String(this.page.view.span));
  }

  private statusKey = "";
  private syncStatus(d: PlotViewDto) {
    const bad = this.q("#plot-bad");
    bad.classList.toggle("hidden", !d.errors && !d.config_error);
    bad.textContent = d.config_error ? "!" : d.errors > 999 ? "999+" : String(d.errors);
    bad.title = d.config_error ? configErrorText(d.config_error) : t("plot.badLines", { n: d.errors });
    const p = d.preview;
    if (!p || this.q("#plot-settings").classList.contains("hidden")) return;
    const key = JSON.stringify([p, d.channels.map((c) => c.len)]);
    if (key === this.statusKey) return;
    this.statusKey = key;
    // 原文来自设备，只能走 textContent
    const el = (tag: string, cls: string, text: string) => {
      const e = document.createElement(tag);
      e.className = cls;
      e.textContent = text;
      return e;
    };
    const row = this.q("#plot-preview");
    row.replaceChildren(el("span", "k", t("plot.preview")), el("code", "raw", p.raw), el("span", "arrow", "→"));
    if (p.accepted && d.package) {
      // 整组数据列出各数组的长度，比列出某一个点的值更能说明识别对了没有
      for (const c of d.channels.filter((c) => c.len)) {
        row.append(el("span", "field", `${c.name ? `${c.name} · ` : ""}${t("plot.preview.len", { n: c.len })}${c.unit ? ` · ${c.unit}` : ""}`));
      }
    } else if (p.accepted) {
      for (const f of p.fields.slice(0, 8)) {
        row.append(el("span", "field", `${f.name ? `${f.name} = ` : ""}${fmtVal(f.value)}${f.unit ? ` ${f.unit}` : ""}`));
      }
      if (p.fields.length > 8) row.append(el("span", "k", "…"));
    } else {
      row.append(el("span", isBadReason(p.reason) ? "why bad" : "why", reasonText(p.reason)));
    }
  }

  private buildHelp() {
    const keys = ["wheel", "drag", "box", "wheelY", "axis", "dbl", "space", "arrows", "keys", "measure", ...(DESK ? [] : ["touch"])];
    this.q("#plot-help").replaceChildren(
      ...keys.map((k) => {
        const row = document.createElement("span");
        const b = document.createElement("kbd");
        b.textContent = t(`plot.help.${k}.k`);
        row.append(b, ` ${t(`plot.help.${k}`)}`);
        return row;
      }),
    );
  }

  // ── 随标签页保存 / 恢复 ──

  snapshot(): Record<string, string> {
    const v = (id: string) => this.input(id).value;
    return {
      "plot.v": "2",
      "plot.fmt": this.fmt.value,
      "plot.channels": v("plot-channels"),
      "plot.dtype": this.dtype.value,
      "plot.endian": this.endian.value,
      "plot.delimiter": this.delimiter.value,
      "plot.prefix": v("plot-prefix"),
      "plot.asplit": this.split,
      "plot.frameheader": v("plot-frame-header"),
      "plot.framelenmode": this.frameLen.value,
      "plot.framesize": v("plot-frame-size"),
      "plot.checksum": this.input("plot-checksum").checked ? "1" : "",
      "plot.view": this.viewDd.value,
      "plot.layout": this.layoutDd.value,
      "plot.yrange": this.yRange.value,
      "plot.ymin": v("plot-ymin"),
      "plot.ymax": v("plot-ymax"),
      "plot.buffer": v("plot-buffer"),
      "plot.span": String(this.page.view.span),
      "plot.fs": v("plot-fs"),
      "plot.xstart": v("plot-xstart"),
      "plot.xstep": v("plot-xstep"),
      "plot.xunit": v("plot-xunit"),
      "plot.ch": this.page.channelSnapshot(),
    };
  }

  restore(r: Record<string, string>) {
    const g = (k: string) => r[`plot.${k}`] ?? "";
    const fill = (id: string, k: string) => {
      if (g(k)) this.input(id).value = g(k);
    };
    // 旧版会把当时的默认值（逗号、10000 点）写进每个标签页；它们不是用户的选择，换成新默认
    const legacy = !g("v");
    if (g("fmt")) this.fmt.setValue(g("fmt"));
    if (g("delimiter") && !(legacy && g("delimiter") === ",")) this.delimiter.setValue(g("delimiter"));
    if (g("dtype")) this.dtype.setValue(g("dtype"));
    if (g("endian")) this.endian.setValue(g("endian"));
    if (g("asplit") === "package" || g("asplit") === "channel") this.split = g("asplit") as Split;
    if (g("framelenmode")) this.frameLen.setValue(g("framelenmode"));
    fill("plot-channels", "channels");
    fill("plot-prefix", "prefix");
    fill("plot-frame-header", "frameheader");
    fill("plot-frame-size", "framesize");
    // 旧版默认写死 1，不是用户的选择
    this.frameAuto = ["", "1", String(this.frameUnit())].includes(g("framesize"));
    this.input("plot-checksum").checked = !!g("checksum");
    if (!(legacy && g("buffer") === "10000")) fill("plot-buffer", "buffer");
    fill("plot-ymin", "ymin");
    fill("plot-ymax", "ymax");
    fill("plot-fs", "fs");
    fill("plot-xstart", "xstart");
    fill("plot-xstep", "xstep");
    fill("plot-xunit", "xunit");
    if (g("ch")) this.page.restoreChannels(g("ch"));
    if (g("span")) this.page.setSpan(Number(g("span")));
    if (g("view")) {
      this.viewDd.setValue(g("view"));
      this.page.setViewMode(g("view") as ViewMode);
    }
    if (g("layout")) {
      this.layoutDd.setValue(g("layout"));
      this.page.setLayout(g("layout") as PlotLayout);
    }
    if (g("yrange")) this.yRange.setValue(g("yrange"));
    this.applyYRange();
    this.applyFormat();
    this.syncView();
  }
}
