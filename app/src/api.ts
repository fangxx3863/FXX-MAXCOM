// Tauri command/event 封装；浏览器演示模式下自动切换到 mock（src/mock.ts）。
// 命令名与 src-tauri 的 #[tauri::command] 一一对应。
// 多会话：每个标签页持有独立 SessionApi（命令携带 session 参数）；
// 事件全局订阅一次，负载带 session 标签，由 main.ts 路由到对应标签页。
import { invoke } from "@tauri-apps/api/core";
import type { Analysis, AnalysisApi } from "./plot-analysis/types";
import { createCallQueue, type CallQueue } from "./callqueue";
import { listen } from "@tauri-apps/api/event";
import type { ResolvedLogFmt } from "./capture";
import type {
  ChipFamilyInfo, ConnConfig, ConnState, DataFormat, EntriesBatch, FlashConfig, FlashProgressDto,
  HidDeviceInfo, McpStatus, ModemProtocol, PlotCsvQuery, PlotSnapshotDto, PlotViewDto, PlotViewQuery, PortInfo, ProbeInfo, SendPayload,
  StatsSnapshot, UsbDeviceInfo, SshForward, SshOptions,
} from "./types";
import { getMock, mockOnRaw, mockOnEntries, mockOnState, DEMO_USB_DEVICES, DEMO_HID_DEVICES } from "./mock";
import { t } from "./i18n";

export const EV_RAW = "conn://raw";
export const EV_ENTRIES = "conn://entries";
export const EV_STATE = "conn://state";
export const EV_OPTIONS = "conn://options";
export const EV_FLASH = "flash://progress";

/** 是否运行在 Tauri WebView 内（v2 注入 __TAURI_INTERNALS__） */
export const IS_TAURI = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

/** 是否运行在手机/平板（Android/iOS）浏览器或 Tauri 移动端 WebView。
 *  桌面 UA 永不匹配，故仅移动端为 true —— 用于把手机专属布局门控在此处，
 *  避免误伤桌面端（桌面窗口即使缩窄也不触发）。 */
export const IS_MOBILE =
  typeof navigator !== "undefined" && /Android|iPhone|iPad|iPod/i.test(navigator.userAgent);

export interface LogOptionsDto {
  idle_timeout_ms: number;
  timestamp_mode: string;
  encoding: string;
  split_mode: string;
}

/** 有对应控件、而 MCP 也能改的那些选项 */
export interface SessionOptionsDto {
  auto_reconnect: boolean;
  capturing: boolean;
  log: LogOptionsDto;
}

/** 单会话 API：每个标签页一个实例，全部命令自动携带 session 参数 */
export interface SessionApi extends AnalysisApi {
  listPorts(): Promise<PortInfo[]>;
  /** 开始连接（**立即返回**；过程与结果经 state 事件上报 connecting→connected|failed） */
  connect(config: ConnConfig, ssh?: SshOptions): Promise<void>;
  setSshForwards(forwards: SshForward[]): Promise<void>;
  /** 断开连接；若正在连接/自动重连中，同时中止该过程（前端「取消」按钮走这条） */
  disconnect(): Promise<void>;
  /** 取消进行中的连接尝试（立即返回，不等握手超时） */
  cancelConnect(): Promise<boolean>;
  /** 主动查询当前连接状态（连接/断开前同步，避免"仅允许单连接"误报） */
  connState(): Promise<ConnState>;
  send(payload: SendPayload): Promise<number>;
  /** 调整终端/PTY 窗口尺寸（如 SSH 动态同步终端宽高） */
  resizePty(cols: number, rows: number): Promise<void>;
  setLogOptions(o: LogOptionsDto): Promise<void>;
  setFilters(rules: unknown[]): Promise<void>;
  setColorRules(master: boolean, ansi_yield: boolean, rules: unknown[], builtins?: boolean): Promise<void>;
  clearLog(): Promise<void>;
  getStats(): Promise<StatsSnapshot>;
  setPlotFormat(fmt: DataFormat): Promise<void>;
  setPlotBuffer(capacity: number): Promise<void>;
  plotSnapshot(maxPoints: number): Promise<PlotSnapshotDto>;
  plotView(q: PlotViewQuery): Promise<PlotViewDto>;
  /** 冻结 / 解冻：冻结时引擎留一份快照，后台继续采集 */
  plotHold(on: boolean): Promise<void>;
  plotClear(): Promise<void>;
  plotSkipByte(): Promise<void>;
  /** 全分辨率导出，返回行数；演示模式 path 为 null，返回 CSV 文本 */
  plotExportCsv(path: string | null, q: PlotCsvQuery): Promise<number | string>;
  setDtr(on: boolean): Promise<void>;
  setRts(on: boolean): Promise<void>;
  setAutoReconnect(on: boolean): Promise<void>;
  startCapture(): Promise<void>;
  saveCapture(path: string): Promise<number>;
  cancelCapture(): Promise<void>;
  captureState(): Promise<[boolean, number, number]>;
  /** 开始捕获日志；hex = 记原始字节的十六进制，与收发区的显示一致 */
  startLogCapture(fmt: ResolvedLogFmt, hex: boolean): Promise<void>;
  setLogCaptureHex(hex: boolean): Promise<void>;
  /** 写到 path 并结束捕获，返回字节数；失败时捕获照旧进行 */
  saveLogCapture(path: string): Promise<number>;
  cancelLogCapture(): Promise<void>;
  /** [捕获中?, 已捕获行数, 临时文件写不进去而丢失的字节] */
  logCaptureState(): Promise<[boolean, number, number]>;
  /** 在**当前会话连接**上做 X/Y/ZMODEM 文件传输（烧录页 BL 交互，复用顶栏连接） */
  modemTransfer(protocol: ModemProtocol, path: string): Promise<void>;
  /** 强制停止当前会话的 modem 传输（对端无响应时不用干等超时） */
  cancelModemTransfer(): Promise<void>;
}

/** 每个会话一条写通道队列，供 closeSession 关闭 */
const writeQueues = new Map<string, CallQueue>();

/** 监听窗口不变也可能换了 TCP 客户端，不能把队列中尚未发出的内容交给下一位。 */
export function resetWrites(session: string) {
  writeQueues.get(session)?.reset();
}

function realApi(session: string, readOnly: () => boolean): SessionApi {
  const writes = createCallQueue(() => "未连接"); // 走写通道的调用必须保序；措辞与后端一致
  writeQueues.set(session, writes);
  return {
    listPorts: () => invoke<PortInfo[]>("list_ports"),
    connect: (config, ssh) => {
      writes.reset();
      return invoke<void>("connect", { session, config, ...(config.type === "ssh" ? ssh : undefined) });
    },
    setSshForwards: (forwards) => invoke<void>("set_ssh_forwards", { session, forwards }),
    disconnect: () => {
      writes.reset();
      return invoke<void>("disconnect", { session });
    },
    cancelConnect: () => invoke<boolean>("cancel_connect", { session }),
    connState: () => invoke<ConnState>("conn_state", { session }),
    // 包括终端按键与协议页的直发。离线期间连排队也不允许，避免跨到后来连接的设备。
    send: (payload) => readOnly()
      ? Promise.reject(t("project.readOnly"))
      : writes.run(() => invoke<number>("send", { session, payload })),
    resizePty: (cols, rows) => writes.run(() => invoke<void>("resize_pty", { session, cols, rows })),
    setLogOptions: (o) => invoke<void>("set_log_options", { session, o }),
    setFilters: (rules) => invoke<void>("set_filters", { session, rules }),
    setColorRules: (master, ansi_yield, rules, builtins = true) =>
      invoke<void>("set_color_rules", { session, master, ansiYield: ansi_yield, rules, builtins }),
    clearLog: () => invoke<void>("clear_log", { session }),
    getStats: () => invoke<StatsSnapshot>("get_stats", { session }),
    setPlotFormat: (fmt) => invoke<void>("set_plot_format", { session, fmt }),
    setPlotBuffer: (capacity) => invoke<void>("set_plot_buffer", { session, capacity }),
    plotSnapshot: (maxPoints) => invoke<PlotSnapshotDto>("plot_snapshot", { session, maxPoints }),
    plotView: (query) => invoke<PlotViewDto>("plot_view", { session, query }),
    plotAnalysis: (query) => invoke<Analysis | null>("plot_analysis", { session, query }),
    plotHold: (on) => invoke<void>("plot_hold", { session, on }),
    plotClear: () => invoke<void>("plot_clear", { session }),
    plotSkipByte: () => invoke<void>("plot_skip_byte", { session }),
    plotExportCsv: async (path, query) => (path ? invoke<number>("plot_export_csv", { session, path, query }) : 0),
    setDtr: (on) => writes.run(() => invoke<void>("set_dtr", { session, on })),
    setRts: (on) => writes.run(() => invoke<void>("set_rts", { session, on })),
    setAutoReconnect: (on) => invoke<void>("set_auto_reconnect", { session, on }),
    startCapture: () => invoke<void>("start_capture", { session }),
    saveCapture: (path) => invoke<number>("save_capture", { session, path }),
    cancelCapture: () => invoke<void>("cancel_capture", { session }),
    captureState: () => invoke<[boolean, number, number]>("capture_state", { session }),
    startLogCapture: (fmt, hex) => invoke<void>("start_log_capture", { session, fmt, hex }),
    setLogCaptureHex: (hex) => invoke<void>("set_log_capture_hex", { session, hex }),
    saveLogCapture: (path) => invoke<number>("save_log_capture", { session, path }),
    cancelLogCapture: () => invoke<void>("cancel_log_capture", { session }),
    logCaptureState: () => invoke<[boolean, number, number]>("log_capture_state", { session }),
    modemTransfer: (protocol, path) => invoke<void>("modem_transfer", { session, protocol, path }),
    cancelModemTransfer: () => invoke<void>("cancel_modem_transfer", { session }),
  };
}

/** 每个标签页一个 API 实例（演示模式下按 session 隔离 mock 后端） */
export function makeApi(session: string, readOnly: () => boolean = () => false): SessionApi {
  return IS_TAURI ? realApi(session, readOnly) : getMock(session);
}

/** 标签页关闭时销毁后端会话（断开连接、回收线程）；演示模式为 no-op */
export function closeSession(session: string): void {
  if (!IS_TAURI) return;
  // 先关队列：排队中的调用不该在会话销毁之后才发出
  writeQueues.get(session)?.close();
  writeQueues.delete(session);
  void invoke("close_session", { session }).catch(() => {});
}

/** 是否正在传输文件；省略 `session` = 整个程序，烧录也算。查不到时当作没有 */
export function transferRunning(session?: string): Promise<boolean> {
  if (!IS_TAURI) return Promise.resolve(false);
  return invoke<boolean>("transfer_running", { session }).then((on) => on === true, () => false);
}

/**
 * 同步「用户当前正在查看的会话」给后端（切标签页时调用）。
 *
 * MCP 的默认操作目标据此确定 —— AI 的连接与收发因此会直接落在用户眼前那个页面上，
 * 而不是在一条看不见的独立链路里跑（串口是独占资源，两条链路必然互相抢占）。
 */
export function setActiveSession(session: string): void {
  if (!IS_TAURI) return;
  void invoke("set_active_session", { session }).catch(() => {});
}

/** 取保存路径：Tauri 走 dialog 插件；浏览器返回 null（由调用方降级为下载） */
export async function pickSavePath(defaultName: string): Promise<string | null> {
  if (!IS_TAURI) return null;
  const { save } = await import("@tauri-apps/plugin-dialog");
  return await save({ defaultPath: defaultName });
}

/** 会话无关：保存任意文本文件（CSV 导出等），返回写入字节数 */
export async function saveTextFile(path: string, contents: string): Promise<number> {
  if (!IS_TAURI) return contents.length;
  return await invoke<number>("save_text_file", { path, contents });
}

/** 枚举当前可用的调试探针（RTT）。无探针/浏览器模式 → 空数组 */
export async function listProbes(): Promise<ProbeInfo[]> {
  if (!IS_TAURI) return [];
  return await invoke<ProbeInfo[]>("list_probes");
}

/** 浏览器演示模式的芯片候选（Tauri 下由 probe-rs 提供全量列表） */
const DEMO_CHIP_FAMILIES: ChipFamilyInfo[] = [
  { family: "nRF52840", variants: ["nrf52832", "nrf52833", "nrf52840", "nrf5340"] },
  { family: "RP2040", variants: ["rp2040"] },
  { family: "ESP32", variants: ["esp32", "esp32c3", "esp32s3", "esp32c6"] },
  { family: "STM32F1", variants: ["stm32f103c8", "stm32f103cbt6", "stm32f103vet6"] },
  { family: "STM32F4", variants: ["stm32f407vet6", "stm32f411ceu6"] },
  { family: "CH32", variants: ["ch32v003", "ch32v103", "ch32v203", "ch32v307", "ch582"] },
  { family: "ATmega", variants: ["atmega328p"] },
  { family: "GD32", variants: ["gd32f103"] },
];

/** 列出 probe-rs 内置支持的目标芯片（家族 → 变体）。浏览器演示模式返回少量候选。 */
export async function listChips(): Promise<ChipFamilyInfo[]> {
  if (!IS_TAURI) return DEMO_CHIP_FAMILIES;
  return await invoke<ChipFamilyInfo[]>("list_chips");
}

/** 枚举 USB 设备（winusb 传输的设备下拉）。浏览器演示模式返回模拟设备。 */
export async function listUsbDevices(): Promise<UsbDeviceInfo[]> {
  if (!IS_TAURI) return DEMO_USB_DEVICES;
  return await invoke<UsbDeviceInfo[]>("list_usb_devices");
}

/** 枚举 HID 设备（hid 传输的设备下拉）。浏览器演示模式返回模拟设备。 */
export async function listHidDevices(): Promise<HidDeviceInfo[]> {
  if (!IS_TAURI) return DEMO_HID_DEVICES;
  return await invoke<HidDeviceInfo[]>("list_hid_devices");
}

/** 烧录固件（会话无关；浏览器演示模式返回模拟成功） */
export async function flashFirmware(config: FlashConfig): Promise<string> {
  if (!IS_TAURI) {
    await new Promise((r) => setTimeout(r, 400));
    if (!config.path.trim()) throw t("flash.noFile");
    return t("flash.demoDone", { chip: config.chip });
  }
  return await invoke<string>("flash_firmware", { config });
}

/** 选择固件文件：Tauri 走系统文件对话框；浏览器返回 null（由调用方用 file input 降级） */
export async function pickFirmwarePath(): Promise<string | null> {
  if (!IS_TAURI) return null;
  const { open } = await import("@tauri-apps/plugin-dialog");
  const picked = await open({
    multiple: false,
    directory: false,
    filters: [
      { name: t("flash.filterFirmware"), extensions: ["elf", "hex", "ihx", "bin", "uf2", "out", "axf"] },
      { name: t("flash.filterAll"), extensions: ["*"] },
    ],
  });
  return typeof picked === "string" ? picked : null;
}

// ── 内嵌 MCP 服务（AI 接入）。移动端不编译该服务，故一律返回 null 由界面隐藏卡片 ──

/** 演示模式的 MCP 状态（浏览器无内嵌服务，仍展示卡片以便预览布局） */
const DEMO_MCP_STATUS: McpStatus = {
  enabled: true,
  running: true,
  endpoint: "http://127.0.0.1:8765/mcp",
  port: 8765,
  requested_port: 8765,
  port_locked_by_env: false,
  error: null,
  bind_scope: "仅本机回环（127.0.0.1），不对外网开放",
};

/** 当前平台是否可能提供 MCP 服务（移动端外壳不编译它） */
export const MCP_AVAILABLE = !IS_TAURI || !IS_MOBILE;

/**
 * 查询 MCP 服务状态。返回 null 表示「本平台不适用」，调用方应隐藏整张卡片 ——
 * 命令未注册（移动端/旧版外壳）也归入此类，而不是抛错打断设置页渲染。
 */
export async function mcpStatus(): Promise<McpStatus | null> {
  if (!MCP_AVAILABLE) return null;
  if (!IS_TAURI) return DEMO_MCP_STATUS;
  try {
    return await invoke<McpStatus>("mcp_status");
  } catch {
    return null;
  }
}

/** 开/关 MCP 服务，返回开关后的最新状态（null 同上） */
export async function mcpSetEnabled(on: boolean): Promise<McpStatus | null> {
  if (!MCP_AVAILABLE) return null;
  if (!IS_TAURI) return { ...DEMO_MCP_STATUS, enabled: on, running: on };
  try {
    return await invoke<McpStatus>("mcp_set_enabled", { on });
  } catch {
    return null;
  }
}

/**
 * 设置监听端口（正在运行时后端会重启监听）。返回的状态里 `port` 是**实际**端口 ——
 * 被占用时后端会自动 +1，故它可能不等于传入值，界面必须按返回值提示用户。
 */
export async function mcpSetPort(port: number): Promise<McpStatus | null> {
  if (!MCP_AVAILABLE) return null;
  // 演示模式照搬真实后端的关键行为：端点跟着端口走（否则界面会显示一个不存在的端点）
  if (!IS_TAURI) {
    return {
      ...DEMO_MCP_STATUS,
      port,
      requested_port: port,
      endpoint: `http://127.0.0.1:${port}/mcp`,
    };
  }
  try {
    return await invoke<McpStatus>("mcp_set_port", { port });
  } catch {
    return null;
  }
}

// ── 全局事件（负载带 session 标签；每类事件只订阅一次，main.ts 按标签路由）──

export interface RawEvt {
  session: string;
  bytes: Uint8Array;
  /** 数据太快、界面来不及处理时，引擎在这批之前跳过的字节数（只影响显示） */
  skipped?: number;
}
export interface EntriesEvt {
  session: string;
  batch: EntriesBatch;
  /** 同上，跳过的行数 */
  skipped?: number;
}
export interface StateEvt {
  session: string;
  state: ConnState;
}

// WebView 分发与 JSON 解析发生在监听回调之前，布局和绘制又在它之后。
// 只按回调耗时限流会漏掉这两头。大批次至少留出一帧，积压已溢出时降低预览频率。
// 平常收到的短响应不等定时器，隐藏窗口也不依赖 requestAnimationFrame 才能确认。
type StreamPayload = { skipped?: number } & ({ b64: string } | EntriesBatch);

function previewDelay(p: StreamPayload): number {
  if (p.skipped) return 50;
  if ("b64" in p) return p.b64.length >= 16_384 ? 32 : 0;
  if (p.items.length >= 256) return 32;
  let bytes = 0;
  for (const item of p.items) {
    bytes += item.text.length + item.raw_hex.length;
    if (bytes >= 32_768) return 32;
  }
  return 0;
}

/** 订阅一类收到的数据（only = 只要这个会话的）。处理完一批才确认，引擎据此决定发多快。 */
async function subscribe<T extends StreamPayload>(event: string, kind: "raw" | "entries", only: string | undefined, handle: (p: T) => unknown): Promise<void> {
  const { getCurrentWebviewWindow } = await import("@tauri-apps/api/webviewWindow");
  const target = { kind: "WebviewWindow" as const, label: getCurrentWebviewWindow().label };
  await listen<T>(
    event,
    async (e) => {
      const start = performance.now();
      try {
        await handle(e.payload);
      } finally {
        // 处理一批很费时就歇一歇再要下一批，把时间留给界面操作
        const cost = performance.now() - start;
        const ack = () => void invoke("ack_events", { kind }).catch(() => {});
        const delay = Math.max(previewDelay(e.payload), cost > 8 ? Math.min(cost * 2, 200) : 0);
        if (delay) setTimeout(ack, delay);
        else ack();
      }
    },
    { target },
  );
  await invoke("attach_events", { kind, session: only ?? null });
}

/** fn 返回 Promise 时，等它完成才算处理完 */
export function onRaw(fn: (e: RawEvt) => void | Promise<void>, only?: string): void {
  if (!IS_TAURI) {
    mockOnRaw(fn);
    return;
  }
  void subscribe<{ session: string; skipped?: number; b64: string }>(EV_RAW, "raw", only, ({ session, skipped, b64 }) =>
    fn({ session, skipped, bytes: b64ToBytes(b64) }),
  );
}

export function onEntries(fn: (e: EntriesEvt) => void, only?: string): void {
  if (!IS_TAURI) {
    mockOnEntries(fn);
    return;
  }
  void subscribe<EntriesBatch & { session: string; skipped?: number }>(
    EV_ENTRIES,
    "entries",
    only,
    ({ session, skipped, epoch_anchor_ms, items }) => fn({ session, skipped, batch: { epoch_anchor_ms, items } }),
  );
}

export function onState(fn: (e: StateEvt) => void): void {
  if (!IS_TAURI) {
    mockOnState(fn);
    return;
  }
  void listen<StateEvt>(EV_STATE, (e) => fn(e.payload));
}

/** 选项被 MCP 改了（界面自己改的不会有这个事件） */
export function onOptions(fn: (e: { session: string; options: SessionOptionsDto }) => void): void {
  if (!IS_TAURI) return;
  void listen<{ session: string; options: SessionOptionsDto }>(EV_OPTIONS, (e) => fn(e.payload));
}

export interface FlashProgressEvt {
  progress: FlashProgressDto;
}

/** 烧录进度事件（全局，负载无 session 标签；各 FlashPage 监听，仅当前烧录中的页面响应）。返回退订函数 */
export function onFlashProgress(fn: (e: FlashProgressEvt) => void): () => void {
  if (!IS_TAURI) return () => {}; // 演示模式 mock 直接返回成功，无进度流
  const off = listen<FlashProgressEvt>(EV_FLASH, (e) => fn(e.payload));
  return () => void off.then((f) => f());
}

function b64ToBytes(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

/** 逐条判断规则的正则能否被引擎编译（演示模式用 JS 正则近似） */
export async function checkPatterns(patterns: string[]): Promise<boolean[]> {
  if (IS_TAURI) return invoke<boolean[]>("check_patterns", { patterns });
  return patterns.map((p) => {
    try {
      new RegExp(p);
      return true;
    } catch {
      return false;
    }
  });
}

const popupPrefix = (session: string, type: "terminal" | "logview") => `popup-${session}-${type}-`;

/** 置顶弹出接收窗口（win11 任务管理器双击弹出风格）：独立置顶小窗实时显示该会话接收区。建不出窗口时抛错 */
export async function openPopupWindow(
  session: string, type: "terminal" | "logview", onClosed: () => void, encoding: string,
): Promise<void> {
  if (!IS_TAURI) return;
  const { WebviewWindow } = await import("@tauri-apps/api/webviewWindow");
  const win = new WebviewWindow(popupPrefix(session, type) + Date.now().toString(36), {
    url: `popup.html?${new URLSearchParams({ session, type, encoding })}`,
    title: t(type === "terminal" ? "popup.title.terminal" : "popup.title.logview"),
    width: 520,
    height: 360,
    alwaysOnTop: true,
    resizable: true,
    decorations: true,
  });
  void win.once("tauri://destroyed", onClosed);
  await new Promise<void>((ok, fail) => {
    void win.once("tauri://created", () => ok());
    void win.once("tauri://error", (e) => fail(e.payload));
  });
}

/** 该会话是否还有弹出的终端小窗开着 */
export async function terminalPopupOpen(session: string): Promise<boolean> {
  if (!IS_TAURI) return false;
  const { getAllWebviewWindows } = await import("@tauri-apps/api/webviewWindow");
  return (await getAllWebviewWindows()).some((w) => w.label.startsWith(popupPrefix(session, "terminal")));
}
