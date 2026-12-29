// 演示模式：非 Tauri 环境（纯浏览器 npm run dev）下的模拟后端。
// 目的：前端样式/交互调试不需要真实设备与桌面外壳——F12 即完整 DevTools。
// 数据形态与真实链路一致（同一套 DTO），切回 Tauri 零改动。
// 多会话：每个标签页一个独立 MockBackend 实例（按 session id 惰性创建），
// 事件经全局 hub 分发并携带 session 标签，与真实后端的事件路由形态一致。

import type {
  ConnConfig, ConnKind, ConnState, DataFormat, EntriesBatch, HidDeviceInfo,
  ModemProtocol, PlotCsvQuery, PlotSnapshotDto, PlotViewDto, PlotViewQuery, PortInfo, SendPayload, StatsSnapshot, UsbDeviceInfo,
} from "./types";
import type { ColoredSegment } from "./types";
import { LogCapture, downloadTextFile, type ResolvedLogFmt } from "./capture";
import { t } from "./i18n";
import { MockPlot } from "./mockplot";
import { DemoAnalysis } from "./plot-analysis/demo";
import type { AnalysisQuery } from "./plot-analysis/types";

type Listener<T> = (payload: T) => void;

/** 会话级 API（浏览器演示版）：与真实 SessionApi 同形 */
export interface MockApi {
  listPorts(): Promise<PortInfo[]>;
  connect(config: ConnConfig): Promise<void>;
  setSshForwards(): Promise<void>;
  disconnect(): Promise<void>;
  cancelConnect(): Promise<boolean>;
  connState(): Promise<ConnState>;
  send(payload: SendPayload): Promise<number>;
  resizePty(cols: number, rows: number): Promise<void>;
  setLogOptions(o: { idle_timeout_ms: number; timestamp_mode: string; encoding: string }): Promise<void>;
  setFilters(rules: unknown[]): Promise<void>;
  setColorRules(master: boolean, ansiYield: boolean, rules: unknown[], builtins?: boolean): Promise<void>;
  clearLog(): Promise<void>;
  getStats(): Promise<StatsSnapshot>;
  setPlotFormat(fmt: DataFormat): Promise<void>;
  setPlotBuffer(capacity: number): Promise<void>;
  plotSnapshot(maxPoints: number): Promise<PlotSnapshotDto>;
  plotView(q: PlotViewQuery): Promise<PlotViewDto>;
  plotHold(on: boolean): Promise<void>;
  plotClear(): Promise<void>;
  plotSkipByte(): Promise<void>;
  plotExportCsv(path: string | null, q: PlotCsvQuery): Promise<number | string>;
  setDtr(on: boolean): Promise<void>;
  setRts(on: boolean): Promise<void>;
  setAutoReconnect(on: boolean): Promise<void>;
  startCapture(): Promise<void>;
  saveCapture(path: string): Promise<number>;
  cancelCapture(): Promise<void>;
  captureState(): Promise<[boolean, number, number]>;
  startLogCapture(fmt: ResolvedLogFmt, hex: boolean): Promise<void>;
  setLogCaptureHex(hex: boolean): Promise<void>;
  saveLogCapture(path: string): Promise<number>;
  cancelLogCapture(): Promise<void>;
  logCaptureState(): Promise<[boolean, number, number]>;
}

const DEMO_PORTS: PortInfo[] = [
  { device: "COM3", description: "USB-SERIAL CH340 (demo)" },
  { device: "COM7", description: "Standard Serial over Bluetooth (demo)" },
  { device: "COM11", description: "STMicroelectronics ST-LINK VCP (demo)", usb_product: "ST-LINK Debug (demo)" },
  { device: "COM12", description: "USB Serial Device (COM12)", usb_product: "MAXCOM Sensor (demo)", system_generic: true },
];

/** 演示用 USB 设备（winusb 传输下拉；与真实链路同 DTO 形态） */
export const DEMO_USB_DEVICES: UsbDeviceInfo[] = [
  {
    vid: 0x1a86,
    pid: 0x7523,
    manufacturer: "WCH",
    product: "CH340 USB-Serial (demo)",
    serial: "",
    interfaces: [{ number: 0, class: 0xff, subclass: 0x01, protocol: 0x02 }],
  },
  {
    vid: 0x0483,
    pid: 0x5740,
    manufacturer: "STMicroelectronics",
    product: "STM32 Virtual COM Port (demo)",
    serial: "STM32_DEMO_001",
    interfaces: [
      { number: 0, class: 0x02, subclass: 0x02, protocol: 0x01 },
      { number: 1, class: 0x0a, subclass: 0x00, protocol: 0x00 },
    ],
  },
];

/** 演示用 HID 设备（hid 传输下拉；与真实链路同 DTO 形态） */
export const DEMO_HID_DEVICES: HidDeviceInfo[] = [
  {
    vid: 0x1a86,
    pid: 0xfe01,
    manufacturer: "WCH",
    product: "CH9329 HID Bridge (demo)",
    serial: "HID_DEMO_01",
    usage_page: 0xff00,
    usage: 0x0001,
    interface_number: 0,
  },
  {
    vid: 0x046d,
    pid: 0xc52b,
    manufacturer: "Logitech",
    product: "Unifying Receiver (demo)",
    serial: "",
    usage_page: 0x0001,
    usage: 0x0006,
    interface_number: 0,
  },
];

const LINES: Array<{ segs: ColoredSegment[]; ansi?: boolean }> = [
  { segs: [{ text: "[D] gc pass 3 freed 2048", fg: "gray" }] },
  { segs: [{ text: "[I] service netd started pid=421", fg: undefined }] },
  { segs: [{ text: "[W] cpu load high", fg: "yellow" }] },
  { segs: [{ text: "[E] sensor i2c timeout addr=0x2F retry=3", fg: "red" }] },
  { segs: [{ text: "[F] watchdog reset imminent!", fg: "red", bold: true }] },
  {
    // 键值对 + 数值高亮形态
    segs: [
      { text: "temp", fg: undefined }, { text: ":", fg: undefined },
      { text: " ", fg: undefined }, { text: "78.5", fg: "cyan" },
      { text: " hum ", fg: undefined }, { text: "45", fg: "cyan" },
      { text: " crc ", fg: undefined }, { text: "0x1F3A", fg: "magenta" },
    ],
  },
  { segs: [{ text: "samples 3.14 -2.5e3 0xFF 42 done", fg: undefined }] },
  {
    ansi: true,
    // 模拟"ANSI 让位"后的日志形态：提示符绿色段 + 普通文本段
    segs: [
      { text: "root@maxcom:~$", fg: "green" },
      { text: " tail -f /var/log/syslog" },
    ],
  },
];

class MockBackend implements MockApi {
  private connected = false;
  /** 连接尝试中（演示模式刻意保留连接过程，便于调试「取消 + 转圈」交互） */
  private connecting = false;
  /** 连接代次：取消/新尝试 +1，迟到的连接结果据此丢弃 */
  private connGen = 0;
  private label = "";
  /** 实际链路类型（真实后端由引擎回填；演示模式按连接时的 config.type 记录） */
  private kind: ConnKind = "serial";
  private tcpPeer?: string;
  private timers: number[] = [];
  private ts = 0;
  private startWall = Date.now(); // 固定墙钟锚点：wall = startWall + ts_ms（随时间前进）
  private rxTotal = 0;
  private txTotal = 0;
  private rxWindow: Array<[number, number]> = [];
  private txWindow: Array<[number, number]> = [];
  private errors = 0;

  /** 演示波形（回归脚本也用它推进数据，见 main.ts 的 __MAXCOM_PLOT_PROBE__） */
  readonly plot = new MockPlot();
  private analysis = new DemoAnalysis();
  async plotAnalysis(query: AnalysisQuery | null) {
    return this.analysis.sample(this.plot, query);
  }
  private captureBuf: number[] = [];
  private filters: Array<{ pattern: string; action: string; enabled: boolean }> = [];

  constructor(private session: string) {}

  async listPorts() {
    return DEMO_PORTS;
  }

  /** 演示模式的连接耗时：真实设备握手也需要时间，这里保留过程以便观察/取消 */
  static readonly CONNECT_MS = 350;

  async setSshForwards() {} // 演示模式不创建监听端口
  async connect(config: ConnConfig) {
    if (this.connected || this.connecting) throw t("mock.busy");
    this.connecting = true;
    const gen = ++this.connGen;
    emitState(this.session, { connected: false, label: "", phase: "connecting" });
    const hex = (n: number) => n.toString(16).padStart(4, "0");
    const label =
      config.type === "serial"
        ? t("conn.label.serial", { port: config.port, baud: config.baud })
        : config.type === "rtt"
          ? t("conn.label.rtt", { chip: config.chip, up: config.up_channel })
          : config.type === "winusb"
            ? `USB ${hex(config.vid)}:${hex(config.pid)}`
            : config.type === "hid"
              ? `HID ${hex(config.vid)}:${hex(config.pid)}`
              : t("conn.label.net", {
                  proto: { tcp_client: "TCP", tcp_server: "[demo] TCP Server", udp_client: "UDP", ssh: "SSH", telnet: "Telnet" }[config.type],
                  host: config.type === "tcp_server" && config.host.includes(":") && !config.host.startsWith("[") ? `[${config.host}]` : config.host,
                  port: config.port,
                });
    await new Promise((r) => setTimeout(r, MockBackend.CONNECT_MS));
    if (!this.connecting || gen !== this.connGen) return; // 已被取消/取代
    this.connecting = false;
    this.connected = true;
    this.label = label;
    this.kind = config.type;
    this.emitState();
    // 浏览器不创建监听套接字。先展示等待，再模拟单个客户端接入，随后才产生接收数据。
    const stream = () => this.timers.push(window.setInterval(() => this.pump(), 160));
    if (config.type === "tcp_server") {
      this.timers.push(window.setTimeout(() => {
        if (!this.connected || gen !== this.connGen) return;
        this.tcpPeer = config.host.includes(":") ? "[::1]:49152" : "127.0.0.1:49152";
        this.emitState();
        stream();
      }, 1000));
    } else stream();
  }

  async disconnect() {
    this.connecting = false;
    this.connGen++;
    this.connected = false;
    this.tcpPeer = undefined;
    this.timers.forEach((t) => window.clearInterval(t));
    this.timers = [];
    this.emitState();
  }

  /** 取消进行中的连接尝试（演示模式同样立即返回） */
  async cancelConnect(): Promise<boolean> {
    if (!this.connecting) return false;
    this.connecting = false;
    this.connGen++;
    emitState(this.session, { connected: false, label: "", phase: "cancelled" });
    return true;
  }

  async connState(): Promise<ConnState> {
    if (this.connected) return { connected: true, label: this.label, phase: "connected", kind: this.kind, tcp_peer: this.tcpPeer };
    if (this.connecting) return { connected: false, label: "", phase: "connecting" };
    return { connected: false, label: "", phase: "disconnected" };
  }

  async resizePty(_cols: number, _rows: number) {}

  private canSend() {
    return this.connected && (this.kind !== "tcp_server" || !!this.tcpPeer);
  }

  async modemTransfer(_protocol: ModemProtocol, _path: string) {
    if (this.kind === "tcp_server" && this.connected) throw t("tcp.noModem");
    if (!this.canSend()) throw t("flash.modemNotConnected");
    // 演示模式：模拟一段延时后即视为完成（无真实对端）
    await new Promise((r) => setTimeout(r, 600));
    return;
  }

  async cancelModemTransfer() {
    // 演示模式无真实传输，no-op
  }

  async send(payload: SendPayload) {
    if (!this.canSend()) throw t("mock.notConnected");
    let bytes: Uint8Array;
    if (payload.hex) {
      const clean = payload.hex.replace(/\s+/g, "");
      bytes = new Uint8Array((clean.match(/.{2}/g) ?? []).map((h) => parseInt(h, 16)));
    } else {
      bytes = new TextEncoder().encode(payload.text ?? "");
    }
    if (payload.newline === "\n") bytes = concat(bytes, 10);
    else if (payload.newline === "\r") bytes = concat(bytes, 13);
    else if (payload.newline === "\r\n") bytes = concat(bytes, 13, 10);
    this.txTotal += bytes.length;
    this.txWindow.push([performance.now(), bytes.length]);
    // 回显到终端原始流
    emitRaw(this.session, bytes);
    // 本地回显：真实引擎把发送字节按「到达」投给日志管线并标 dir=tx（收发区据此与设备
    // 回读区分）。演示模式照此对齐，否则演示模式下新增的方向标记永远只有 ←。
    if (payload.echo) {
      const text = new TextDecoder().decode(bytes).replace(/[\r\n]+$/, "");
      if (text) {
        this.ts += 40 + Math.floor(Math.random() * 120);
        const rawHex = [...bytes].map((b) => b.toString(16).padStart(2, "0").toUpperCase()).join(" ");
        emitEntries(this.session, {
          epoch_anchor_ms: this.startWall,
          items: [{ ts_ms: this.ts, text, segments: [{ text }], raw_hex: rawHex, dir: "tx" }],
        });
      }
    }
    return bytes.length;
  }

  async setLogOptions(_o: { idle_timeout_ms: number; timestamp_mode: string; encoding: string }) {}
  async clearLog() {}
  async setDtr(_on: boolean) {}
  async setRts(_on: boolean) {}
  async setAutoReconnect(_on: boolean) {}

  private capturing = false;

  async startCapture() {
    this.capturing = true;
    this.captureBuf = [];
  }

  async saveCapture(path: string): Promise<number> {
    const data = this.captureBuf;
    this.capturing = false;
    // 浏览器演示模式：触发下载（path 仅作文件名提示）
    const name = (path.split(/[\\/]/).pop() ?? "maxcom_capture.bin").trim() || "maxcom_capture.bin";
    const blob = new Blob([new Uint8Array(data)], { type: "application/octet-stream" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = name;
    a.click();
    URL.revokeObjectURL(url);
    return data.length;
  }

  async cancelCapture() {
    this.capturing = false;
  }

  async captureState(): Promise<[boolean, number, number]> {
    return [this.capturing, this.captureBuf.length, 0];
  }

  private logCapture: LogCapture | null = null;

  async startLogCapture(fmt: ResolvedLogFmt, hex: boolean) {
    this.logCapture = new LogCapture(fmt);
    this.logCapture.hex = hex;
  }

  async setLogCaptureHex(hex: boolean) {
    if (this.logCapture) this.logCapture.hex = hex;
  }

  async saveLogCapture(path: string): Promise<number> {
    const content = this.logCapture?.content() ?? "";
    this.logCapture = null;
    downloadTextFile(path, content);
    return content.length;
  }

  async cancelLogCapture() {
    this.logCapture = null;
  }

  async logCaptureState(): Promise<[boolean, number, number]> {
    return [this.logCapture !== null, this.logCapture?.count ?? 0, 0];
  }

  async setFilters(rules: unknown[]) {
    // 与引擎一致：编译不过的规则跳过
    this.filters = (rules as { pattern: string }[]).filter((r) => {
      try {
        return new RegExp(r.pattern);
      } catch {
        return false;
      }
    }) as never[];
  }

  private demoColors = { builtins: true, ansi: true };
  async setColorRules(master: boolean, ansiYield: boolean, _rules: unknown[], builtins = true) {
    this.demoColors = { builtins: master && builtins, ansi: master && ansiYield };
  }

  async setPlotBuffer(capacity: number) {
    this.plot.setCapacity(capacity);
  }

  async setPlotFormat(fmt: DataFormat) {
    this.plot.setFormat(fmt);
  }

  async plotView(q: PlotViewQuery) {
    return this.plot.view(q);
  }

  async plotHold(on: boolean) {
    this.plot.hold(on);
  }

  async plotClear() {
    this.plot.clear();
  }

  async plotSkipByte() {}

  async plotExportCsv(_path: string | null, q: PlotCsvQuery) {
    return this.plot.csv(q);
  }

  async getStats(): Promise<StatsSnapshot> {
    const now = performance.now();
    this.rxWindow = this.rxWindow.filter(([t]) => now - t < 2000);
    this.txWindow = this.txWindow.filter(([t]) => now - t < 2000);
    const sum = (w: Array<[number, number]>) => w.reduce((a, [, n]) => a + n, 0);
    const span = (w: Array<[number, number]>) => (w.length ? Math.max(now - w[0][0], 1) : 1);
    return {
      rx_bytes: this.rxTotal,
      tx_bytes: this.txTotal,
      rx_rate_kbs: sum(this.rxWindow) / span(this.rxWindow) / 1.024,
      tx_rate_kbs: sum(this.txWindow) / span(this.txWindow) / 1.024,
      crc_errors: this.errors,
      frame_errors: 0,
    };
  }

  async plotSnapshot(maxPoints: number): Promise<PlotSnapshotDto> {
    const v = this.plot.view({ last: 0, max_points: maxPoints, held: false });
    return {
      channel_count: v.channels.length,
      total_points: v.head - v.first,
      series: v.series,
      metrics: v.metrics,
      channel_names: v.channels.map((c) => c.name),
    };
  }

  // ── 内部：周期性产出日志行 + 原始字节 ──
  private pump() {
    // 终端原始流：一段带 ANSI 的伪 shell 输出
    const rawText = "\x1b[36m[maxcom-demo]\x1b[0m heartbeat ok \r\n";
    emitRaw(this.session, new TextEncoder().encode(rawText));

    // 日志行（应用过滤规则，语义与 FilterEngine 一致：首个生效规则决定）
    const pick = LINES[Math.floor(Math.random() * LINES.length)];
    const text = pick.segs.map((s) => s.text.replace(/\x1b\[[0-9;]*m/g, "")).join("");
    let show = true;
    for (const r of this.filters) {
      if (!r.enabled) continue;
      if (new RegExp(r.pattern).test(text)) {
        show = r.action === "show";
        break;
      }
    }
    if (show) {
      this.ts += 40 + Math.floor(Math.random() * 120);
      const colored = pick.ansi ? this.demoColors.ansi : this.demoColors.builtins;
      const rawBytes = new TextEncoder().encode(text);
      const rawHex = [...rawBytes].map((b) => b.toString(16).padStart(2, "0").toUpperCase()).join(" ");
      const batch: EntriesBatch = {
        epoch_anchor_ms: this.startWall,
        items: [{ ts_ms: this.ts, text, segments: colored ? pick.segs : [{ text }], raw_hex: rawHex }],
      };
      this.logCapture?.feed(batch);
      emitEntries(this.session, batch);
    }

    // RX 统计随数据增长
    const n = rawText.length + text.length;
    if (this.capturing) this.captureBuf.push(...new TextEncoder().encode(rawText + text + "\n"));
    this.rxTotal += n;
    this.rxWindow.push([performance.now(), n]);
    if (Math.random() < 0.02) this.errors++; // 偶发 CRC 错误演示

    void this.connected;
  }

  private emitState() {
    emitState(this.session, {
      connected: this.connected,
      label: this.label,
      error: undefined,
      // 显式带阶段：真实后端由引擎给出，演示模式按 connected 对应
      phase: this.connected ? "connected" : "disconnected",
      // 链路类型：真实后端由引擎回填（连接可能由 MCP/AI 侧发起），演示模式照做以保持一致
      kind: this.connected ? this.kind : undefined,
      tcp_peer: this.tcpPeer,
    });
  }
}

function concat(a: Uint8Array, ...rest: number[]): Uint8Array {
  const out = new Uint8Array(a.length + rest.length);
  out.set(a);
  out.set(rest, a.length);
  return out;
}

// ── 多实例注册表 + 全局事件 hub（负载带 session 标签，形态与真实后端一致）──

const instances = new Map<string, MockBackend>();

export function getMock(session: string): MockBackend {
  let m = instances.get(session);
  if (!m) {
    m = new MockBackend(session);
    instances.set(session, m);
  }
  return m;
}

type RawEvt = { session: string; bytes: Uint8Array };
type EntriesEvt = { session: string; batch: EntriesBatch };
type StateEvt = { session: string; state: ConnState };

const rawHub = new Set<Listener<RawEvt>>();
const entriesHub = new Set<Listener<EntriesEvt>>();
const stateHub = new Set<Listener<StateEvt>>();

function emitRaw(session: string, bytes: Uint8Array) {
  rawHub.forEach((f) => f({ session, bytes }));
}
function emitEntries(session: string, batch: EntriesBatch) {
  entriesHub.forEach((f) => f({ session, batch }));
}
function emitState(session: string, state: ConnState) {
  stateHub.forEach((f) => f({ session, state }));
}

export function mockOnRaw(fn: Listener<RawEvt>) {
  rawHub.add(fn);
}
export function mockOnEntries(fn: Listener<EntriesEvt>) {
  entriesHub.add(fn);
}
export function mockOnState(fn: Listener<StateEvt>) {
  stateHub.add(fn);
}

// 旧的全局单例出口（部分工具脚本引用）；指向 "*" 会话
export const mock = getMock("*");

// ── 演示 / 回归测试用状态注入钩子 ──
// 真实链路的状态由引擎事件驱动；演示模式下为便于 jsdom 回归脚本覆盖
// 「自动重连中 / 连接失败」等分支，暴露一个受限的广播入口。
// 仅非 Tauri（演示）环境挂载，桌面端不暴露。
export interface MockTestHook {
  /** 按会话广播一条连接状态（同真实 conn://state 事件形态） */
  emitState(session: string, state: ConnState): void;
  /** 当前已有（被前端创建过的）会话 id */
  sessions(): string[];
}
export function mockEmitState(session: string, state: ConnState) {
  emitState(session, state);
}
export function mockSessionIds(): string[] {
  return [...instances.keys()];
}

if (typeof window !== "undefined" && !("__TAURI_INTERNALS__" in window)) {
  (window as unknown as Record<string, unknown>).__maxcomMockState = {
    emitState: mockEmitState,
    sessions: mockSessionIds,
  } satisfies MockTestHook;
}
