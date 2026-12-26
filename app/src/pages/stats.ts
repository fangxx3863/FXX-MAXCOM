// 统计页：连接统计卡片 + 每通道指标表
import type { ChannelMetrics, PlotSnapshotDto, StatsSnapshot } from "../types";
import { t } from "../i18n";
import { scaleMetrics } from "./plot";
import { DEFAULT_NUM_FMT, formatNumber, type NumFmt } from "../numfmt";

const CH_COLORS = ["#4da3ff", "#33cc70", "#ffb340", "#ff5544", "#c792ea", "#33d1d1", "#f7a8b8", "#a3e635"];

function fmtBytes(n: number): string {
  if (n >= 1024 * 1024) return `${(n / 1024 / 1024).toFixed(2)} MB`;
  if (n >= 1024) return `${(n / 1024).toFixed(2)} KB`;
  return `${n} B`;
}

export class StatsPage {
  /** 连接统计的几张卡片；新界面没有，收发读数在左栏 */
  private cards: HTMLElement | null;
  private tableHead: HTMLElement;
  private tableBody: HTMLElement;
  /** 数值显示格式（设置页下发，见 numfmt.ts） */
  private fmt: NumFmt = DEFAULT_NUM_FMT;
  /** 最近一次快照：改格式时立即按新格式重画，不必等下一轮轮询 */
  private lastSnap: PlotSnapshotDto | null = null;
  /** 通道在波形那边显示成什么样；波形和这张表同屏时，名字、颜色和换算要一致 */
  look: ((i: number) => { name: string; color: string; gain: number; offset: number } | null) | null = null;

  constructor(root: HTMLElement) {
    this.cards = root.querySelector("#stat-cards");
    this.tableHead = root.querySelector("#ch-metrics thead tr")!;
    this.tableBody = root.querySelector("#ch-metrics tbody")!;
  }

  /** 设置页改了显示格式：缓存新格式并就地重渲染（未连过则等首帧快照） */
  setFormat(f: NumFmt) {
    this.fmt = f;
    if (this.lastSnap) this.updateChannels(this.lastSnap);
  }

  updateConn(s: StatsSnapshot) {
    if (!this.cards) return;
    const items: [string, string][] = [
      [t("stats.rxBytes"), fmtBytes(s.rx_bytes)],
      [t("stats.txBytes"), fmtBytes(s.tx_bytes)],
      [t("stats.rxRate"), `${s.rx_rate_kbs.toFixed(2)} KB/s`],
      [t("stats.txRate"), `${s.tx_rate_kbs.toFixed(2)} KB/s`],
      [t("stats.crcErrors"), String(s.crc_errors)],
      [t("stats.frameErrors"), String(s.frame_errors)],
    ];
    this.cards.replaceChildren(
      ...items.map(([k, v]) => {
        const c = document.createElement("div");
        c.className = "card";
        const kk = document.createElement("div");
        kk.className = "k";
        kk.textContent = k;
        const vv = document.createElement("div");
        vv.className = "v";
        vv.textContent = v;
        c.append(kk, vv);
        return c;
      }),
    );
  }

  updateChannels(snap: PlotSnapshotDto) {
    this.lastSnap = snap;
    const cols = [
      t("stats.ch"), t("stats.current"), t("stats.count"), t("stats.mean"), t("stats.std"),
      t("stats.variance"), t("stats.min"), t("stats.max"), t("stats.peakToPeak"), t("stats.rms"),
    ];
    this.tableHead.replaceChildren(...cols.map((c) => th(c)));
    this.tableBody.replaceChildren();
    snap.metrics.forEach((raw: ChannelMetrics | null, i: number) => {
      const look = this.look?.(i);
      const m = look ? scaleMetrics(raw, look) : raw;
      const tr = document.createElement("tr");
      const nameTd = document.createElement("td");
      const swatch = document.createElement("span");
      swatch.className = "ch-swatch";
      swatch.style.background = look?.color ?? CH_COLORS[i % CH_COLORS.length];
      nameTd.append(swatch, document.createTextNode(look?.name || snap.channel_names?.[i] || `CH${i + 1}`));
      tr.appendChild(nameTd);
      const vals = m
        ? [formatNumber(m.last, this.fmt), String(m.count), formatNumber(m.mean, this.fmt),
           formatNumber(m.std, this.fmt), formatNumber(m.variance, this.fmt),
           formatNumber(m.min, this.fmt), formatNumber(m.max, this.fmt),
           formatNumber(m.peak_to_peak, this.fmt), formatNumber(m.rms, this.fmt)]
        : Array(9).fill("—");
      for (const v of vals) tr.appendChild(td(v));
      this.tableBody.appendChild(tr);
    });
  }
}

// 数值显示格式已上移到 numfmt.ts（设置页可切换，统计页与预览共用同一实现）

function th(text: string): HTMLElement {
  const el = document.createElement("th");
  el.textContent = text;
  return el;
}
function td(text: string): HTMLElement {
  const el = document.createElement("td");
  el.textContent = text;
  return el;
}
