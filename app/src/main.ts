// MAXCOM 前端外壳：多标签页会话管理（每标签=独立串口/TCP 会话）+ 自绘标题栏 +
// 标签持久化（Notepad++ 式恢复）。单会话逻辑整体封装在 SessionApp；
// 标签栏/持久化/事件路由由模块级 TabManager 承担。
import "./styles.css";
import { t, getLang, persistLang, applyStaticI18n, type Lang } from "./i18n";
import { IS_TAURI, IS_MOBILE, makeApi, closeSession, setActiveSession, onRaw, onEntries, onState, pickSavePath, listProbes, listChips, listUsbDevices, listHidDevices, saveTextFile, openPopupWindow, mcpStatus, mcpSetEnabled, mcpSetPort } from "./api";
import type { ConnConfig, ConnKind, ConnPhase, ConnState, DataFormat, DType, EntriesBatch, HidDeviceInfo, McpStatus, PlotSnapshotDto, PortInfo, StatsSnapshot, UsbDeviceInfo } from "./types";
import { DEFAULT_NUM_FMT, NUM_FMT_LIMITS, clampDigits, formatNumber, isNumFmtMode, normalizeNumFmt, type NumFmt, type NumFmtDigits, type NumFmtMode } from "./numfmt";
import { createDropdown, type DropdownHandle } from "./dropdown";
import { flattenChips, withAuto } from "./chips";
import { openContextMenu, commonEditItems, type CtxItem } from "./contextmenu";
import { openUrl as openExternal } from "@tauri-apps/plugin-opener";
import { TerminalPage } from "./pages/terminal";
import { LogViewPage } from "./pages/logview";
import { PlotPage, Y_PRESETS, type PlotLayout, type ViewMode } from "./pages/plot";
import { StatsPage } from "./pages/stats";
import { FlashPage, type FlashRunConfig } from "./pages/flash";
import { RulesPanel, type RulesSnapshot } from "./pages/rules";
import { ProtocolPage } from "./pages/protocol";
import { ToolsPage } from "./pages/tools";
import { LogCapture, captureStem, resolveLogFmt, type CaptureLogFormat } from "./capture";

type PageId = "terminal" | "logview" | "plot" | "stats" | "flash" | "protocol" | "tools" | "settings";
const PAGES: readonly PageId[] = ["terminal", "logview", "plot", "stats", "flash", "protocol", "tools", "settings"];

interface MsRow {
  enabled: boolean;
  content: string;
  hex: boolean;
  delayMs: number;
}

// 爆炸视图布局类型（hyprland 风格平铺）
type ExplodeLayout = "master" | "grid" | "dwindle";
type ExplodeType = "terminal" | "logview";

// ── 设置（全局共享：字体/字号/配色跨标签一致）──
interface AppSettings {
  logSize: number;
  logFamily: string;
  termSize: number;
  theme: string;
  /** 图表导出样式：theme=跟随主题；paper=论文风格（白底仿 LaTeX） */
  chartStyle: string;
  /** 是否记忆上次关闭时的窗口尺寸和位置 */
  rememberWindowState: boolean;
  /** 界面整体缩放（DPI）：100=100%，125=125% 等 */
  uiScale: number;
  /** 捕获日志时间戳格式 */
  captureLogFormat: CaptureLogFormat;
  /** 爆炸视图：显示收发页还是终端页 */
  explodeType: ExplodeType;
  /** 爆炸视图布局方式：master 主从 / grid 均分 / dwindle 斜向 */
  explodeLayout: ExplodeLayout;
  /** 收发区懒加载每页行数（超大日志虚拟滚动的窗口粒度） */
  logPageRows: number;
  /**
   * 收发区时间戳后是否标方向（← 接收 / → 发送）。
   * 实际可见性还要叠加本标签页的「本地回显」——见 SessionApp.syncDirMark()。
   */
  logDirMark: boolean;
  /** 是否启用内嵌 MCP 服务（AI 接入）。后端不持久化，启动时由这里同步过去 */
  mcpEnabled: boolean;
  /** MCP 监听端口（后端不持久化，启动时同步。被环境变量锁定时不会下发） */
  mcpPort: number;
  /** 统计表数值显示模式（见 numfmt.ts）：自适应 / 固定小数位 / 固定有效位数 / 科学计数法 */
  numFmtMode: NumFmtMode;
  /** 每种模式各自的位数（切模式不互相踩：小数位与有效位数不是一个量纲） */
  numFmtDigits: NumFmtDigits;
}
const DEFAULT_SETTINGS: AppSettings = {
  logSize: 12.5,
  logFamily: 'Consolas, "Cascadia Mono", monospace',
  termSize: 14,
  theme: "dark",
  chartStyle: "theme",
  rememberWindowState: true,
  uiScale: 100,
  captureLogFormat: "follow",
  explodeType: "logview",
  explodeLayout: "master",
  logPageRows: 500,
  logDirMark: true,
  mcpEnabled: true,
  mcpPort: 8765,
  numFmtMode: DEFAULT_NUM_FMT.mode,
  numFmtDigits: { ...DEFAULT_NUM_FMT.digits },
};
const SETTINGS_KEY = "maxcom.settings";

/** 位数输入框的标签文案随模式变化：同一个框在小数位/有效位数/尾数小数位三种语义间切换 */
const NUM_FMT_LABEL_KEYS: Record<NumFmtMode, string> = {
  auto: "settings.numFmtDigitsDecimal",
  decimal: "settings.numFmtDigitsDecimal",
  significant: "settings.numFmtDigitsSignificant",
  sci: "settings.numFmtDigitsSci",
};
const THEME_PRESETS: Record<string, string> = {
  dark: "dark",
  light: "light",
  midnight: "midnight",
  solar: "solar",
  oled: "oled",
  nord: "nord",
  dracula: "dracula",
  "solar-light": "solar-light",
  orange: "orange",
  red: "red",
  green: "green",
  pink: "pink",
  purple: "purple",
};

const TERMINAL_THEMES: Record<string, { background: string; foreground: string; cursor: string }> = {
  dark: { background: "#14161a", foreground: "#dce0e8", cursor: "#4da3ff" },
  light: { background: "#eef1f6", foreground: "#12161d", cursor: "#6aa8ff" },
  midnight: { background: "#0b1020", foreground: "#d5e2ff", cursor: "#6aa9ff" },
  solar: { background: "#002b36", foreground: "#eee8d5", cursor: "#268bd2" },
  oled: { background: "#000000", foreground: "#e8e8ea", cursor: "#4da3ff" },
  nord: { background: "#2e3440", foreground: "#eceff4", cursor: "#88c0d0" },
  dracula: { background: "#282a36", foreground: "#f8f8f2", cursor: "#bd93f9" },
  "solar-light": { background: "#fdf6e3", foreground: "#586e75", cursor: "#268bd2" },
  orange: { background: "#1a1206", foreground: "#ffe8c7", cursor: "#ff9838" },
  red: { background: "#1c0a0d", foreground: "#ffdfe1", cursor: "#ff5b6a" },
  green: { background: "#0a160d", foreground: "#dff5e4", cursor: "#39d97c" },
  pink: { background: "#1b0e18", foreground: "#ffe1f2", cursor: "#ff6fb3" },
  purple: { background: "#120a1e", foreground: "#eee4ff", cursor: "#a678ff" },
};

function loadSettings(): AppSettings {
  try {
    const raw = JSON.parse(localStorage.getItem(SETTINGS_KEY) ?? "{}") as Partial<AppSettings>;
    const st = { ...DEFAULT_SETTINGS, ...raw };
    // 数值显示格式存的是「每模式一份位数」的对象：旧库没有这两个字段、或被手改成脏值时，
    // 统一在入口收敛一次，后面各处就能假定它合法（见 numfmt.normalizeNumFmt）
    const nf = normalizeNumFmt({ mode: st.numFmtMode, digits: st.numFmtDigits });
    st.numFmtMode = nf.mode;
    st.numFmtDigits = nf.digits;
    return st;
  } catch {
    return { ...DEFAULT_SETTINGS };
  }
}
let currentSettings = loadSettings();
applyTheme();

// 手机/平板 UA 时标记 <html data-platform=mobile>，供 styles.css 对移动端做
// 专属布局门控（桌面 UA 永不匹配，故不触发，桌面布局不受影响）。
if (IS_MOBILE) {
  document.documentElement.setAttribute("data-platform", "mobile");
}

function resolveThemeId(): string {
  if (currentSettings.theme === "system") {
    return window.matchMedia?.("(prefers-color-scheme: light)").matches ? "light" : "dark";
  }
  return THEME_PRESETS[currentSettings.theme] ?? "dark";
}

function applyTheme() {
  document.documentElement.dataset.theme = resolveThemeId();
}

// 跟随系统时监听系统深浅色变化
if (typeof window.matchMedia === "function") {
  const mq = window.matchMedia("(prefers-color-scheme: light)");
  mq.addEventListener?.("change", () => {
    if (currentSettings.theme === "system") applyTheme();
  });
}

function deepCopy<T>(v: T): T {
  return JSON.parse(JSON.stringify(v)) as T;
}

// ── 会话模板：启动时把 #session-root 的静态子树克隆留档，之后每个标签页各克隆一份 ──
const rootEl = document.getElementById("session-root")!;
const PRISTINE: HTMLElement[] = [...rootEl.children].map((n) => n.cloneNode(true) as HTMLElement);
rootEl.replaceChildren();

const BAUD_PRESETS = [
  "1200", "2400", "4800", "9600", "14400", "19200", "28800", "38400", "57600",
  "76800", "115200", "230400", "250000", "460800", "500000", "921600",
  "1000000", "1152000", "1500000", "2000000",
];

// RTT 常见目标芯片不再内置硬编码列表：芯片候选一律由 probe-rs 提供（见 loadChips），
// 浏览器演示模式由 api.ts 的 DEMO_CHIP_FAMILIES 兜底。

function seededMsRows(): MsRow[] {
  return [
    { enabled: true, content: "13 00 FF 88", hex: true, delayMs: 1000 },
    { enabled: true, content: "output string", hex: false, delayMs: 1000 },
  ];
}

/** 发送历史（全局共享，所有标签页共用一份 ↑↓ 历史） */
const HISTORY: string[] = (() => {
  try {
    const v = JSON.parse(localStorage.getItem("maxcom.sendhist") ?? "[]");
    return Array.isArray(v) ? (v as string[]) : [];
  } catch {
    return [];
  }
})();
function pushHistory(text: string) {
  const trimmed = text.trim();
  if (!trimmed) return;
  const i = HISTORY.indexOf(trimmed);
  if (i >= 0) HISTORY.splice(i, 1);
  HISTORY.unshift(trimmed);
  if (HISTORY.length > 50) HISTORY.pop();
  localStorage.setItem("maxcom.sendhist", JSON.stringify(HISTORY));
}

/** TCP/UDP 主机历史（全局共享） */
function loadTcpHosts(): string[] {
  try {
    const v = JSON.parse(localStorage.getItem("maxcom.tcphosts") ?? '["127.0.0.1"]');
    return Array.isArray(v) && v.length ? (v as string[]) : ["127.0.0.1"];
  } catch {
    return ["127.0.0.1"];
  }
}
function saveTcpHost(host: string): string[] {
  const hosts = [...new Set([host, ...loadTcpHosts()])].slice(0, 8);
  localStorage.setItem("maxcom.tcphosts", JSON.stringify(hosts));
  return hosts;
}

function fmtBytes(n: number): string {
  if (n >= 1024 * 1024) return `${(n / 1024 / 1024).toFixed(2)} MB`;
  if (n >= 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${n} B`;
}

/** 串口设备短名：Windows 保留 COMx，Linux/macOS 只显示 ttyUSB/ttyACM/cu.* 等 */
function shortPortName(device: string): string {
  const base = device.replace(/\\/g, "/").split("/").pop() ?? device;
  const m = base.match(/(tty(?:USB|ACM|AMA|S|O|LP|THS|XR)?\d+|cu\.[A-Za-z0-9._-]+|COM\d+)/i);
  return m ? m[0] : base;
}

/** 串口下拉标签：避免 Windows "COM14 | WCH-Link SERIAL (COM14)" 重复显示 COM 号 */
function formatPortLabel(p: PortInfo): string {
  const dev = shortPortName(p.device);
  const desc = (p.description || "").trim();
  if (!desc) return dev;
  const dl = desc.toLowerCase();
  const dvl = dev.toLowerCase();
  const pvl = p.device.toLowerCase();
  if (dl.includes(dvl) || dl.includes(pvl)) return desc;
  return `${dev} | ${desc}`;
}

/** 状态栏/标签标题里的串口长路径也换成短名 */
function displayLabel(label: string): string {
  return label.replace(/\/dev\/[^\s@]+/g, (m) => shortPortName(m));
}

/** 4 位十六进制数字（小写） */
function hex4(n: number): string {
  return n.toString(16).padStart(4, "0").toLowerCase();
}

/** 浏览器/演示模式：触发文本文件下载（Tauri 走 saveTextFile 落盘） */
function downloadTextFile(name: string, content: string) {
  const blob = new Blob([content], { type: "text/plain;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.click();
  URL.revokeObjectURL(url);
}

/** USB 设备下拉标签 */
function usbDeviceLabel(d: UsbDeviceInfo): string {
  const label = d.product || d.manufacturer || "USB Device";
  const sn = d.serial ? ` [${d.serial}]` : "";
  return `${label} (${hex4(d.vid)}:${hex4(d.pid)})${sn}`;
}

/** HID 设备下拉标签 */
function hidDeviceLabel(d: HidDeviceInfo): string {
  const label = d.product || d.manufacturer || "HID Device";
  const sn = d.serial ? ` [${d.serial}]` : "";
  const usage = d.usage_page ? ` (usage 0x${d.usage_page.toString(16).padStart(4, "0")})` : "";
  return `${label}${sn}${usage}`;
}

/** 指示灯样式 */
type DotState = "on" | "off" | "busy" | "err";

/**
 * 连接状态 → 指示灯样式。顶栏圆点与标签页圆点共用本函数，
 * 保证「同一会话在顶栏与标签上永远同一颜色」（此前会出现标签红、顶栏灰的不一致）。
 * - on：链路可用
 * - busy：连接中 / 自动重连中（脉冲）
 * - err：异常结束且不会自动恢复（红）
 * - off：未连接（灰）
 */
function connDotState(connected: boolean, phase: ConnPhase | undefined, hasError: boolean): DotState {
  if (connected) return "on";
  if (phase === "connecting" || phase === "reconnecting") return "busy";
  if (phase === "failed" || hasError) return "err";
  return "off";
}

// ══════════════════════════ 单个会话（一个标签页）══════════════════════════
class SessionApp {
  readonly id: string;
  readonly seqNo: number;
  customName: string | null;
  el: HTMLDivElement;

  // 连接态
  connected = false;
  /** 连接阶段（引擎上报；连接按钮/指示灯/文案的唯一依据） */
  phase: ConnPhase = "disconnected";
  /** 自动重连已尝试次数（phase = reconnecting 时显示） */
  reconnectAttempt = 0;
  connKind: ConnKind = "serial";
  dtrOn = false;
  rtsOn = false;
  stateLabel: string | null = null;
  lastError: string | null = null;
  /** 显式连接后需补发一次绘图格式（自动重连不补发，避免清空已缓冲的波形） */
  private pendingPlotFmt = false;
  /** 「取消」点下后等引擎确认：期间忽略重复点击，避免连点触发两次断开 */
  private cancelPending = false;

  currentPage: PageId = "logview";

  // ── 查找（Ctrl+F）──
  // 每个会话一份查找状态：切标签时各自保留自己的词与当前命中位置。
  /** 查找词（空 = 未开启查找） */
  findQuery = "";
  /** 当前查找栏是否展开 */
  findOpen = false;

  // 定时器
  timerHandle: number | null = null; // 定时发送
  msLoopTimer: number | null = null; // 多字符串循环
  private hintTimer: number | null = null;
  private quickFilterTimer: number | null = null;

  api: ReturnType<typeof makeApi>;
  terminalPage!: TerminalPage;
  logViewPage!: LogViewPage;
  plotPage!: PlotPage;
  statsPage!: StatsPage;
  flashPage!: FlashPage;
  rulesPanel!: RulesPanel;
  protocolPage!: ProtocolPage;
  toolsPage!: ToolsPage;

  connTypeDd!: DropdownHandle;
  portDd!: DropdownHandle;
  baudDd!: DropdownHandle;
  usbDeviceDd!: DropdownHandle;
  usbIfaceDd!: DropdownHandle;
  hidDeviceDd!: DropdownHandle;
  parityDd!: DropdownHandle;
  databitsDd!: DropdownHandle;
  stopbitsDd!: DropdownHandle;
  flowctlDd!: DropdownHandle;
  tsModeDd!: DropdownHandle;
  encodingDd!: DropdownHandle;
  splitModeDd!: DropdownHandle;
  tcpHostDd!: DropdownHandle;
  probeDd!: DropdownHandle;
  chipDd!: DropdownHandle;
  newlineDd!: DropdownHandle;
  sendModeDd!: DropdownHandle;
  plotFmtDd!: DropdownHandle;
  plotDtypeDd!: DropdownHandle;
  plotEndianDd!: DropdownHandle;
  plotASplitDd!: DropdownHandle;
  plotFrameLenDd!: DropdownHandle;
  plotViewDd!: DropdownHandle;
  plotLayoutDd!: DropdownHandle;
  plotYRangeDd!: DropdownHandle;

  historyIdx = -1;
  msRows: MsRow[];
  private pendingPort: string | null = null;
  private pendingProbe: string | null = null;
  /** 开启 HEX 显示前用户选的分包方式：关闭 HEX 后恢复。null=未处于 HEX 锁定时 */
  private hexPreSplit: string | null = null;

  /** 日志捕获累计器（进行中非 null） */
  /** 本会话的收发/终端 page 容器（爆炸视图会把它们移出 this.el，缓存后 q() 仍可回退查找） */
  private pageEls: HTMLElement[] = [];
  private logCapture: LogCapture | null = null;

  /** 是否正在捕获日志（供关闭确认等模块级判断） */
  get isLogCapturing(): boolean {
    return this.logCapture !== null;
  }

  constructor(id: string, name: string | null, snap?: Record<string, string>) {
    this.id = id;
    this.seqNo = ++seqCounter;
    this.customName = name;
    this.el = document.createElement("div");
    this.el.className = "session-ui hidden-session";
    for (const n of PRISTINE) this.el.appendChild(n.cloneNode(true));
    // 静态标签（data-i18n）按当前语言落地
    applyStaticI18n(this.el);

    this.api = makeApi(id);

    // 快照派生数据先解析（页面构造时要用）
    let rules0: Partial<RulesSnapshot> = {};
    if (snap?.["rulesjson"]) {
      try {
        rules0 = JSON.parse(snap["rulesjson"]) as Partial<RulesSnapshot>;
      } catch {
        /* 忽略坏数据 */
      }
    }
    this.msRows = snap?.["msjson"] ? this.parseMsRows(snap["msjson"]) : seededMsRows();

    this.wireConnectionArea();
    this.wirePages(rules0);
    // 捕获本会话 .page 容器引用：爆炸视图移动 pageEl 后，q() 回退仍能命中
    this.pageEls = Array.from(this.el.querySelectorAll<HTMLElement>(".page"));
    this.wireLogBar();
    this.wirePanels();
    this.wireSendArea();
    this.wireMultistr();
    this.wirePlotControls();
    this.applySettingsInputs(currentSettings);
    this.applyMcpStatus(lastMcpStatus);
    this.syncDirMark();

    rootEl.appendChild(this.el);

    if (snap) this.applySnapshot(snap);
    void this.refreshPorts();
  }

  private q<T extends HTMLElement>(sel: string): T {
    const inRoot = this.el.querySelector<T>(sel);
    if (inRoot) return inRoot;
    // 爆炸视图会把本会话 .page（含 send-input / log-view / 控制条）移出 this.el，
    // 此时 this.el.querySelector 返回 null，导致发送/数据更新等二次查询失效。
    // 回退到捕获的 .page 容器内查找，移动后 q() 仍能命中。
    for (const p of this.pageEls) {
      const n = p.querySelector<T>(sel);
      if (n) return n;
    }
    return this.el.querySelector<T>(sel)!;
  }

  private parseMsRows(json: string): MsRow[] {
    try {
      const v = JSON.parse(json);
      return Array.isArray(v) ? (v as MsRow[]) : seededMsRows();
    } catch {
      return seededMsRows();
    }
  }

  // ── 顶栏连接区 ──
  private wireConnectionArea() {
    this.connTypeDd = createDropdown({
      items: [
        { value: "serial", label: t("conn.serial") },
        { value: "tcp_client", label: t("conn.tcp") },
        { value: "udp_client", label: t("conn.udp") },
        { value: "ssh", label: t("conn.ssh") },
        { value: "telnet", label: t("conn.telnet") },
        { value: "rtt", label: t("conn.rtt") },
        { value: "winusb", label: t("conn.winusb") },
        { value: "hid", label: t("conn.hid") },
      ],
      onChange: (v) => this.switchConnKind(v as ConnKind, false),
    });
    this.q("#conn-type-dd").replaceWith(this.connTypeDd.el);

    this.portDd = createDropdown({ items: [], placeholder: t("conn.port.placeholder"), width: 260 });
    this.q("#serial-port-dd").replaceWith(this.portDd.el);

    this.baudDd = createDropdown({
      items: BAUD_PRESETS.map((b) => ({ value: b, label: b })),
      value: "115200",
      editable: true,
      placeholder: t("conn.baud.placeholder"),
      width: 120,
      onChange: (v) => {
        // 已连接时改波特率 → 自动断开并按新波特率重连（无需手动断开再连）
        if (this.connected) {
          // 重新构造配置：只改 baud，其余用「当前已建立连接的同一套参数」——toggleConnect(true)
          // 会重读各下拉当前值，这正好把用户需调整的参数一并应用。
          this.setHint(t("conn.baud.reconnect", { baud: v }), false);
          void this.toggleConnect(true).catch(() => {});
        }
      },
    });
    this.q("#baud-dd").replaceWith(this.baudDd.el);

    this.q("#refresh-ports").addEventListener("click", () => void this.refreshPorts());

    // ── USB (winusb) 设备枚举 ──
    this.usbDeviceDd = createDropdown({ items: [], placeholder: t("conn.usb.placeholder"), width: 260 });
    this.q("#usb-device-dd").replaceWith(this.usbDeviceDd.el);
    // replaceWith 会丢掉 placeholder 上的 usb-only/hidden class，必须补回（syncConnTypeUI 靠它显隐）
    this.usbDeviceDd.el.classList.add("usb-only", "hidden");
    this.usbIfaceDd = createDropdown({ items: [], placeholder: t("conn.usbIface.placeholder"), width: 100 });
    this.q("#usb-iface-dd").replaceWith(this.usbIfaceDd.el);
    this.usbIfaceDd.el.classList.add("usb-only", "hidden");
    this.q("#refresh-usb").addEventListener("click", () => void this.refreshUsbDevices());
    this.usbDeviceDd.el.addEventListener("change", () => {
      this.setUsbIfaceItems();
    });

    // ── HID 设备枚举 ──
    this.hidDeviceDd = createDropdown({ items: [], placeholder: t("conn.hid.placeholder"), width: 260 });
    this.q("#hid-device-dd").replaceWith(this.hidDeviceDd.el);
    this.hidDeviceDd.el.classList.add("hid-only", "hidden");
    this.q("#refresh-hid").addEventListener("click", () => void this.refreshHidDevices());

    const mkin = (id: string, items: string[], initial: string, onChange?: (v: string) => void): DropdownHandle => {
      const dd = createDropdown({ items: items.map((v) => ({ value: v, label: v })), value: initial, onChange });
      this.q(`#${id}-dd`).replaceWith(dd.el);
      return dd;
    };
    this.parityDd = mkin("parity", ["none", "even", "odd"], "none");
    this.databitsDd = mkin("databits", ["8", "7", "6", "5"], "8");
    this.stopbitsDd = mkin("stopbits", ["1", "2"], "1");
    this.flowctlDd = mkin("flowctl", ["none", "software(XON/XOFF)", "hardware(RTS/CTS)"], "none");

    this.tsModeDd = createDropdown({
      items: [
        { value: "absolute", label: t("ts.absolute") },
        { value: "relative", label: t("ts.relative") },
        { value: "delta", label: t("ts.delta") },
        { value: "none", label: t("ts.none") },
      ],
      value: "absolute",
      onChange: () => {
        this.logViewPage.setTsMode(); // 改时间戳格式对历史数据也生效
        this.applyLogOptions();
      },
    });
    this.q("#ts-mode-dd").replaceWith(this.tsModeDd.el);

    this.encodingDd = createDropdown({
      items: [
        { value: "auto", label: t("encoding.auto") },
        { value: "utf-8", label: "UTF-8" },
        { value: "gbk", label: "GBK" },
        { value: "gb2312", label: "GB2312" },
        { value: "latin-1", label: "Latin-1" },
      ],
      value: "auto",
      onChange: () => this.applyLogOptions(),
    });
    this.q("#encoding-dd").replaceWith(this.encodingDd.el);

    this.splitModeDd = createDropdown({
      items: [
        { value: "timeout", label: t("log.splitMode.timeout") },
        { value: "line", label: t("log.splitMode.line") },
      ],
      value: "line",
      onChange: () => {
        this.applyLogOptions();
        this.syncIdleTimeout();
      },
    });
    this.q("#split-mode-dd").replaceWith(this.splitModeDd.el);
    this.syncIdleTimeout();

    const dtrChk = this.q<HTMLInputElement>("#dtr-chk");
    const rtsChk = this.q<HTMLInputElement>("#rts-chk");
    dtrChk.addEventListener("change", () => {
      this.dtrOn = dtrChk.checked;
      void this.api.setDtr(this.dtrOn).catch((e) => this.setHint(t("conn.dtr.error", { e })));
    });
    rtsChk.addEventListener("change", () => {
      this.rtsOn = rtsChk.checked;
      void this.api.setRts(this.rtsOn).catch((e) => this.setHint(t("conn.rts.error", { e })));
    });

    this.q("#more-serial").addEventListener("click", () => this.q("#serial-setup").classList.toggle("hidden"));
    this.q("#setup-ok").addEventListener("click", () => this.q("#serial-setup").classList.add("hidden"));

    const autoReconnectChk = this.q<HTMLInputElement>("#auto-reconnect");
    autoReconnectChk.addEventListener("change", () => void this.api.setAutoReconnect(autoReconnectChk.checked));

    this.tcpHostDd = createDropdown({
      items: loadTcpHosts().map((h) => ({ value: h, label: h })),
      value: "127.0.0.1",
      editable: true,
      placeholder: t("conn.host.placeholder"),
      width: 150,
    });
    this.q("#tcp-host-dd").replaceWith(this.tcpHostDd.el);

    this.probeDd = createDropdown({ items: [], placeholder: t("conn.probe.placeholder"), width: 150 });
    this.q("#probe-dd").replaceWith(this.probeDd.el);
    this.q("#refresh-probes").addEventListener("click", () => void this.refreshProbes());

    this.chipDd = createDropdown({
      items: withAuto([]),
      value: "auto",
      editable: true,
      placeholder: t("conn.chip.placeholder"),
      width: 150,
    });
    this.q("#rtt-chip-dd").replaceWith(this.chipDd.el);
    // 默认即“自动检测”；用 setValue 让输入框显示“自动检测”标签而非原始值 "auto"
    this.chipDd.setValue("auto");
    void this.loadChips();

    this.syncConnTypeUI();

    this.q("#connect-btn").addEventListener("click", () => this.toggleConnect());
  }

  async refreshProbes() {
    try {
      const probes = await listProbes();
      this.probeDd.setItems(
        probes.map((p) => ({
          value: p.selector,
          label: `${p.identifier} [${p.selector}]`,
        })),
      );
      if (this.pendingProbe) {
        this.probeDd.setValue(this.pendingProbe);
        this.pendingProbe = "";
      }
    } catch (e) {
      this.setHint(t("probe.enumerate.error", { e }));
    }
  }

  /** USB 设备下拉数据（winusb 传输）。key = "vid:pid"（hex，小写）。 */
  private usbDevs: UsbDeviceInfo[] = [];

  async refreshUsbDevices() {
    try {
      this.usbDevs = await listUsbDevices();
      const items = this.usbDevs.map((d) => ({
        value: `${hex4(d.vid)}:${hex4(d.pid)}`,
        label: usbDeviceLabel(d),
      }));
      this.usbDeviceDd.setItems(items);
      if (this.pendingUsb) {
        this.usbDeviceDd.setValue(this.pendingUsb);
        this.pendingUsb = "";
      }
      this.setUsbIfaceItems();
      if (this.pendingUsbIface) {
        this.usbIfaceDd.setValue(this.pendingUsbIface);
        this.pendingUsbIface = "";
      }
    } catch (e) {
      this.setHint(t("usb.enumerate.error", { e }));
    }
  }

  /** 按当前选中的 USB 设备刷新接口下拉（key = 接口号字符串，"" = 自动） */
  private setUsbIfaceItems() {
    const dev = this.usbDevs.find((d) => `${hex4(d.vid)}:${hex4(d.pid)}` === this.usbDeviceDd.value);
    if (!dev || dev.interfaces.length === 0) {
      this.usbIfaceDd.setItems([{ value: "", label: t("conn.usbIface.auto") }]);
      return;
    }
    this.usbIfaceDd.setItems(
      dev.interfaces.map((i) => ({
        value: String(i.number),
        label: `${t("conn.usbIface.prefix")} ${i.number} (0x${i.class.toString(16).padStart(2, "0")})`,
      })),
    );
  }

  /** HID 设备下拉数据（hid 传输）。key = "vid:pid[:serial]"（serial 非空用于区分同 VID:PID 多设备）。 */
  async refreshHidDevices() {
    try {
      const devs = await listHidDevices();
      const items = devs.map((d) => ({
        value: `${hex4(d.vid)}:${hex4(d.pid)}${d.serial ? `:${d.serial}` : ""}`,
        label: hidDeviceLabel(d),
      }));
      this.hidDeviceDd.setItems(items);
      if (this.pendingHid) {
        this.hidDeviceDd.setValue(this.pendingHid);
        this.pendingHid = "";
      }
    } catch (e) {
      this.setHint(t("hid.enumerate.error", { e }));
    }
  }

  private pendingUsb = "";
  private pendingUsbIface = "";
  private pendingHid = "";

  /** 从 probe-rs 拉取内置目标芯片候选（浏览器演示模式用少量内置列表）。 */
  private async loadChips() {
    try {
      const items = withAuto(flattenChips(await listChips()));
      const cur = this.chipDd.value;
      this.chipDd.setItems(items);
      // setItems 在“当前值不在候选”时会重置为第一项（auto）；这里回填保持用户手输芯片不被清空
      if (cur) this.chipDd.setValue(cur);
    } catch {
      /* 拉取失败时保留“自动检测”候选，仍可手动输入芯片名 */
    }
  }

  refreshTcpHostItems() {
    const cur = this.tcpHostDd.value;
    this.tcpHostDd.setItems(loadTcpHosts().map((h) => ({ value: h, label: h })));
    if (cur) this.tcpHostDd.setValue(cur);
  }

  async refreshPorts() {
    try {
      const ports = await this.api.listPorts();
      for (const p of ports) PORT_NAMES.set(p.device, p.description || "");
      this.portDd.setItems(
        ports.map((p) => ({ value: p.device, label: formatPortLabel(p) })),
      );
      // 恢复的端口可能不在当前列表（设备未插上）：setValue 可显示任意值，保住用户配置不被重置
      if (this.pendingPort) {
        this.portDd.setValue(this.pendingPort);
        this.pendingPort = null;
      }
    } catch {
      /* 浏览器演示模式由 mock 提供 */
    }
  }

  /**
   * 切换顶栏连接类型：更新下拉与表单可见性，并按需刷新该类型的候选列表。
   *
   * `byLink = true` 表示这是**链路回填**（连接由 MCP/AI 侧发起，顶栏要跟上真实类型）。
   * 此时跳过那几项"为用户操作服务"的副作用：SSH/Telnet 的默认端口填写会覆盖用户输入，
   * 而探针/USB/HID 列表枚举耗时不短，链路回填不需要它们（用户切到该类型时自然会触发）。
   */
  private switchConnKind(kind: ConnKind, byLink: boolean) {
    this.connKind = kind;
    this.connTypeDd.setValue(kind);
    if (!byLink) {
      const portEl = this.q<HTMLInputElement>("#tcp-port");
      if ((kind === "ssh" || kind === "telnet") && (portEl.value === "" || portEl.value === "8888")) {
        portEl.value = kind === "ssh" ? "22" : "23";
      }
      if (kind === "rtt") void this.refreshProbes();
      if (kind === "winusb") void this.refreshUsbDevices();
      if (kind === "hid") void this.refreshHidDevices();
    }
    this.syncConnTypeUI();
  }

  private syncConnTypeUI() {
    const isSerial = this.connKind === "serial";
    const isRtt = this.connKind === "rtt";
    const isUsb = this.connKind === "winusb";
    const isHid = this.connKind === "hid";
    const isNetwork =
      this.connKind === "tcp_client" || this.connKind === "udp_client" ||
      this.connKind === "ssh" || this.connKind === "telnet";
    const isSsh = this.connKind === "ssh";
    this.el.querySelectorAll<HTMLElement>(".serial-only").forEach((el) => el.classList.toggle("hidden", !isSerial));
    this.el.querySelectorAll<HTMLElement>(".rtt-only").forEach((el) => el.classList.toggle("hidden", !isRtt));
    this.el.querySelectorAll<HTMLElement>(".usb-only").forEach((el) => el.classList.toggle("hidden", !isUsb));
    this.el.querySelectorAll<HTMLElement>(".hid-only").forEach((el) => el.classList.toggle("hidden", !isHid));
    this.probeDd.el.classList.toggle("hidden", !isRtt);
    this.chipDd.el.classList.toggle("hidden", !isRtt);
    // 直接引用兜底（replaceWith 换过节点的元素，防止 class 丢失时 querySelectorAll 漏管）
    this.usbDeviceDd.el.classList.toggle("hidden", !isUsb);
    this.usbIfaceDd.el.classList.toggle("hidden", !isUsb);
    this.hidDeviceDd.el.classList.toggle("hidden", !isHid);
    this.portDd.el.classList.toggle("hidden", !isSerial);
    this.q("#refresh-ports").classList.toggle("hidden", !isSerial);
    this.baudDd.el.classList.toggle("hidden", !isSerial);
    this.tcpHostDd.el.classList.toggle("hidden", !isNetwork);
    this.q("#tcp-port").classList.toggle("hidden", !isNetwork);
    this.q("#ssh-user").classList.toggle("hidden", !isSsh);
    this.q("#ssh-pass").classList.toggle("hidden", !isSsh);
  }

  /** 连接过程进行中（连接中 / 自动重连中）——此时连接按钮显示「取消」 */
  private isBusy(): boolean {
    return this.phase === "connecting" || this.phase === "reconnecting";
  }

  private async toggleConnect(forceConnect = false) {
    // ① 连接中 / 自动重连中 → 本次点击是「取消」：先给界面反馈，再中止后端过程。
    //    不等握手返回（SSH 最长 20s）、也要能掐断自动重连循环 —— 用户不该被迫等或
    //    靠「再点一次连接弹报错」来停止重连。
    if (!forceConnect && this.isBusy()) {
      if (this.cancelPending) return; // 防连点：等待后端确认期间忽略重复点击
      this.cancelPending = true;
      this.setConnPhase("disconnected"); // 乐观：按钮/指示灯立刻回到未连接
      try {
        await this.api.cancelConnect(); // 掐掉进行中的连接尝试
        await this.api.disconnect(); // 掐掉自动重连循环（会话仍在时）
      } catch {
        /* 忽略：状态以随后的事件为准 */
      }
      this.cancelPending = false;
      return;
    }
    // ② 已连接 → 断开（后端同时会中止连接尝试与重连循环）
    if (this.connected && !forceConnect) {
      this.setConnPhase("disconnected");
      try {
        await this.api.disconnect();
      } catch {
        /* 忽略 */
      }
      return;
    }
    // ③ 连接意图（含 forceConnect：先释放后端可能残留/仍占用的连接，单连接设计）
    let backend = this.connected;
    try {
      backend = (await this.api.connState()).connected;
    } catch {
      /* 查询失败：沿用本地状态 */
    }
    if (backend) {
      try {
        await this.api.disconnect();
      } catch {
        /* 忽略 */
      }
      this.connected = false;
    }
    let cfg: ConnConfig;
    if (this.connKind === "serial") {
      cfg = {
        type: "serial",
        port: this.portDd.value,
        baud: Number(this.baudDd.value) || 115200,
        data_bits: Number(this.databitsDd.value) || 8,
        parity: this.parityDd.value as "none" | "even" | "odd",
        stop_bits: this.stopbitsDd.value === "2" ? ("2" as const) : ("1" as const),
        flow_control: this.flowctlDd.value.startsWith("software")
          ? ("software" as const)
          : this.flowctlDd.value.startsWith("hardware")
            ? ("hardware" as const)
            : ("none" as const),
      };
      if (!cfg.port) {
        alert(t("conn.noPort"));
        return;
      }
    } else if (this.connKind === "rtt") {
      const probe = this.probeDd.value;
      const chip = this.chipDd.value.trim();
      const up = Math.max(0, Number(this.q<HTMLInputElement>("#rtt-up").value) || 0);
      const down = Math.max(0, Number(this.q<HTMLInputElement>("#rtt-down").value) || 0);
      const addrRaw = this.q<HTMLInputElement>("#rtt-addr").value.trim();
      const rtt_address = addrRaw ? Number(addrRaw) || 0 : null;
      // 空芯片名 / "auto" → probe-rs 自动识别目标芯片（后端处理），故不强制填写
      cfg = { type: "rtt", probe_selector: probe, chip, up_channel: up, down_channel: down, rtt_address };
    } else if (this.connKind === "winusb") {
      const key = this.usbDeviceDd.value;
      const parts = key.split(":");
      const vid = parseInt(parts[0] ?? "", 16) || 0;
      const pid = parseInt(parts[1] ?? "", 16) || 0;
      const ifaceRaw = this.usbIfaceDd.value;
      const ifaceNum = ifaceRaw === "" ? null : Number(ifaceRaw);
      cfg = { type: "winusb", vid, pid, interface: ifaceNum };
      if (!key) {
        alert(t("conn.noUsb"));
        return;
      }
    } else if (this.connKind === "hid") {
      const key = this.hidDeviceDd.value;
      const parts = key.split(":");
      const vid = parseInt(parts[0] ?? "", 16) || 0;
      const pid = parseInt(parts[1] ?? "", 16) || 0;
      const serial = parts.length > 2 ? parts.slice(2).join(":") : null;
      const report_id = Math.max(0, Number(this.q<HTMLInputElement>("#hid-report-id").value) || 0);
      const strip_report_id = this.q<HTMLInputElement>("#hid-strip").checked;
      cfg = { type: "hid", vid, pid, serial, report_id, strip_report_id };
      if (!key) {
        alert(t("conn.noHid"));
        return;
      }
    } else {
      const host = this.tcpHostDd.value;
      const port = Number(this.q<HTMLInputElement>("#tcp-port").value) || 8888;
      if (this.connKind === "ssh") {
        cfg = {
          type: "ssh",
          host,
          port,
          username: this.q<HTMLInputElement>("#ssh-user").value.trim(),
          password: this.q<HTMLInputElement>("#ssh-pass").value,
          cols: this.terminalPage.getCols(),
          rows: this.terminalPage.getRows(),
        };
      } else if (this.connKind === "telnet") {
        cfg = { type: "telnet", host, port };
      } else {
        cfg = {
          type: this.connKind === "tcp_client" ? ("tcp_client" as const) : ("udp_client" as const),
          host,
          port,
        };
      }
      saveTcpHost(host);
      for (const s of sessions.values()) s.refreshTcpHostItems();
    }
    void this.api.setAutoReconnect(this.q<HTMLInputElement>("#auto-reconnect").checked);
    // 串口默认拉高 DTR/RTS（多数设备期望的打开姿态）；连接建立后由 onLinkUp 下发
    if (this.connKind === "serial") {
      this.dtrOn = true;
      this.rtsOn = true;
      this.q<HTMLInputElement>("#dtr-chk").checked = true;
      this.q<HTMLInputElement>("#rts-chk").checked = true;
    }
    // 立刻把按钮切成「取消 + 转圈」：connect 只是「开始连接」，结果经 state 事件回来
    // （连接失败也走事件 → 顶栏红点 + 错误文案，不再弹模态框打断操作）
    this.pendingPlotFmt = true;
    this.setConnPhase("connecting");
    this.api.connect(cfg).catch((e) => {
      // 仅前置错误会同步 reject（参数非法 / 会话已被占用 / 线程创建失败）
      this.setConnPhase("disconnected", String(e));
      this.setHint(t("conn.connectError", { e }));
    });
  }

  /** 烧录页“一键运行”：把探针/芯片信息带回顶栏 RTT 配置并自动连接 */
  private connectRttAfterFlash(cfg: FlashRunConfig) {
    this.connTypeDd.setValue("rtt");
    this.connKind = "rtt";
    // 顶栏探针列表可能尚未加载（异步），用 pendingProbe 保证 refreshProbes 完成后回填
    this.pendingProbe = cfg.probe_selector;
    this.probeDd.setValue(cfg.probe_selector);
    this.chipDd.setValue(cfg.chip);
    (this.q("#rtt-up") as HTMLInputElement).value = String(cfg.up_channel);
    (this.q("#rtt-down") as HTMLInputElement).value = String(cfg.down_channel);
    (this.q("#rtt-addr") as HTMLInputElement).value = cfg.rtt_address == null ? "" : String(cfg.rtt_address);
    this.syncConnTypeUI();
    // 强制连接：无论当前是否已有连接（含后端残留 active），先同步并在 toggleConnect 内释放再连。
    void this
      .toggleConnect(true)
      .catch((e) => this.setHint(t("rtt.switchError", { e })));
  }

  /** 连接状态事件（引擎推送，经全局路由进入） */
  applyConnState(s: ConnState) {
    const wasConnected = this.connected;
    this.connected = s.connected;
    // 旧后端不带 phase：按 connected/error 兜底推断，行为与改动前一致
    this.phase = s.phase ?? (s.connected ? "connected" : s.error ? "failed" : "disconnected");
    this.reconnectAttempt = s.attempt ?? 0;
    // 空 label（连接中/已取消）保留上一次的连接标签，避免顶栏文案闪空
    if (s.label) this.stateLabel = displayLabel(s.label);
    // 链路类型回填：连接可能是 **MCP/AI 侧发起**的，此时顶栏「连接类型」下拉还停在
    // 用户上次的选择上，会显示成另一种传输（例如真连串口却显示 TCP）。
    // 只在链路确实可用时回填；断开态不回填，让用户的选择留着便于原样重连。
    // 注意只回填**类型**、不动地址输入：那些字段是用户"下一次连接"的填写区，
    // 本次链路的确切目标由顶栏 #conn-label（引擎给的 label）权威表示。
    if (s.connected && s.kind && s.kind !== this.connKind) this.switchConnKind(s.kind, true);
    this.lastError = s.error ?? null;
    if (s.connected) this.cancelPending = false;
    if (!s.connected) this.terminalPage.clear();
    else if (this.connKind === "ssh") this.terminalPage.syncPtySize();
    this.protocolPage.setConnected(s.connected);
    this.renderConnUI();
    renderTabs();
    if (s.connected && !wasConnected) this.onLinkUp();
  }

  /** 链路建立后的补发（显式连接的绘图格式 + DTR/RTS + SSH PTY 尺寸） */
  private onLinkUp() {
    // DTR/RTS 无条件下发：连接可能是 **MCP 侧发起**的，此时本地 connKind（顶栏下拉的
    // 选择）未必与真实链路一致（AI 说"连了串口"，而用户下拉还停在 TCP），
    // 按 connKind 门控会漏掉这次补发。非串口传输的 setDtr/setRts 是 no-op，多发无副作用。
    void this.api.setDtr(this.dtrOn).catch(() => {});
    void this.api.setRts(this.rtsOn).catch(() => {});
    if (this.connKind === "ssh") this.terminalPage.syncPtySize();
    // 仅显式连接后下发一次绘图格式（自动重连不重发，否则会清空已缓冲的波形）
    if (this.pendingPlotFmt) {
      this.pendingPlotFmt = false;
      void this.api.setPlotFormat(this.buildPlotFormat()).catch(() => {});
    }
  }

  /** 乐观更新本地连接阶段（点击后立刻反馈，随后被引擎事件覆盖/校正） */
  private setConnPhase(phase: ConnPhase, error: string | null = null) {
    this.phase = phase;
    this.reconnectAttempt = 0;
    if (phase === "connecting") {
      this.connected = false;
      this.lastError = null; // 新一次尝试：清掉上次的失败原因
    } else if (phase === "disconnected" || phase === "cancelled") {
      this.connected = false;
      this.lastError = error;
    }
    if (error !== null) this.lastError = error;
    this.renderConnUI();
    renderTabs();
  }

  /**
   * 渲染连接区（按钮 + 顶栏指示灯 + 连接标签 + 状态栏）。
   * 顶栏圆点与标签页圆点共用 connDotState（同一会话颜色永远一致）。
   */
  private renderConnUI() {
    const busy = this.isBusy();
    const hasError = !this.connected && this.lastError !== null;

    // 按钮：连接 / 连接中（取消，带转圈）/ 断开
    const btn = this.q<HTMLButtonElement>("#connect-btn");
    btn.textContent = busy ? t("conn.cancel") : this.connected ? t("conn.disconnect") : t("conn.connect");
    btn.classList.toggle("danger", this.connected && !busy);
    btn.classList.toggle("busy", busy);
    btn.title = busy ? t("conn.cancelHint") : "";

    // 顶栏指示灯
    const dot = this.q("#conn-state");
    dot.className = `dot ${connDotState(this.connected, this.phase, hasError)}`;
    dot.title = hasError
      ? t("state.error", { e: this.lastError ?? "" })
      : this.phase === "reconnecting"
        ? t("conn.reconnecting", { n: String(this.reconnectAttempt) })
        : this.phase === "connecting"
          ? t("conn.connecting")
          : this.connected
            ? t("state.connected")
            : t("state.disconnected");

    // 连接标签（连接阶段 / 失败原因 / 连接目标）
    const label = busy
      ? this.phase === "connecting"
        ? t("conn.connecting")
        : t("conn.reconnecting", { n: String(this.reconnectAttempt) })
      : hasError
        ? t("state.error", { e: this.lastError ?? "" })
        : (this.stateLabel ?? "");
    const labelEl = this.q("#conn-label");
    labelEl.textContent = label;
    labelEl.title = label;
    labelEl.classList.toggle("bad", hasError);

    // 状态栏
    const sb = this.q("#sb-state");
    sb.textContent = busy
      ? this.phase === "connecting"
        ? t("conn.connecting")
        : t("conn.reconnecting", { n: String(this.reconnectAttempt) })
      : hasError
        ? t("state.error", { e: this.lastError ?? "" })
        : this.connected
          ? t("state.connectedWith", { label: this.stateLabel ?? "" })
          : t("state.disconnected");
    sb.style.color = hasError ? "var(--err)" : "";
  }

  /** 轻提示：发送区 hint + 状态栏短暂红字 */
  setHint(msg: string, isError = true) {
    const hint = this.q("#send-hint");
    if (this.hintTimer !== null) window.clearTimeout(this.hintTimer);
    hint.textContent = msg;
    hint.style.color = isError ? "var(--err)" : "var(--ok)";
    this.q("#sb-state").style.color = isError ? "var(--err)" : "";
    this.hintTimer = window.setTimeout(() => {
      hint.textContent = "";
      this.q("#sb-state").style.color = "";
    }, 4000);
  }

  // ── 页面构建与切换 ──
  private wirePages(rules0: Partial<RulesSnapshot>) {
    this.terminalPage = new TerminalPage(this.q("#page-terminal"), this.api, (msg) => this.setHint(msg));
    this.logViewPage = new LogViewPage(this.q("#log-view"), {
      autoscroll: this.q<HTMLInputElement>("#autoscroll"),
      getTsMode: () => this.tsModeDd.value,
    });
    this.plotPage = new PlotPage(this.q("#plot-holder"), this.q("#plot-controls"), this.q("#plot-chbar"));
    this.statsPage = new StatsPage(this.q("#page-stats"));
    this.flashPage = new FlashPage(
      this.q("#page-flash"),
      (cfg) => this.connectRttAfterFlash(cfg),
      () => ({
        up_channel: Math.max(0, Number((this.q("#rtt-up") as HTMLInputElement).value) || 0),
        down_channel: Math.max(0, Number((this.q("#rtt-down") as HTMLInputElement).value) || 0),
        rtt_address: (() => {
          const raw = (this.q("#rtt-addr") as HTMLInputElement).value.trim();
          return raw ? (Number(raw) || null) : null;
        })(),
      }),
      this.api,
    );
    // 规则面板：初始规则来自标签快照；变更即推本会话引擎，值级持久化交给轮询
    this.rulesPanel = new RulesPanel(this.el, this.api, rules0, () => {});
    // 协议页：传输复用本会话顶部栏连接（发送走 api.send，响应走 onRaw 原始流）
    this.protocolPage = new ProtocolPage(this.q("#page-protocol"), this.api, () => this.connected);
    // 工具页：纯前端计算器目录，不依赖连接
    this.toolsPage = new ToolsPage(this.q("#page-tools"));

    // 控制条悬停时垂直滚轮 → 左右滚动（窄 tile 下控制条横滚更顺手）
    this.wireControlScrollHijack();

    this.el.querySelectorAll<HTMLButtonElement>("#sidebar button").forEach((btn) => {
      btn.addEventListener("click", () => this.switchPage(btn.dataset.page as PageId));
    });
  }

  /** 控制条悬停劫持：垂直滚轮 → 左右滚动（窄 tile/窄窗口下控制条横滚更顺手） */
  private wireControlScrollHijack() {
    const controls = this.q<HTMLElement>("#log-controls");
    if (!controls) return;
    controls.addEventListener(
      "wheel",
      (e: WheelEvent) => {
        // 仅当控制条确实横向可滚（内容溢出）时劫持，避免干扰其他纵向滚动
        if (controls.scrollWidth <= controls.clientWidth + 1) return;
        if (Math.abs(e.deltaX) > Math.abs(e.deltaY)) return; // 原生横向滚轮不干预
        e.preventDefault();
        controls.scrollLeft += (e.deltaMode === 1 ? e.deltaY * 16 : e.deltaY) + e.deltaX;
      },
      { passive: false },
    );
  }

  switchPage(id: PageId) {
    this.currentPage = id;
    for (const p of PAGES) this.q(`#page-${p}`).classList.toggle("hidden", p !== id);
    this.el.querySelectorAll<HTMLButtonElement>("#sidebar button").forEach((b) =>
      b.classList.toggle("active", b.dataset.page === id),
    );
    if (id === "plot") this.plotPage.onShow(); // 隐藏期间量不到尺寸，显示后按真实容器重建
    if (id === "terminal") this.terminalPage.syncPtySize();
    // 收发页同理：隐藏期间 clientHeight 为 0，贴底算不出目标，scrollTop 又停在旧值 ——
    // 显示后按真实布局重算一次（勾着自动滚动就直接落到最新）。
    if (id === "logview") this.logViewPage.resync();
    if (id === "flash") void this.flashPage.refreshProbes();
    // 查找随当前页走：终端 ↔ 收发的高亮通道不同，切页后必须把词重新投到新通道，
    // 并清掉另一通道的残留高亮（否则切回来会看到两套高亮叠加）。
    if (this.findOpen && this.findQuery) {
      const q = this.findQuery;
      if (id === "terminal" || id === "logview") {
        if (id === "terminal") {
          this.logViewPage.clearFind();
          this.q("#log-view-wrap").classList.remove("has-find");
          this.q("#find-marks").classList.add("hidden");
          this.terminalPage.searchNext(q, false);
        } else {
          this.terminalPage.clearSearch();
          this.logViewPage.setFind(q);
        }
      } else {
        // 离开收发/终端页：两条通道都静音，避免后台页仍挂着高亮
        this.terminalPage.clearSearch();
        this.logViewPage.clearFind();
        this.updateFindCount(0, 0);
      }
    }
    // 强制重新合成一层，清掉 WebView 页面切换后的右缘残影
    requestAnimationFrame(() => {
      const el = this.q<HTMLElement>("#pages");
      el.style.transform = "translateZ(0)";
      requestAnimationFrame(() => (el.style.transform = ""));
    });
  }

  /** 标签页被激活（从后台切到前台）：隐藏期尺寸失真，重建图表 */
  onActivated() {
    if (this.currentPage === "plot" || this.currentPage === "stats") this.plotPage.onShow();
    if (this.currentPage === "terminal") this.terminalPage.syncPtySize();
    // 收发页在隐藏期同样量不到尺寸：切回来必须重新贴底（勾着自动滚动）或还原阅读位置
    if (this.currentPage === "logview") this.logViewPage.resync();
  }

  // ── 日志控制条 ──
  private wireLogBar() {
    this.q("#idle-timeout").addEventListener("change", () => this.applyLogOptions());
    this.q<HTMLInputElement>("#hex-display").addEventListener("change", (e) => {
      const on = (e.target as HTMLInputElement).checked;
      this.logViewPage.setHexDisplay(on);
      this.applyHexSplitLock(on);
    });

    this.q("#clear-log").addEventListener("click", () => {
      this.logViewPage.clear();
      void this.api.clearLog();
    });

    this.q("#save-history-btn").addEventListener("click", () => void this.saveHistory());

    this.q("#quick-filter").addEventListener("input", (e) => {
      const v = (e.target as HTMLInputElement).value;
      if (this.quickFilterTimer !== null) window.clearTimeout(this.quickFilterTimer);
      this.quickFilterTimer = window.setTimeout(() => this.logViewPage.setQuickFilter(v), 150);
    });

    this.q("#toggle-multistr").addEventListener("click", () => this.q("#multistr-panel").classList.toggle("hidden"));
    this.q("#ms-close").addEventListener("click", () => this.q("#multistr-panel").classList.add("hidden"));

    // ── 查找栏交互 ──
    const findInput = this.q<HTMLInputElement>("#find-input");
    findInput.addEventListener("input", () => this.applyFind(true));
    findInput.addEventListener("keydown", (e) => {
      // 查找栏内的按键不得穿透到全局快捷键（Ctrl+F/Ctrl+W 等）
      e.stopPropagation();
      if (e.key === "Enter") {
        e.preventDefault();
        this.findStep(e.shiftKey ? -1 : 1);
      } else if (e.key === "Escape") {
        e.preventDefault();
        this.closeFind();
        this.q<HTMLElement>("#log-view").focus?.();
      }
    });
    this.q("#find-next").addEventListener("click", () => this.findStep(1));
    this.q("#find-prev").addEventListener("click", () => this.findStep(-1));
    this.q("#find-close").addEventListener("click", () => this.closeFind());

    // 终端页的计数由 xterm addon 事件回传（resultIndex 0 基，-1 = 超阈值/无命中）
    this.terminalPage.onSearchResults((r) => {
      if (!this.findOpen || this.currentPage !== "terminal") return;
      this.updateFindCount(r.resultIndex, r.resultCount);
    });

    // 收发页命中变化 → 刷新计数与分布刻度
    this.logViewPage.bindFindUi(() => this.refreshFindUi());
  }

  // ════════ 查找（Ctrl+F）：收发页高亮定位 + 终端页 xterm 检索 ════════
  // 收发页：LogViewPage 全量扫描给出命中行集合（不过滤行），本类负责查找栏 UI、
  // 计数文案与右侧分布刻度。终端页：xterm SearchAddon 自带高亮与 overview ruler，
  // 本类只转发检索词与渲染计数。两种情况对外都是同一套快捷键与同一条查找栏。

  /** 打开收发页查找栏并聚焦。终端页不调用（其查找条常驻，见 TerminalPage）。 */
  openFind() {
    if (this.currentPage === "terminal") return; // 终端页 Ctrl+F 直通远端，不开任何 UI
    this.findOpen = true;
    this.q("#find-bar").classList.remove("hidden");
    const input = this.q<HTMLInputElement>("#find-input");
    if (input.value !== this.findQuery) input.value = this.findQuery;
    input.focus();
    input.select();
    this.applyFind(true);
  }

  closeFind() {
    this.findOpen = false;
    this.q("#find-bar").classList.add("hidden");
    this.findQuery = "";
    const input = this.q<HTMLInputElement>("#find-input");
    input.value = "";
    // clearFind() 会回调 refreshFindUi()，而后者在 findOpen=false 时直接返回，
    // 因此这里必须**自己**把刻度轨与类清干净，不能依赖那次回调。
    this.logViewPage.clearFind();
    this.q("#log-view-wrap").classList.remove("has-find");
    const rail = this.q<HTMLElement>("#find-marks");
    rail.classList.add("hidden");
    rail.replaceChildren();
    this.updateFindCount(0, 0);
  }

  /** 执行收发页查找：把检索词交给 LogViewPage 全量重扫 */
  private applyFind(_reset: boolean) {
    const v = this.q<HTMLInputElement>("#find-input").value;
    this.findQuery = v;
    if (!v.trim()) {
      this.logViewPage.clearFind();
      this.q("#log-view-wrap").classList.remove("has-find");
      this.q("#find-marks").classList.add("hidden");
      this.updateFindCount(0, 0);
      return;
    }
    // 收发页：全量重扫 → 命中行集合 → 行高亮 + 分布刻度
    this.logViewPage.setFind(v);
    this.q("#log-view-wrap").classList.toggle("has-find", this.currentPage === "logview");
  }

  /** 在当前页的命中之间跳转（Enter / Shift+Enter / 上下按钮） */
  findStep(dir: 1 | -1) {
    if (this.currentPage === "terminal") {
      if (!this.findQuery) return;
      if (dir > 0) this.terminalPage.searchNext(this.findQuery);
      else this.terminalPage.searchPrev(this.findQuery);
      return;
    }
    this.logViewPage.findStep(dir);
  }

  private updateFindCount(i: number, n: number) {
    const el = this.q("#find-count");
    el.textContent = n > 0 ? t("find.count", { i: i + 1, n }) : t("find.none");
    el.classList.toggle("empty", n === 0);
  }

  /**
   * 刷新查找栏周边（计数 + 分布刻度）。由 LogViewPage 在命中变化时回调。
   * 分布刻度按「命中行号 / 总行数」归一到轨道高度，因此刻度密度直接反映命中疏密：
   * 刻度挤在顶部 = 命中集中在日志前段；均匀铺满 = 全程散布。
   */
  refreshFindUi() {
    if (!this.findOpen) return;
    if (this.currentPage === "terminal") return; // 终端计数由 onSearchResults 事件驱动
    const total = this.logViewPage.lineCount;
    const hits = this.logViewPage.findMatches;
    this.updateFindCount(this.logViewPage.findCurrent, hits.length);
    const rail = this.q<HTMLElement>("#find-marks");
    const wrap = this.q<HTMLElement>("#log-view-wrap");
    const show = hits.length > 0 && total > 0;
    wrap.classList.toggle("has-find", show);
    rail.classList.toggle("hidden", !show);
    if (!show) {
      rail.replaceChildren();
      return;
    }
    const h = rail.clientHeight || 1;
    const curIdx =
      this.logViewPage.findCurrent >= 0 && this.logViewPage.findCurrent < hits.length
        ? this.logViewPage.findCurrent
        : hits.length
          ? 0
          : -1;
    const curRow = curIdx >= 0 ? hits[curIdx] : -1;
    this.updateFindCount(curIdx, hits.length);
    rail.replaceChildren(
      ...hits.map((rowIdx) => {
        const i = document.createElement("i");
        i.style.top = `${(rowIdx / total) * h}px`;
        if (rowIdx === curRow) i.className = "cur";
        return i;
      }),
    );
  }

  applyLogOptions() {
    void this.api
      .setLogOptions({
        idle_timeout_ms: Number((this.q("#idle-timeout") as HTMLInputElement).value) || 10,
        timestamp_mode: this.tsModeDd.value,
        encoding: this.encodingDd.value,
        split_mode: this.splitModeDd.value,
      })
      .catch(() => {});
  }

  /** 分包超时(ms) 仅在「超时分包」时显示；「换行分包」时隐藏 */
  private syncIdleTimeout() {
    this.q<HTMLElement>("#idle-timeout-ctl").classList.toggle(
      "hidden",
      this.splitModeDd.value !== "timeout",
    );
  }

  /**
   * HEX 显示下只允许「超时分包」：换行分包会把行尾的换行符(CRLF 或 LF)当分隔符吞掉，
   * HEX 视图里就永远看不到这些字节。故开启 HEX → 记住当前分包方式并强制切到超时分包；
   * 关闭 HEX → 恢复之前的分包方式（若有）。HEX 开启期间锁死分包下拉，防手动再选回换行分包。
   */
  private applyHexSplitLock(on: boolean) {
    const dd = this.splitModeDd;
    if (on) {
      if (this.hexPreSplit === null) this.hexPreSplit = dd.value;
      if (dd.value !== "timeout") {
        dd.setValue("timeout");
        this.applyLogOptions();
        this.syncIdleTimeout();
      }
    } else if (this.hexPreSplit !== null) {
      if (dd.value !== this.hexPreSplit) {
        dd.setValue(this.hexPreSplit);
        this.applyLogOptions();
        this.syncIdleTimeout();
      }
      this.hexPreSplit = null;
    }
    // 锁死/解锁分包下拉（非 editable 时控件面是 <button>）
    const face = this.splitModeDd.el.querySelector("button");
    if (face) face.disabled = on;
  }

  // ── 侧栏面板拖宽（按 会话+面板 记忆）──
  private wirePanels() {
    this.makePanelResizable(this.q("#multistr-panel"));
    this.makePanelResizable(this.q("#rules-panel"));
  }

  private makePanelResizable(panel: HTMLElement) {
    const h = document.createElement("div");
    h.className = "panel-resizer";
    h.title = t("panel.resize");
    panel.prepend(h);
    const saved = Number(localStorage.getItem(`maxcom.panelw.${this.id}.${panel.id}`));
    if (saved >= 220) panel.style.width = `${Math.min(760, saved)}px`;
    h.addEventListener("pointerdown", (e) => {
      e.preventDefault();
      h.setPointerCapture(e.pointerId);
      const startX = e.clientX;
      const startW = panel.getBoundingClientRect().width;
      const move = (ev: PointerEvent) => {
        const w = Math.round(startW + (startX - ev.clientX));
        panel.style.width = `${Math.min(760, Math.max(220, w))}px`;
      };
      const up = () => {
        localStorage.setItem(`maxcom.panelw.${this.id}.${panel.id}`, String(parseInt(panel.style.width)));
        h.removeEventListener("pointermove", move);
        h.removeEventListener("pointerup", up);
      };
      h.addEventListener("pointermove", move);
      h.addEventListener("pointerup", up);
    });
  }

  // ── 发送区 ──
  private wireSendArea() {
    const sendInput = this.q<HTMLTextAreaElement>("#send-input");
    this.q("#send-btn").addEventListener("click", () => void this.doSend());

    this.newlineDd = createDropdown({
      items: [
        { value: "none", label: t("send.newline.none") },
        { value: "\\n", label: "\\n" },
        { value: "\\r", label: "\\r" },
        { value: "\\r\\n", label: "\\r\\n" },
      ],
      value: "none",
    });
    this.q("#send-newline-dd").replaceWith(this.newlineDd.el);

    this.sendModeDd = createDropdown({
      items: [
        { value: "text", label: t("send.mode.text") },
        { value: "hex", label: t("send.mode.hex") },
      ],
      value: "text",
    });
    this.q("#send-mode-dd").replaceWith(this.sendModeDd.el);

    // Ctrl+Enter 发送；↑↓ 历史（光标在首行末/尾行首时接管）
    sendInput.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
        e.preventDefault();
        void this.doSend();
        return;
      }
      if (!HISTORY.length) return;
      // 单行内容时 ↑↓ 直接翻历史；多行编辑退回边界规则
      const singleLine = !sendInput.value.includes("\n");
      const col0 = sendInput.selectionStart === 0 && sendInput.selectionEnd === 0;
      const colEnd =
        sendInput.selectionStart === sendInput.value.length && sendInput.selectionEnd === sendInput.value.length;
      if (e.key === "ArrowUp" && (singleLine || col0)) {
        e.preventDefault();
        this.historyIdx = Math.min(this.historyIdx + 1, HISTORY.length - 1);
        sendInput.value = HISTORY[this.historyIdx];
        sendInput.selectionStart = sendInput.selectionEnd = sendInput.value.length;
      } else if (e.key === "ArrowDown" && (singleLine || colEnd)) {
        e.preventDefault();
        this.historyIdx = Math.max(this.historyIdx - 1, -1);
        sendInput.value = this.historyIdx >= 0 ? HISTORY[this.historyIdx] : "";
        sendInput.selectionStart = sendInput.selectionEnd = sendInput.value.length;
      }
    });

    // 定时发送：开关切换与间隔值变更都即时生效（改完即重启，无需再开关一次）
    this.q("#timer-send").addEventListener("change", () => this.applyTimer());
    this.q("#timer-ms").addEventListener("change", () => this.applyTimer());

    // 本地回显：开/关决定日志里有没有发送行，也就决定方向标记有没有意义（见 syncDirMark）
    this.q("#local-echo").addEventListener("change", () => this.syncDirMark());

    // 直通：点击收发区后键盘直接发送到设备（类似终端/SSCOM）
    const direct = this.q<HTMLInputElement>("#direct-input");
    const logView = this.q<HTMLElement>("#log-view");
    logView.tabIndex = 0; // 可聚焦，点击后才能接收键盘
    const sendRaw = (text: string) =>
      void this.api
        .send({ text, newline: "none", echo: this.localEchoOn() })
        .catch((e) => {
          this.q("#send-hint").textContent = t("log.send.error", { e });
        });
    const handleDirectKey = (e: KeyboardEvent) => {
      if (!direct.checked) return; // 直通关闭：完全放行，保留浏览器默认行为；常驻挂载不依赖 change 事件
      if (e.ctrlKey || e.metaKey || e.altKey) return; // 保留浏览器快捷键(复制/全选等)
      if (e.key === "Enter") {
        e.preventDefault();
        sendRaw(this.realNewline() || String.fromCharCode(13, 10));
      } else if (e.key === "Backspace") {
        e.preventDefault();
        sendRaw("\x7f");
      } else if (e.key === "Tab") {
        e.preventDefault();
        sendRaw("\t");
      } else if (e.key.length === 1) {
        e.preventDefault();
        sendRaw(e.key);
      }
      // 其余键(方向键/PgUp等)放行，让收发区正常滚动
    };
    // keydown 常驻挂载：直通关闭时 handleDirectKey 内放行；即使快照恢复勾选态、未触发 change 事件监听也在。
    logView.addEventListener("keydown", handleDirectKey);
    // 直通时点击收发区聚焦，方便直接打字
    logView.addEventListener("mousedown", () => {
      if (direct.checked) logView.focus();
    });

    // 文件发送：读原始字节 → HEX 分块，令牌桶按线速放行（每字节约 10bit @8N1）
    this.q("#file-btn").addEventListener("click", () => this.q("#file-input").click());
    this.q("#file-input").addEventListener("change", async (e) => {
      const input = e.target as HTMLInputElement;
      const file = input.files?.[0];
      if (!file) return;
      const fileBtn = this.q<HTMLButtonElement>("#file-btn");
      const bytes = new Uint8Array(await file.arrayBuffer());
      const CHUNK = 512;
      const baud = Math.max(1, Number(this.baudDd.value) || 115200);
      const t0 = performance.now();
      let sentBytes = 0;
      const totalChunks = Math.ceil(bytes.length / CHUNK);
      fileBtn.disabled = true;
      try {
        for (let i = 0; i < totalChunks; i++) {
          const chunk = bytes.subarray(i * CHUNK, (i + 1) * CHUNK);
          const hex = [...chunk].map((b) => b.toString(16).padStart(2, "0")).join("");
          await this.api.send({ hex, newline: "none" });
          sentBytes += chunk.length;
          fileBtn.textContent = t("log.file.progress", { pct: Math.min(99, Math.round((sentBytes / bytes.length) * 100)) });
          const dueMs = ((sentBytes * 10) / baud) * 1000;
          const wait = dueMs - (performance.now() - t0);
          if (wait > 0) await new Promise((r) => setTimeout(r, Math.ceil(wait)));
        }
        const hint = this.q("#send-hint");
        hint.textContent = t("log.file.done", { name: file.name, size: bytes.length });
        setTimeout(() => (hint.textContent = ""), 3000);
      } catch (err) {
        this.setHint(t("log.file.error", { e: err }));
      } finally {
        fileBtn.textContent = t("log.file");
        fileBtn.disabled = false;
        input.value = "";
      }
    });

    // 接收捕获（二进制 + 日志两个独立功能）
    this.q("#capture-bin-btn").addEventListener("click", () => void this.toggleBinaryCapture());
    this.q("#capture-log-btn").addEventListener("click", () => this.toggleLogCapture());
  }

  /** 定时发送：按当前开关/间隔启动、停止或重启。开关切换与间隔值变更都会调用，
      间隔值改完立即生效（重启间隔），无需再开关一次。 */
  private applyTimer() {
    const input = this.q<HTMLInputElement>("#timer-ms");
    const raw = Number(input.value);
    const ms = Math.max(10, raw || 1000);
    if (String(ms) !== input.value) input.value = String(ms); // 归一化显示（min 10）
    if (this.timerHandle !== null) {
      window.clearInterval(this.timerHandle);
      this.timerHandle = null;
    }
    if (this.q<HTMLInputElement>("#timer-send").checked) {
      this.timerHandle = window.setInterval(() => void this.doSend(), ms);
    }
  }

  private async doSend(textOverride?: string) {
    const sendInput = this.q<HTMLTextAreaElement>("#send-input");
    const content = textOverride ?? sendInput.value;
    if (!content) return;
    const payload =
      this.sendModeDd.value === "hex"
        ? { hex: content.trim(), newline: this.realNewline(), echo: this.localEchoOn() }
        : { text: content, newline: this.realNewline(), echo: this.localEchoOn() };
    try {
      await this.api.send(payload);
      if (!textOverride) {
        pushHistory(content);
        this.historyIdx = -1;
      }
    } catch (e) {
      const hint = this.q("#send-hint");
      hint.textContent = t("log.send.error", { e });
      setTimeout(() => (hint.textContent = ""), 3000);
    }
  }

  /** 收发模式的本地回显开关（终端/发文件/Modbus 另有路径，不受此开关影响） */
  private localEchoOn(): boolean {
    return this.q<HTMLInputElement>("#local-echo").checked;
  }

  /**
   * 同步收发区「时间戳后方向标记」的可见性。
   *
   * 可见性 = 设置页开关 ∧ 本标签页「本地回显」。为什么必须叠加回显：日志里出现发送行
   * 只会是因为本地回显（引擎把发送字节投进同一条日志管线，见 LogEntryDto.dir）；回显关闭时
   * 全部行都是接收，标一列 ← 只是噪声。所以这个设置页开关管的是「要不要用标记」，
   * 而回显是「有没有必要用」。
   *
   * 两个输入源都会变（全局设置广播 + 本标签页复选框），故收敛到一个方法，避免两处各写一份判断。
   */
  syncDirMark() {
    const on = (currentSettings.logDirMark ?? true) && this.localEchoOn();
    this.logViewPage.setDirMark(on);
  }

  private realNewline(): string {
    return this.newlineDd.value.split("\\r").join(String.fromCharCode(13)).split("\\n").join(String.fromCharCode(10));
  }
  private captureBaseName(device: string): string {
    return this.customName || PORT_NAMES.get(device) || shortPortName(device) || device;
  }

  /** 捕获文件名里的设备标识：按当前实际连接类型取，而非串口下拉的残留值。
   *  - 已连接：用引擎返回的连接标签（RTT→"RTT 芯片#通道"、TCP→"host:port"、串口→"COMx @ baud"），
   *    截掉 @ 之后的波特率段，保留类型/设备主体；
   *  - 未连接：回退按当前连接类型下拉构造（串口→短口名、RTT→探针+芯片、USB→VID:PID、网络→host:port）。 */
  private captureDeviceToken(): string {
    const kind = this.connKind;
    if (this.connected && this.stateLabel) {
      // "COM14 @ 115200" → COM14；"RTT nRF52840#0" 原样；"TCP host:port" 原样
      return this.stateLabel.split(" @ ")[0].trim();
    }
    if (kind === "serial") {
      const dev = this.portDd.value;
      return shortPortName(dev) || dev || "serial";
    }
    if (kind === "rtt") {
      const probe = this.probeDd.value.trim();
      const chip = this.chipDd.value.trim();
      const probeShort = probe ? probe.split(":").slice(0, 2).join(":") : ""; // VID:PID（截掉 serial，避免文件名过长）
      return ["RTT", chip || "auto", probeShort].filter(Boolean).join("_") || "RTT";
    }
    if (kind === "winusb" || kind === "hid") {
      const key = (kind === "winusb" ? this.usbDeviceDd.value : this.hidDeviceDd.value).trim();
      return key ? `${kind.toUpperCase()}_${key.split(":").slice(0, 2).join(":")}` : kind.toUpperCase();
    }
    const host = this.tcpHostDd.value.trim();
    const port = this.q<HTMLInputElement>("#tcp-port").value.trim();
    const tag = kind === "ssh" ? "SSH" : kind === "telnet" ? "Telnet" : kind === "udp_client" ? "UDP" : "TCP";
    return host ? `${tag}_${host}${port ? `_${port}` : ""}` : tag;
  }

  private async toggleBinaryCapture() {
    const btn = this.q("#capture-bin-btn");
    const [capturing] = await this.api.captureState();
    if (!capturing) {
      await this.api.startCapture();
      btn.textContent = t("log.captureBin.stop");
      btn.classList.add("recording");
      return;
    }
    // 停止并保存：默认文件名 = 连接标识 + 开始时间(到ms)，防止重名
    const startMs = Date.now();
    const stem = captureStem(this.captureBaseName(""), this.captureDeviceToken(), startMs);
    const defaultName = `${stem}.bin`;
    const path = await pickSavePath(defaultName);
    if (path) {
      const n = await this.api.saveCapture(path as string);
      this.setHint(t("log.captureBin.savedPath", { size: n, path }), false);
    } else if (IS_TAURI) {
      await this.api.cancelCapture();
      this.setHint(t("log.captureBin.cancelled"), false);
    } else {
      // 浏览器演示模式：mock 直接触发下载
      const n = await this.api.saveCapture(defaultName);
      this.setHint(t("log.captureBin.saved", { size: n }), false);
    }
    btn.textContent = t("log.captureBin");
    btn.classList.remove("recording");
  }

  /** 保存当前收发窗口的历史快照：直接导出 LogViewPage 已渲染语义的内容。 */
  private async saveHistory() {
    const content = this.logViewPage.historyText();
    if (!content) {
      this.setHint(t("log.saveHistory.empty"), false);
      return;
    }

    const stem = captureStem(this.captureBaseName(""), this.captureDeviceToken(), Date.now());
    const defaultName = `${stem}_history.log`;
    const path = await pickSavePath(defaultName);
    if (path) {
      const n = await saveTextFile(path, content);
      this.setHint(t("log.saveHistory.savedPath", { size: n, path }), false);
    } else if (IS_TAURI) {
      this.setHint(t("log.saveHistory.cancelled"), false);
    } else {
      downloadTextFile(defaultName, content);
      this.setHint(t("log.saveHistory.saved", { size: content.length }), false);
    }
  }

  /** 日志捕获切换：进行中累计文本行，停止后保存为可读文本 */
  private toggleLogCapture() {
    const btn = this.q("#capture-log-btn");
    if (!this.logCapture) {
      const fmt = resolveLogFmt(currentSettings.captureLogFormat, this.tsModeDd.value);
      this.logCapture = new LogCapture(fmt);
      btn.textContent = t("log.captureLog.stop");
      btn.classList.add("recording");
      this.updateLogCaptureBadge();
      return;
    }
    const content = this.logCapture.content();
    const startMs = this.logCapture.startMs;
    const stem = captureStem(this.captureBaseName(""), this.captureDeviceToken(), startMs);
    this.logCapture = null;
    btn.textContent = t("log.captureLog");
    btn.classList.remove("recording");
    void this.saveLogCapture(`${stem}.log`, content);
  }

  private async saveLogCapture(defaultName: string, content: string) {
    const path = await pickSavePath(defaultName);
    if (path) {
      const n = await saveTextFile(path, content);
      this.setHint(t("log.captureLog.savedPath", { size: n, path }), false);
    } else if (IS_TAURI) {
      this.setHint(t("log.captureLog.cancelled"), false);
    } else {
      downloadTextFile(defaultName, content);
      this.setHint(t("log.captureLog.saved", { size: content.length }), false);
    }
  }

  /** 每批 entries 进入时喂给日志捕获累计器 */
  feedLogCapture(batch: EntriesBatch) {
    const lc = this.logCapture;
    if (!lc) return;
    // 跟随当前 HEX 显示模式：HEX 下捕获原始字节十六进制（raw_hex），否则解码文本
    lc.hex = this.logViewPage.hexView;
    lc.feed(batch);
    this.updateLogCaptureBadge();
  }

  /** 二进制捕获徽标（轮询刷新活动标签） */
  updateCaptureBadge(size: number) {
    const btn = this.q("#capture-bin-btn");
    if (btn.classList.contains("recording")) {
      btn.textContent = t("log.captureBin.stopsize", { size: (size / 1024).toFixed(1) });
    }
  }

  /** 日志捕获徽标（行数） */
  updateLogCaptureBadge() {
    const btn = this.q("#capture-log-btn");
    if (btn.classList.contains("recording") && this.logCapture) {
      btn.textContent = t("log.captureLog.stopsize", { size: this.logCapture.count });
    }
  }

  // ── 多字符串面板 ──
  private wireMultistr() {
    this.renderMsRows();

    this.q("#ms-add").addEventListener("click", () => {
      this.msRows.push({ enabled: true, content: "", hex: false, delayMs: 1000 });
      this.persistMs();
      this.renderMsRows();
    });
    this.q("#ms-clear").addEventListener("click", () => {
      this.msRows.length = 0;
      this.persistMs();
      this.renderMsRows();
    });
    this.q("#ms-loop").addEventListener("change", (e) => {
      const on = (e.target as HTMLInputElement).checked;
      if (this.msLoopTimer !== null) {
        window.clearTimeout(this.msLoopTimer);
        this.msLoopTimer = null;
      }
      if (on) {
        const loopOnce = async () => {
          for (const row of this.msRows.filter((r) => r.enabled && r.content)) {
            if (!this.q<HTMLInputElement>("#ms-loop").checked) return;
            await this.sendMsRow(row);
            this.q("#ms-status").textContent = t("multistr.sent", { content: row.content.slice(0, 24) });
            await new Promise((r) => setTimeout(r, Math.max(10, row.delayMs)));
          }
          if (this.q<HTMLInputElement>("#ms-loop").checked) this.msLoopTimer = window.setTimeout(loopOnce, 50);
        };
        void loopOnce();
      } else {
        this.q("#ms-status").textContent = "";
      }
    });
  }

  /** 多字符串行变更 → 随标签快照持久化（轮询比对落盘） */
  private persistMs() {
    markSnapDirty();
  }

  private renderMsRows() {
    const holder = this.q("#ms-rows");
    holder.replaceChildren(
      ...this.msRows.map((row, idx) => {
        const div = document.createElement("div");
        div.className = "ms-row";
        const chk = document.createElement("input");
        chk.type = "checkbox";
        chk.checked = row.enabled;
        chk.addEventListener("change", () => {
          row.enabled = chk.checked;
          this.persistMs();
        });
        const input = document.createElement("input");
        input.className = "ms-content";
        input.value = row.content;
        input.placeholder = row.hex ? t("multistr.hex.placeholder") : t("multistr.text.placeholder");
        input.addEventListener("change", () => {
          row.content = input.value;
          this.persistMs();
        });
        const typeBtn = document.createElement("button");
        typeBtn.className = "ms-type";
        typeBtn.textContent = row.hex ? "HEX" : "TXT";
        typeBtn.addEventListener("click", () => {
          row.hex = !row.hex;
          this.persistMs();
          this.renderMsRows();
        });
        const delay = document.createElement("input");
        delay.type = "number";
        delay.className = "ms-delay";
        delay.value = String(row.delayMs);
        delay.min = "10";
        delay.title = t("multistr.delay.title");
        delay.addEventListener("change", () => {
          row.delayMs = Number(delay.value) || 0;
          this.persistMs();
        });
        const sendOne = document.createElement("button");
        sendOne.textContent = t("multistr.send");
        sendOne.addEventListener("click", () => void this.sendMsRow(row));
        const del = document.createElement("button");
        del.textContent = "✕";
        del.title = t("common.deleteRow");
        del.addEventListener("click", () => {
          this.msRows.splice(idx, 1);
          this.persistMs();
          this.renderMsRows();
        });
        div.append(chk, input, typeBtn, delay, sendOne, del);
        return div;
      }),
    );
  }

  private async sendMsRow(row: MsRow) {
    if (row.hex) {
      await this.api.send({ hex: row.content, newline: "none", echo: this.localEchoOn() });
    } else {
      await this.api.send({ text: row.content, newline: this.realNewline(), echo: this.localEchoOn() });
    }
  }

  // ── 绘图页配置 ──
  private wirePlotControls() {
    this.plotFmtDd = createDropdown({
      items: [
        { value: "ascii_delimited", label: t("plot.fmt.ascii") },
        { value: "simple_binary", label: t("plot.fmt.binary") },
        { value: "custom_frame", label: t("plot.fmt.frame") },
      ],
      value: "ascii_delimited",
      onChange: () => this.applyPlotFmtControls(),
    });
    this.q("#plot-fmt-dd").replaceWith(this.plotFmtDd.el);

    const mkin = (id: string, items: string[], initial: string, onChange?: (v: string) => void): DropdownHandle => {
      const dd = createDropdown({ items: items.map((v) => ({ value: v, label: v })), value: initial, onChange });
      this.q(`#${id}-dd`).replaceWith(dd.el);
      return dd;
    };
    this.plotDtypeDd = mkin(
      "plot-dtype",
      ["uint8", "int8", "uint16", "int16", "uint32", "int32", "float32", "float64"],
      "int16",
    );
    this.plotEndianDd = createDropdown({
      items: [
        { value: "little", label: t("plot.endian.little") },
        { value: "big", label: t("plot.endian.big") },
      ],
      value: "little",
    });
    this.q("#plot-endian-dd").replaceWith(this.plotEndianDd.el);

    this.plotASplitDd = createDropdown({
      items: [
        { value: "channel", label: t("plot.asplit.channel") },
        { value: "package", label: t("plot.asplit.package") },
      ],
      value: "channel",
    });
    this.q("#plot-asplit-dd").replaceWith(this.plotASplitDd.el);

    this.plotFrameLenDd = createDropdown({
      items: [
        { value: "fixed", label: t("plot.frameLen.fixed") },
        { value: "payload", label: t("plot.frameLen.payload") },
      ],
      value: "fixed",
      onChange: () => {
        this.q("#plot-framelen-fixed").classList.toggle("hidden", this.plotFrameLenDd.value !== "fixed");
      },
    });
    this.q("#plot-framelen-dd").replaceWith(this.plotFrameLenDd.el);
    this.applyPlotFmtControls();

    this.plotViewDd = createDropdown({
      items: [
        { value: "waveform", label: t("plot.view.waveform") },
        { value: "bars", label: t("plot.view.bars") },
        { value: "both", label: t("plot.view.both") },
      ],
      value: "waveform",
      onChange: (v) => this.plotPage.setViewMode(v as ViewMode),
    });
    this.q("#plot-view-dd").replaceWith(this.plotViewDd.el);

    this.plotLayoutDd = createDropdown({
      items: [
        { value: "subplots", label: t("plot.layout.subplots") },
        { value: "overlay", label: t("plot.layout.overlay") },
      ],
      value: "subplots",
      onChange: (v) => this.plotPage.setLayout(v as PlotLayout),
    });
    this.q("#plot-layout-dd").replaceWith(this.plotLayoutDd.el);

    this.plotYRangeDd = createDropdown({
      items: [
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
      ],
      value: "auto",
      onChange: (v) => this.applyYRangeSelection(v),
    });
    this.q("#plot-yrange-dd").replaceWith(this.plotYRangeDd.el);

    this.q("#plot-ymin").addEventListener("change", () => this.applyCustomYRange());
    this.q("#plot-ymax").addEventListener("change", () => this.applyCustomYRange());

    this.q("#plot-buffer").addEventListener("change", (e) => {
      const cap = Number((e.target as HTMLInputElement).value) || 10000;
      void this.api.setPlotBuffer(cap);
    });

    this.q("#plot-apply").addEventListener("click", () => {
      void this.api.setPlotFormat(this.buildPlotFormat());
    });
  }

  private applyPlotFmtControls() {
    const fmt = this.plotFmtDd.value;
    const binLike = fmt === "simple_binary" || fmt === "custom_frame";
    this.q("#plot-ch-ctl").classList.toggle("hidden", !binLike);
    this.q("#plot-ascii-ctl").classList.toggle("hidden", fmt !== "ascii_delimited");
    this.q("#plot-custom-ctl").classList.toggle("hidden", fmt !== "custom_frame");
  }

  private applyYRangeSelection(v: string) {
    const customCtl = this.q("#plot-ycustom-ctl");
    if (v === "custom") {
      customCtl.classList.remove("hidden");
      this.applyCustomYRange();
    } else {
      customCtl.classList.add("hidden");
      if (Y_PRESETS[v] !== undefined) this.plotPage.setYRange(v);
    }
  }

  private applyCustomYRange() {
    const lo = Number((this.q("#plot-ymin") as HTMLInputElement).value);
    const hi = Number((this.q("#plot-ymax") as HTMLInputElement).value);
    if (Number.isFinite(lo) && Number.isFinite(hi)) this.plotPage.setYRangeCustom(lo, hi);
  }

  /** 从绘图控件读取当前格式配置（应用按钮 / 连接时自动下发共用） */
  buildPlotFormat(): DataFormat {
    const channels = Math.max(1, Number((this.q("#plot-channels") as HTMLInputElement).value) || 1);
    if (this.plotFmtDd.value === "simple_binary") {
      return {
        type: "simple_binary",
        channel_count: channels,
        dtype: this.plotDtypeDd.value as DType,
        byte_order: this.plotEndianDd.value as "little" | "big",
      };
    }
    if (this.plotFmtDd.value === "custom_frame") {
      return {
        type: "custom_frame",
        frame_header: (this.q("#plot-frame-header") as HTMLInputElement).value.trim(),
        frame_length:
          this.plotFrameLenDd.value === "fixed"
            ? Math.max(1, Number((this.q("#plot-frame-size") as HTMLInputElement).value) || 1)
            : null,
        dtype: this.plotDtypeDd.value as DType,
        byte_order: this.plotEndianDd.value as "little" | "big",
        checksum: (this.q("#plot-checksum") as HTMLInputElement).checked ? "checksum" : "none",
        channel_count: channels,
      };
    }
    // ASCII：channel_count 传 0 → 引擎按首行数据自动探测列数
    return {
      type: "ascii_delimited",
      delimiter: (this.q("#plot-delimiter") as HTMLInputElement).value || ",",
      split: this.plotASplitDd.value as "channel" | "package",
      channel_count: 0,
    };
  }

  // ════════ 快照：随标签持久化 / 复制标签页共用 ════════
  snapshot(): Record<string, string> {
    const r: Record<string, string> = {};
    r["conn.kind"] = this.connKind;
    r["conn.port"] = this.portDd.value;
    r["conn.baud"] = this.baudDd.value;
    r["conn.parity"] = this.parityDd.value;
    r["conn.databits"] = this.databitsDd.value;
    r["conn.stopbits"] = this.stopbitsDd.value;
    r["conn.flowctl"] = this.flowctlDd.value;
    r["conn.tcphost"] = this.tcpHostDd.value;
    r["conn.tcpport"] = (this.q("#tcp-port") as HTMLInputElement).value;
    r["conn.sshuser"] = (this.q("#ssh-user") as HTMLInputElement).value;
    r["conn.sshpass"] = (this.q("#ssh-pass") as HTMLInputElement).value;
    r["conn.probe"] = this.probeDd.value;
    r["conn.chip"] = this.chipDd.value;
    r["conn.rttup"] = (this.q("#rtt-up") as HTMLInputElement).value;
    r["conn.rttdown"] = (this.q("#rtt-down") as HTMLInputElement).value;
    r["conn.rttaddr"] = (this.q("#rtt-addr") as HTMLInputElement).value;
    r["conn.usbdev"] = this.usbDeviceDd.value;
    r["conn.usbiface"] = this.usbIfaceDd.value;
    r["conn.hiddev"] = this.hidDeviceDd.value;
    r["conn.hidreportid"] = (this.q("#hid-report-id") as HTMLInputElement).value;
    r["conn.hidstrip"] = this.q<HTMLInputElement>("#hid-strip").checked ? "1" : "";
    r["conn.autoreconn"] = this.q<HTMLInputElement>("#auto-reconnect").checked ? "1" : "";
    r["conn.dtr"] = this.dtrOn ? "1" : "";
    r["conn.rts"] = this.rtsOn ? "1" : "";
    r["tsmode"] = this.tsModeDd.value;
    r["encoding"] = this.encodingDd.value;
    r["splitmode"] = this.splitModeDd.value;
    r["localecho"] = this.q<HTMLInputElement>("#local-echo").checked ? "1" : "";
    r["idletimeout"] = (this.q("#idle-timeout") as HTMLInputElement).value;
    r["hexdisp"] = this.q<HTMLInputElement>("#hex-display").checked ? "1" : "";
    r["autoscroll"] = this.q<HTMLInputElement>("#autoscroll").checked ? "1" : "";
    r["quickfilter"] = (this.q("#quick-filter") as HTMLInputElement).value;
    r["sendmode"] = this.sendModeDd.value;
    r["newline"] = this.newlineDd.value;
    r["timerms"] = (this.q("#timer-ms") as HTMLInputElement).value;
    r["timeron"] = this.q<HTMLInputElement>("#timer-send").checked ? "1" : "";
    r["direct"] = this.q<HTMLInputElement>("#direct-input").checked ? "1" : "";
    r["plot.fmt"] = this.plotFmtDd.value;
    r["plot.channels"] = (this.q("#plot-channels") as HTMLInputElement).value;
    r["plot.dtype"] = this.plotDtypeDd.value;
    r["plot.endian"] = this.plotEndianDd.value;
    r["plot.delimiter"] = (this.q("#plot-delimiter") as HTMLInputElement).value;
    r["plot.asplit"] = this.plotASplitDd.value;
    r["plot.frameheader"] = (this.q("#plot-frame-header") as HTMLInputElement).value;
    r["plot.framelenmode"] = this.plotFrameLenDd.value;
    r["plot.framesize"] = (this.q("#plot-frame-size") as HTMLInputElement).value;
    r["plot.checksum"] = (this.q("#plot-checksum") as HTMLInputElement).checked ? "1" : "";
    r["plot.view"] = this.plotViewDd.value;
    r["plot.layout"] = this.plotLayoutDd.value;
    r["plot.yrange"] = this.plotYRangeDd.value;
    r["plot.ymin"] = (this.q("#plot-ymin") as HTMLInputElement).value;
    r["plot.ymax"] = (this.q("#plot-ymax") as HTMLInputElement).value;
    r["plot.buffer"] = (this.q("#plot-buffer") as HTMLInputElement).value;
    r["rulesjson"] = JSON.stringify(this.rulesPanel.snapshot());
    r["msjson"] = JSON.stringify(this.msRows);
    r["protjson"] = JSON.stringify(this.protocolPage.snapshot());
    r["tooljson"] = JSON.stringify(this.toolsPage.snapshot());
    return r;
  }

  /** 恢复快照：只填控件，不自动连接、不自动启动定时/循环发送 */
  private applySnapshot(r: Record<string, string>) {
    const g = (k: string) => r[k] ?? "";
    if (g("conn.kind")) {
      this.connKind = g("conn.kind") as ConnKind;
      this.connTypeDd.setValue(this.connKind);
      this.syncConnTypeUI();
    }
    if (g("conn.port")) {
      this.pendingPort = g("conn.port");
      this.portDd.setValue(g("conn.port"));
    }
    if (g("conn.baud")) this.baudDd.setValue(g("conn.baud"));
    if (g("conn.parity")) this.parityDd.setValue(g("conn.parity"));
    if (g("conn.databits")) this.databitsDd.setValue(g("conn.databits"));
    if (g("conn.stopbits")) this.stopbitsDd.setValue(g("conn.stopbits"));
    if (g("conn.flowctl")) this.flowctlDd.setValue(g("conn.flowctl"));
    if (g("conn.tcphost")) this.tcpHostDd.setValue(g("conn.tcphost"));
    if (g("conn.tcpport")) (this.q("#tcp-port") as HTMLInputElement).value = g("conn.tcpport");
    if (g("conn.sshuser")) (this.q("#ssh-user") as HTMLInputElement).value = g("conn.sshuser");
    if (g("conn.sshpass")) (this.q("#ssh-pass") as HTMLInputElement).value = g("conn.sshpass");
    if (g("conn.probe")) {
      this.pendingProbe = g("conn.probe");
      this.probeDd.setValue(g("conn.probe"));
    }
    if (g("conn.chip")) this.chipDd.setValue(g("conn.chip"));
    if (g("conn.rttup")) (this.q("#rtt-up") as HTMLInputElement).value = g("conn.rttup");
    if (g("conn.rttdown")) (this.q("#rtt-down") as HTMLInputElement).value = g("conn.rttdown");
    if (g("conn.rttaddr")) (this.q("#rtt-addr") as HTMLInputElement).value = g("conn.rttaddr");
    if (g("conn.usbdev")) {
      this.pendingUsb = g("conn.usbdev");
      this.usbDeviceDd.setValue(g("conn.usbdev"));
    }
    if (g("conn.usbiface")) this.pendingUsbIface = g("conn.usbiface");
    if (g("conn.hiddev")) {
      this.pendingHid = g("conn.hiddev");
      this.hidDeviceDd.setValue(g("conn.hiddev"));
    }
    if (g("conn.hidreportid")) (this.q("#hid-report-id") as HTMLInputElement).value = g("conn.hidreportid");
    if (g("conn.hidstrip")) this.q<HTMLInputElement>("#hid-strip").checked = true;
    // setValue 不触发 onChange：恢复 winusb/hid 类型时显式拉取设备列表并回填
    if (this.connKind === "winusb") void this.refreshUsbDevices();
    if (this.connKind === "hid") void this.refreshHidDevices();
    if (g("conn.autoreconn")) this.q<HTMLInputElement>("#auto-reconnect").checked = true;
    if (g("conn.dtr")) {
      this.dtrOn = true;
      this.q<HTMLInputElement>("#dtr-chk").checked = true;
    }
    if (g("conn.rts")) {
      this.rtsOn = true;
      this.q<HTMLInputElement>("#rts-chk").checked = true;
    }
    if (g("tsmode")) this.tsModeDd.setValue(g("tsmode"));
    if (g("encoding")) this.encodingDd.setValue(g("encoding"));
    if (g("idletimeout")) (this.q("#idle-timeout") as HTMLInputElement).value = g("idletimeout");
    if (g("splitmode")) this.splitModeDd.setValue(g("splitmode"));
    if (g("localecho")) this.q<HTMLInputElement>("#local-echo").checked = true;
    this.syncDirMark(); // 回显勾选态恢复后重算方向标记可见性
    this.syncIdleTimeout();
    const hexOn = !!g("hexdisp");
    {
      const chk = this.q<HTMLInputElement>("#hex-display");
      chk.checked = hexOn;
      this.logViewPage.setHexDisplay(hexOn);
    }
    this.applyHexSplitLock(hexOn);
    if (!g("autoscroll")) this.q<HTMLInputElement>("#autoscroll").checked = false;
    if (g("quickfilter")) {
      (this.q("#quick-filter") as HTMLInputElement).value = g("quickfilter");
      this.logViewPage.setQuickFilter(g("quickfilter"));
    }
    if (g("sendmode")) this.sendModeDd.setValue(g("sendmode"));
    if (g("newline")) this.newlineDd.setValue(g("newline"));
    if (g("timerms")) (this.q("#timer-ms") as HTMLInputElement).value = g("timerms");
    if (g("timeron")) this.q<HTMLInputElement>("#timer-send").checked = true; // 仅恢复勾选态，不自动启动
    if (g("direct")) this.q<HTMLInputElement>("#direct-input").checked = true; // 直通仅恢复勾选态；keydown 常驻，点击即生效
    if (g("plot.fmt")) {
      this.plotFmtDd.setValue(g("plot.fmt"));
      this.applyPlotFmtControls();
    }
    if (g("plot.channels")) (this.q("#plot-channels") as HTMLInputElement).value = g("plot.channels");
    if (g("plot.dtype")) this.plotDtypeDd.setValue(g("plot.dtype"));
    if (g("plot.endian")) this.plotEndianDd.setValue(g("plot.endian"));
    if (g("plot.delimiter")) (this.q("#plot-delimiter") as HTMLInputElement).value = g("plot.delimiter");
    if (g("plot.asplit")) this.plotASplitDd.setValue(g("plot.asplit"));
    if (g("plot.frameheader")) (this.q("#plot-frame-header") as HTMLInputElement).value = g("plot.frameheader");
    if (g("plot.framelenmode")) {
      this.plotFrameLenDd.setValue(g("plot.framelenmode"));
      this.q("#plot-framelen-fixed").classList.toggle("hidden", this.plotFrameLenDd.value !== "fixed");
    }
    if (g("plot.framesize")) (this.q("#plot-frame-size") as HTMLInputElement).value = g("plot.framesize");
    if (g("plot.checksum")) (this.q("#plot-checksum") as HTMLInputElement).checked = true;
    if (g("plot.view")) {
      this.plotViewDd.setValue(g("plot.view"));
      this.plotPage.setViewMode(g("plot.view") as ViewMode);
    }
    if (g("plot.layout")) {
      this.plotLayoutDd.setValue(g("plot.layout"));
      this.plotPage.setLayout(g("plot.layout") as PlotLayout);
    }
    if (g("plot.yrange")) {
      this.plotYRangeDd.setValue(g("plot.yrange"));
      this.applyYRangeSelection(g("plot.yrange"));
    }
    if (g("plot.ymin")) (this.q("#plot-ymin") as HTMLInputElement).value = g("plot.ymin");
    if (g("plot.ymax")) (this.q("#plot-ymax") as HTMLInputElement).value = g("plot.ymax");
    if (g("plot.buffer")) (this.q("#plot-buffer") as HTMLInputElement).value = g("plot.buffer");
    if (g("protjson")) {
      try {
        this.protocolPage.applySnapshot(JSON.parse(g("protjson")) as Record<string, string>);
      } catch {
        /* 忽略坏数据 */
      }
    }
    if (g("tooljson")) {
      try {
        this.toolsPage.applySnapshot(JSON.parse(g("tooljson")) as Record<string, string>);
      } catch {
        /* 忽略坏数据 */
      }
    }
    this.applyLogOptions();
  }

  /** 销毁：停定时器 + 摘 DOM；后端会话由 closeSession 回收 */
  destroy() {
    if (this.timerHandle !== null) window.clearInterval(this.timerHandle);
    if (this.msLoopTimer !== null) window.clearTimeout(this.msLoopTimer);
    this.el.remove();
  }

  // ── 设置页输入框（每会话一份 DOM，值全局同步）──
  applySettingsInputs(st: AppSettings) {
    (this.q("#set-log-size") as HTMLInputElement).value = String(st.logSize);
    (this.q("#set-log-family") as HTMLSelectElement).value = st.logFamily;
    (this.q("#set-term-size") as HTMLInputElement).value = String(st.termSize);
    const themeSel = this.q<HTMLSelectElement>("#set-theme");
    if (themeSel) themeSel.value = st.theme;
    const chartStyleSel = this.q<HTMLSelectElement>("#set-chart-style");
    if (chartStyleSel) chartStyleSel.value = st.chartStyle;
    const rememberWinInput = this.q<HTMLInputElement>("#set-remember-window");
    if (rememberWinInput) rememberWinInput.checked = st.rememberWindowState ?? true;
    const uiScaleSel = this.q<HTMLSelectElement>("#set-ui-scale");
    if (uiScaleSel) uiScaleSel.value = String(st.uiScale);
    const logFmtSel = this.q<HTMLSelectElement>("#set-capture-log-fmt");
    if (logFmtSel) logFmtSel.value = st.captureLogFormat;
    const explodeTypeSel = this.q<HTMLSelectElement>("#set-explode-type");
    if (explodeTypeSel) explodeTypeSel.value = st.explodeType;
    const explodeLayoutSel = this.q<HTMLSelectElement>("#set-explode-layout");
    if (explodeLayoutSel) explodeLayoutSel.value = st.explodeLayout;
    const pageRowsInput = this.q<HTMLInputElement>("#set-log-page-rows");
    if (pageRowsInput) pageRowsInput.value = String(st.logPageRows);
    const dirMarkInput = this.q<HTMLInputElement>("#set-log-dir-mark");
    if (dirMarkInput) dirMarkInput.checked = st.logDirMark ?? true;
    const mcpEnabledInput = this.q<HTMLInputElement>("#set-mcp-enabled");
    if (mcpEnabledInput) mcpEnabledInput.checked = st.mcpEnabled ?? true;
    const mcpPortInput = this.q<HTMLInputElement>("#set-mcp-port");
    if (mcpPortInput) mcpPortInput.value = String(st.mcpPort ?? 8765);
    this.applyNumFmtControls(st);
  }

  /**
   * 数值显示卡片（统计表格式）：模式 + 位数 + 预览。
   * 位数输入框的语义随模式变化（小数位 / 有效位数 / 尾数小数位），所以标签、取值范围、
   * 禁用态都要跟着走；预览行用**真实格式化函数**渲染样例 —— 只看标签没人猜得出
   * 「选 7 位有效数字」到底长什么样，而这正是用户要调的。
   */
  applyNumFmtControls(st: AppSettings) {
    const sel = this.q<HTMLSelectElement>("#set-num-fmt-mode");
    if (sel) sel.value = st.numFmtMode;
    const field = this.q<HTMLElement>("#set-num-fmt-digits-field");
    const label = this.q<HTMLElement>("#set-num-fmt-digits-label");
    const input = this.q<HTMLInputElement>("#set-num-fmt-digits");
    if (field && label && input) {
      const mode = st.numFmtMode;
      const lim = NUM_FMT_LIMITS[mode];
      // auto 的「4 位小数 + 超量级科学计数法」是内部约定，没有可调项 → 整行置灰（而不是留个改了没反应的框）
      const auto = mode === "auto";
      label.textContent = t(NUM_FMT_LABEL_KEYS[mode]);
      input.min = String(lim.min);
      input.max = String(lim.max);
      input.value = String(st.numFmtDigits[mode]);
      input.disabled = auto;
      field.classList.toggle("is-disabled", auto);
    }
    const preview = this.q<HTMLElement>("#set-num-fmt-preview");
    if (preview) {
      const f: NumFmt = { mode: st.numFmtMode, digits: st.numFmtDigits };
      preview.textContent = t("settings.numFmtPreview", {
        a: formatNumber(149.976, f),
        b: formatNumber(4.50614e6, f),
        c: formatNumber(6.58651e-9, f),
      });
    }
  }

  /**
   * 渲染 MCP 服务卡片。状态是全局的（不属于某个会话），但每个标签页各有一份设置页 DOM，
   * 所以模块级广播时会对每个 SessionApp 各调一次。
   *
   * `info` 为 null 表示本平台不适用（移动端外壳不编译该服务）→ 整张卡片隐藏，
   * 而不是显示一堆空值。
   */
  applyMcpStatus(info: McpStatus | null) {
    const card = this.q<HTMLElement>("#set-mcp-card");
    const enabledInput = this.q<HTMLInputElement>("#set-mcp-enabled");
    const portInput = this.q<HTMLInputElement>("#set-mcp-port");
    const endpointInput = this.q<HTMLInputElement>("#set-mcp-endpoint");
    const stateNote = this.q<HTMLElement>("#set-mcp-status");
    if (!card || !enabledInput || !portInput || !endpointInput || !stateNote) return;

    if (!info) {
      card.classList.add("hidden");
      return;
    }
    card.classList.remove("hidden");
    enabledInput.checked = info.enabled;
    // 端口栏显示**请求端口**（用户意图），实际端口体现在端点上；两者不同即说明被占用后自增过
    portInput.value = String(info.requested_port);
    portInput.disabled = info.port_locked_by_env;
    portInput.title = info.port_locked_by_env ? t("settings.mcpPortLocked") : "";
    endpointInput.value = info.endpoint;

    // 四态优先级：启动失败 > 端口自增 > 运行中 > 已关闭。
    // 自增排在"运行中"之前是刻意的：服务虽然正常，但**端点与用户请求的端口不同**，
    // 用户照着请求端口去配客户端会连不上 —— 这条必须显眼。
    let text: string;
    let cls: string;
    if (info.error) {
      text = t("settings.mcpError", { e: info.error });
      cls = "mcp-status-error";
    } else if (info.running && info.port !== info.requested_port) {
      text = t("settings.mcpPortBumped", {
        want: String(info.requested_port),
        got: String(info.port),
      });
      cls = "mcp-status-warn";
    } else if (info.running) {
      text = t("settings.mcpRunning");
      cls = "mcp-status-running";
    } else {
      text = t("settings.mcpOff");
      cls = "mcp-status-off";
    }
    // 端口被环境变量锁定是"附带说明"而非状态本身，故拼在同一行，不挤掉上面那条信息
    if (info.port_locked_by_env) text += ` · ${t("settings.mcpPortLocked")}`;

    stateNote.className = "set-note";
    stateNote.textContent = text;
    stateNote.classList.add(cls);
  }

  wireSettings() {
    const logSizeInput = this.q<HTMLInputElement>("#set-log-size");
    const logFamilySel = this.q<HTMLSelectElement>("#set-log-family");
    const termSizeInput = this.q<HTMLInputElement>("#set-term-size");
    const themeSel = this.q<HTMLSelectElement>("#set-theme");
    logSizeInput.addEventListener("change", () =>
      saveSettings({ ...currentSettings, logSize: Number(logSizeInput.value) || DEFAULT_SETTINGS.logSize }),
    );
    logFamilySel.addEventListener("change", () => saveSettings({ ...currentSettings, logFamily: logFamilySel.value }));
    termSizeInput.addEventListener("change", () =>
      saveSettings({ ...currentSettings, termSize: Number(termSizeInput.value) || DEFAULT_SETTINGS.termSize }),
    );
    themeSel.addEventListener("change", () => saveSettings({ ...currentSettings, theme: themeSel.value }));
    const chartStyleSel = this.q<HTMLSelectElement>("#set-chart-style");
    chartStyleSel.addEventListener("change", () =>
      saveSettings({ ...currentSettings, chartStyle: chartStyleSel.value }),
    );
    const rememberWinInput = this.q<HTMLInputElement>("#set-remember-window");
    if (rememberWinInput) {
      rememberWinInput.addEventListener("change", () => {
        const enabled = rememberWinInput.checked;
        saveSettings({ ...currentSettings, rememberWindowState: enabled });
        if (!enabled) {
          localStorage.removeItem("maxcom_window_state");
        }
      });
    }
    // 界面整体缩放（DPI）：即时生效并持久化；100% 时浏览器退回默认（zoom:1）
    const uiScaleSel = this.q<HTMLSelectElement>("#set-ui-scale");
    if (uiScaleSel) {
      uiScaleSel.addEventListener("change", () =>
        saveSettings({ ...currentSettings, uiScale: Number(uiScaleSel.value) || DEFAULT_SETTINGS.uiScale }),
      );
    }
    // 捕获日志时间戳格式：持久化，下次捕获生效
    const logFmtSel = this.q<HTMLSelectElement>("#set-capture-log-fmt");
    if (logFmtSel) {
      logFmtSel.addEventListener("change", () =>
        saveSettings({ ...currentSettings, captureLogFormat: logFmtSel.value as CaptureLogFormat }),
      );
    }
    // 收发区懒加载每页行数：持久化 + 即时生效（重建窗口）
    const pageRowsInput = this.q<HTMLInputElement>("#set-log-page-rows");
    if (pageRowsInput) {
      pageRowsInput.addEventListener("change", () => {
        saveSettings({ ...currentSettings, logPageRows: Number(pageRowsInput.value) || DEFAULT_SETTINGS.logPageRows });
        this.logViewPage.setRowsPerPage(currentSettings.logPageRows);
      });
    }
    // 收发区方向标记：持久化 + 即时生效（可见性还要看本标签页回显，见 syncDirMark）
    const dirMarkInput = this.q<HTMLInputElement>("#set-log-dir-mark");
    if (dirMarkInput) {
      dirMarkInput.addEventListener("change", () =>
        saveSettings({ ...currentSettings, logDirMark: dirMarkInput.checked }),
      );
    }
    // 爆炸视图：显示类型 + 布局方式（即时生效，下次打开爆炸视图应用）
    const explodeTypeSel = this.q<HTMLSelectElement>("#set-explode-type");
    if (explodeTypeSel) {
      explodeTypeSel.addEventListener("change", () =>
        saveSettings({ ...currentSettings, explodeType: explodeTypeSel.value as ExplodeType }),
      );
    }
    const explodeLayoutSel = this.q<HTMLSelectElement>("#set-explode-layout");
    if (explodeLayoutSel) {
      explodeLayoutSel.addEventListener("change", () =>
        saveSettings({ ...currentSettings, explodeLayout: explodeLayoutSel.value as ExplodeLayout }),
      );
    }
    // 数值显示（统计表）：切模式只改 mode，位数按模式各存一份（见 numfmt.ts 的 NumFmtDigits）
    const numFmtModeSel = this.q<HTMLSelectElement>("#set-num-fmt-mode");
    if (numFmtModeSel) {
      numFmtModeSel.addEventListener("change", () => {
        const mode: NumFmtMode = isNumFmtMode(numFmtModeSel.value) ? numFmtModeSel.value : DEFAULT_NUM_FMT.mode;
        saveSettings({ ...currentSettings, numFmtMode: mode });
      });
    }
    const numFmtDigitsInput = this.q<HTMLInputElement>("#set-num-fmt-digits");
    if (numFmtDigitsInput) {
      numFmtDigitsInput.addEventListener("change", () => {
        const mode = currentSettings.numFmtMode;
        const d = clampDigits(mode, numFmtDigitsInput.value);
        // 越界/非法输入不落库：先把框拨回合法值，避免「界面显示 99、实际按 10 生效」
        numFmtDigitsInput.value = String(d);
        saveSettings({ ...currentSettings, numFmtDigits: { ...currentSettings.numFmtDigits, [mode]: d } });
      });
    }
    this.q("#set-reset").addEventListener("click", () =>
      // 保留 MCP 开关与端口：它们是「功能性」设置，不属于「恢复外观默认」的语义范围，
      // 顺手把它打开/改回默认会让用户以为安全设置被重置了
      saveSettings({
        ...DEFAULT_SETTINGS,
        mcpEnabled: currentSettings.mcpEnabled,
        mcpPort: currentSettings.mcpPort,
      }),
    );
    // AI 接入（MCP）：状态是全局的，但每个标签页各有一份设置页 DOM，故变更后广播到所有卡片
    const mcpPortInput = this.q<HTMLInputElement>("#set-mcp-port");
    if (mcpPortInput) {
      mcpPortInput.addEventListener("change", () => {
        const port = Number(mcpPortInput.value);
        if (!Number.isInteger(port) || port < 1 || port > 65535) {
          // 非法输入不落库：先退回当前值，等用户改对再说（避免把脏值持久化）
          mcpPortInput.value = String(currentSettings.mcpPort);
          return;
        }
        saveSettings({ ...currentSettings, mcpPort: port });
        void mcpSetPort(port).then(applyMcpStatusToAll);
      });
    }
    const mcpEnabledInput = this.q<HTMLInputElement>("#set-mcp-enabled");
    if (mcpEnabledInput) {
      mcpEnabledInput.addEventListener("change", () => {
        const on = mcpEnabledInput.checked;
        saveSettings({ ...currentSettings, mcpEnabled: on });
        void mcpSetEnabled(on).then(applyMcpStatusToAll);
      });
    }
    const mcpCopyBtn = this.q<HTMLButtonElement>("#set-mcp-copy");
    if (mcpCopyBtn) {
      mcpCopyBtn.addEventListener("click", () => {
        const endpoint = this.q<HTMLInputElement>("#set-mcp-endpoint").value;
        void navigator.clipboard
          .writeText(endpoint)
          .then(() => flashCopyLabel(mcpCopyBtn))
          .catch(() => {
            mcpCopyBtn.textContent = t("settings.mcpCopyFail");
            window.setTimeout(() => {
              mcpCopyBtn.textContent = t("settings.mcpCopy");
            }, 1200);
          });
      });
    }
    // 界面语言：全局共享，切换后整页重载（标签页/设置保留）；重载前先断开所有连接
    const langSel = this.q<HTMLSelectElement>("#set-lang");
    if (langSel) {
      langSel.value = getLang();
      langSel.addEventListener("change", () => void changeLanguage(langSel.value as Lang));
    }
  }
}

// ══════════════════════════ 标签页管理器（模块级）══════════════════════════
const sessions = new Map<string, SessionApp>();
let activeId = "";
let seqCounter = 0;
let renamingId: string | null = null;
let lastSnapJson = "";

/**
 * 最近一次取到的 MCP 状态。缓存它是为了新建标签页能立即渲染设置页里的那张卡，
 * 而不必每个标签页都打一次 IPC（状态是全局的，与标签页数量无关）。
 */
let lastMcpStatus: McpStatus | null = null;

/** 把 MCP 状态广播给所有标签页的设置页（每个标签页各有一份设置页 DOM） */
function applyMcpStatusToAll(info: McpStatus | null): void {
  lastMcpStatus = info;
  for (const s of sessions.values()) s.applyMcpStatus(info);
}

/** 复制成功：按钮文字短暂变为「已复制」（复制是高频小动作，不值得弹提示） */
function flashCopyLabel(btn: HTMLButtonElement): void {
  btn.textContent = t("settings.mcpCopied");
  window.setTimeout(() => {
    btn.textContent = t("settings.mcpCopy");
  }, 1200);
}

/** 串口 device → 制造商/产品名（来自 listPorts 的 description，用于捕获文件名） */
const PORT_NAMES = new Map<string, string>();

/** 是否有会话正在捕获（二进制或日志）：捕获中关闭程序需确认 */
async function anyCapturing(): Promise<boolean> {
  for (const s of sessions.values()) {
    if (s.isLogCapturing) return true;
    try {
      const [capturing] = await s.api.captureState();
      if (capturing) return true;
    } catch {
      /* 未连接等 */
    }
  }
  return false;
}

const TABS_KEY = "maxcom.tabs.v2";
interface TabStoreEntry {
  id: string;
  name: string | null;
  snap: Record<string, string>;
}
interface TabStore {
  tabs: TabStoreEntry[];
  active: string;
}
const MAX_TABS = 12;

function newSessionId(): string {
  return `t${Date.now().toString(36)}-${(++seqCounter).toString(36)}`;
}

function createSession(name: string | null, snap?: Record<string, string>, id?: string): SessionApp {
  const s = new SessionApp(id ?? newSessionId(), name, snap);
  sessions.set(s.id, s);
  s.wireSettings();
  return s;
}

/** 自动标题：自定义名 > 连接态标签 > 连接参数 > 序号 */
function tabTitle(s: SessionApp): string {
  if (s.customName) return s.customName;
  if (s.connected && s.stateLabel) return s.stateLabel;
  if (s.connKind === "serial" && s.portDd.value) return `${shortPortName(s.portDd.value)} @ ${s.baudDd.value}`;
  if ((s.connKind === "tcp_client" || s.connKind === "udp_client" || s.connKind === "ssh" || s.connKind === "telnet") && s.tcpHostDd.value) {
    const proto =
      s.connKind === "udp_client" ? "UDP"
        : s.connKind === "ssh" ? "SSH"
          : s.connKind === "telnet" ? "Telnet"
            : "TCP";
    if (s.connKind === "ssh") {
      const user = (s.el.querySelector<HTMLInputElement>("#ssh-user")?.value || "").trim();
      return `${proto} ${user ? `${user}@` : ""}${s.tcpHostDd.value}:${(s.el.querySelector<HTMLInputElement>("#tcp-port") as HTMLInputElement).value || "8888"}`;
    }
    return `${proto} ${s.tcpHostDd.value}:${(s.el.querySelector<HTMLInputElement>("#tcp-port") as HTMLInputElement).value || "8888"}`;
  }
  return t("tab.newDefault", { n: s.seqNo });
}

function clearTabDragIndicators(strip?: HTMLElement | null) {
  const el = strip ?? document.getElementById("tabstrip");
  if (!el) return;
  for (const t of el.querySelectorAll(".tab")) {
    t.classList.remove("drag-over-left", "drag-over-right", "tab-dragging");
  }
}

function updateTabDropIndicator(
  strip: HTMLElement,
  draggedTab: HTMLElement,
  clientX: number,
): { targetId: string; side: "left" | "right" } | null {
  const tabs = [...strip.querySelectorAll<HTMLElement>(".tab")].filter((t) => t !== draggedTab);
  for (const t of strip.querySelectorAll(".tab")) {
    t.classList.remove("drag-over-left", "drag-over-right");
  }
  if (!tabs.length) return null;

  // 1. 如果光标在第一个其余 tab 的左半边，或更靠左
  const firstRect = tabs[0].getBoundingClientRect();
  if (clientX < firstRect.left + firstRect.width / 2) {
    tabs[0].classList.add("drag-over-left");
    return { targetId: tabs[0].dataset.sessionId!, side: "left" };
  }

  // 2. 如果光标在最后一个其余 tab 的右半边，或更靠右（包括末尾空白区域）
  const lastRect = tabs[tabs.length - 1].getBoundingClientRect();
  if (clientX > lastRect.left + lastRect.width / 2) {
    tabs[tabs.length - 1].classList.add("drag-over-right");
    return { targetId: tabs[tabs.length - 1].dataset.sessionId!, side: "right" };
  }

  // 3. 遍历中间各 tab
  for (const t of tabs) {
    const rect = t.getBoundingClientRect();
    if (clientX >= rect.left && clientX <= rect.right) {
      const isLeft = clientX < rect.left + rect.width / 2;
      t.classList.add(isLeft ? "drag-over-left" : "drag-over-right");
      return { targetId: t.dataset.sessionId!, side: isLeft ? "left" : "right" };
    }
  }

  return null;
}

function reorderSessions(sourceId: string, targetId: string, side: "left" | "right") {
  if (sourceId === targetId) return;
  const entries = [...sessions.entries()];
  const fromIdx = entries.findIndex(([id]) => id === sourceId);
  if (fromIdx < 0) return;

  const [moved] = entries.splice(fromIdx, 1);
  const targetIdx = entries.findIndex(([id]) => id === targetId);
  if (targetIdx < 0) return;

  const insertIdx = side === "left" ? targetIdx : targetIdx + 1;
  entries.splice(insertIdx, 0, moved);

  sessions.clear();
  for (const [k, v] of entries) {
    sessions.set(k, v);
    if (v.el.parentElement === rootEl) {
      rootEl.appendChild(v.el);
    }
  }
  saveTabs();
  renderTabs();
}

function renderTabs() {
  const strip = document.getElementById("tabstrip")!;
  // 标签条重绘会 replaceChildren 重置 scrollLeft；先记录再回填，避免数据刷新时跳回开头
  const prevScroll = strip.scrollLeft;
  strip.replaceChildren();
  for (const [id, s] of sessions) {
    const tab = document.createElement("div");
    tab.className = `tab${id === activeId ? " active" : ""}`;
    tab.dataset.sessionId = id;
    tab.title = s.lastError ? t("state.error", { e: s.lastError }) : tabTitle(s);

    const dot = document.createElement("span");
    // 与顶栏指示灯同一判据（连接中/重连中=脉冲，失败=红，未连接=灰）
    dot.className = `tab-dot ${connDotState(s.connected, s.phase, s.lastError !== null)}`;

    const label = document.createElement("span");
    label.className = "tab-label";
    if (renamingId === id) {
      label.replaceChildren(makeRenameInput(s));
    } else {
      label.textContent = tabTitle(s);
      label.addEventListener("dblclick", (e) => {
        e.stopPropagation();
        startRename(id);
      });
    }

    const close = document.createElement("button");
    close.className = "tab-close";
    close.textContent = "✕";
    close.title = t("tab.close");
    close.addEventListener("click", (e) => {
      e.stopPropagation();
      closeTabById(id);
    });
    close.addEventListener("auxclick", (e) => e.stopPropagation());

    tab.append(dot, label, close);

    // ── 标签页拖拽重排（Pointer Capture 保证 WebView2 / 浏览器环境均流畅无阻）──
    tab.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      if (sessions.size <= 1) return;
      if (renamingId === id) return;
      if ((e.target as HTMLElement)?.closest(".tab-close, input")) return;

      const startX = e.clientX;
      const startY = e.clientY;
      let isDragging = false;
      let dropTarget: { targetId: string; side: "left" | "right" } | null = null;

      const onKeyDown = (ke: KeyboardEvent) => {
        if (ke.key === "Escape" && isDragging) {
          cleanup(false);
        }
      };

      const cleanup = (applyDrop: boolean) => {
        window.removeEventListener("pointermove", onPointerMove);
        window.removeEventListener("pointerup", onPointerUp);
        window.removeEventListener("pointercancel", onPointerCancel);
        window.removeEventListener("keydown", onKeyDown);

        if (isDragging) {
          tab.classList.remove("tab-dragging");
          tab.style.transform = "";
          document.body.classList.remove("tabs-reordering");
          clearTabDragIndicators(strip);

          // 阻断拖拽释放可能触发的冒泡 click，避免误激活其他标签
          const captureClick = (clickEv: MouseEvent) => {
            clickEv.stopPropagation();
            clickEv.preventDefault();
            window.removeEventListener("click", captureClick, true);
          };
          window.addEventListener("click", captureClick, true);

          if (applyDrop && dropTarget) {
            reorderSessions(id, dropTarget.targetId, dropTarget.side);
            activate(id);
          }
        }
      };

      const onPointerMove = (ev: PointerEvent) => {
        const dx = ev.clientX - startX;
        const dy = ev.clientY - startY;
        if (!isDragging) {
          if (Math.hypot(dx, dy) >= 6) {
            isDragging = true;
            tab.classList.add("tab-dragging");
            document.body.classList.add("tabs-reordering");
          } else {
            return;
          }
        }

        tab.style.transform = `translateX(${dx}px)`;

        // 标签栏边缘自动横向平滑滚动
        const stripRect = strip.getBoundingClientRect();
        if (ev.clientX < stripRect.left + 24) {
          strip.scrollLeft -= 6;
        } else if (ev.clientX > stripRect.right - 24) {
          strip.scrollLeft += 6;
        }

        dropTarget = updateTabDropIndicator(strip, tab, ev.clientX);
      };

      const onPointerUp = (_ev: PointerEvent) => {
        cleanup(true);
      };

      const onPointerCancel = (_ev: PointerEvent) => {
        cleanup(false);
      };

      window.addEventListener("pointermove", onPointerMove);
      window.addEventListener("pointerup", onPointerUp);
      window.addEventListener("pointercancel", onPointerCancel);
      window.addEventListener("keydown", onKeyDown);
    });

    tab.addEventListener("click", () => activate(id));
    tab.addEventListener("auxclick", (e) => {
      if (e.button === 1) closeTabById(id); // 中键关闭
    });
    tab.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      e.stopPropagation(); // 不落入全局右键菜单
      openContextMenu(
        [
          { label: t("tab.rename"), hint: t("tab.rename.hint"), action: () => startRename(id) },
          { label: t("tab.duplicate"), hint: t("tab.duplicate.hint"), action: () => duplicateTab(id) },
          { sep: true },
          { label: t("tab.closeItem"), hint: "Ctrl+W", action: () => closeTabById(id) },
          {
            label: t("tab.closeOther"),
            action: () => {
              for (const k of [...sessions.keys()]) if (k !== id) closeTabById(k);
            },
          },
          {
            label: t("tab.closeRight"),
            action: () => {
              const ks = [...sessions.keys()];
              for (const k of ks.slice(ks.indexOf(id) + 1)) closeTabById(k);
            },
          },
        ],
        e.clientX,
        e.clientY,
      );
    });
    strip.appendChild(tab);
  }
  strip.scrollLeft = prevScroll; // 回填滚动位置（内容收缩时浏览器自动钳制）
  const act = sessions.get(activeId);
  document.title = act ? `${tabTitle(act)} · MAXCOM` : "MAXCOM";
}

/** 切换/新建标签后把活动标签滚入可视区；仅当它被横溢出去时做最小滚动，不打扰已可见的标签 */
function scrollActiveTabIntoView() {
  const strip = document.getElementById("tabstrip");
  const active = strip?.querySelector<HTMLElement>(".tab.active");
  // JSDOM/无头环境未实现 scrollIntoView，需判存在再调用，否则冒烟测试抛 TypeError。
  if (active && typeof active.scrollIntoView === "function") {
    active.scrollIntoView({ block: "nearest", inline: "nearest" });
  }
}

function makeRenameInput(s: SessionApp): HTMLInputElement {
  const input = document.createElement("input");
  input.value = s.customName ?? "";
  let cancelled = false;
  input.addEventListener("keydown", (ev) => {
    ev.stopPropagation(); // 编辑中不触发全局快捷键
    if (ev.key === "Enter") input.blur();
    else if (ev.key === "Escape") {
      cancelled = true;
      input.blur();
    }
  });
  input.addEventListener("blur", () => {
    if (!cancelled) {
      const v = input.value.trim();
      s.customName = v || null; // 空名回退自动标题
      if (v) saveTabs();
    }
    if (renamingId === s.id) renamingId = null;
    renderTabs();
  });
  input.addEventListener("click", (ev) => ev.stopPropagation());
  input.addEventListener("auxclick", (ev) => ev.stopPropagation());
  window.setTimeout(() => {
    input.focus();
    input.select();
  }, 0);
  return input;
}

function startRename(id: string) {
  renamingId = id;
  renderTabs();
}

function activate(id: string) {
  if (!sessions.has(id)) return;
  activeId = id;
  // 同步给后端：MCP 省略 session 时操作的就是这个页面（AI 的动作直接显示在用户眼前）
  setActiveSession(id);
  for (const [sid, s] of sessions) s.el.classList.toggle("hidden-session", sid !== id);
  const s = sessions.get(id)!;
  s.onActivated();
  saveTabs();
  markSnapBaseline();
  renderTabs();
  scrollActiveTabIntoView();
}

function newTab(): void {
  if (sessions.size >= MAX_TABS) {
    sessions.get(activeId)?.setHint(t("tab.max", { n: MAX_TABS }));
    return;
  }
  const s = createSession(null);
  activate(s.id);
}

function duplicateTab(id: string): void {
  const src = sessions.get(id);
  if (!src || sessions.size >= MAX_TABS) return;
  const snap = deepCopy(src.snapshot());
  delete snap["timeron"]; // 定时发送不随复制带入勾选态
  const s = createSession(null, snap);
  activate(s.id);
}

function closeTabById(id: string): void {
  const s = sessions.get(id);
  if (!s) return;
  // 先算邻居（删除后 Map 里就没有它了）：优先右邻，其次左邻
  const ids = [...sessions.keys()];
  const pos = ids.indexOf(id);
  const next = ids[pos + 1] ?? ids[pos - 1] ?? "";
  s.destroy();
  sessions.delete(id);
  closeSession(id); // 后端回收：断开连接、停线程
  if (!sessions.size) {
    const ns = createSession(null); // 关掉最后一张 → 新建默认页
    activate(ns.id);
  } else if (activeId === id) {
    activate(next);
  } else {
    renderTabs();
    saveTabs();
  }
}

function cycleTab(dir: 1 | -1): void {
  const ids = [...sessions.keys()];
  if (ids.length < 2) return;
  const pos = ids.indexOf(activeId);
  activate(ids[(pos + dir + ids.length) % ids.length]);
}

// ── 持久化（Notepad++ 式：结构变化立即存，值变化由轮询比对落盘）──
function saveTabs() {
  const store: TabStore = { tabs: [], active: activeId };
  for (const [id, s] of sessions) store.tabs.push({ id, name: s.customName, snap: s.snapshot() });
  try {
    localStorage.setItem(TABS_KEY, JSON.stringify(store));
  } catch {
    /* 存储满等极端情况忽略 */
  }
}

function markSnapBaseline() {
  const s = sessions.get(activeId);
  lastSnapJson = s ? JSON.stringify(s.snapshot()) : "";
}

/** 值级脏标记（多字符串行编辑等主动触发；轮询兜底） */
function markSnapDirty() {
  lastSnapJson = ""; // 下次轮询必落盘
}

setInterval(() => {
  const s = sessions.get(activeId);
  if (!s) return;
  const j = JSON.stringify(s.snapshot());
  if (j !== lastSnapJson) {
    lastSnapJson = j;
    saveTabs();
  }
}, 1200);

// ── 全局事件路由：负载带 session 标签，分发到对应标签页 ──
onRaw((e) => {
  const s = sessions.get(e.session);
  if (!s) return;
  s.terminalPage.feed(e.bytes);
  s.protocolPage.onRaw(e.bytes);
});
onEntries((e) => {
  const s = sessions.get(e.session);
  if (!s) return;
  s.logViewPage.append(e.batch);
  s.feedLogCapture(e.batch);
});
onState((e) => sessions.get(e.session)?.applyConnState(e.state));

// ── 轮询循环（只处理活动标签；后台标签数据由引擎缓冲，事件照常追加）──
setInterval(() => {
  const s = sessions.get(activeId);
  if (!s) return;
  void s.api
    .getStats()
    .then((st: StatsSnapshot) => {
      s.statsPage.updateConn(st);
      const sbRx = s.el.querySelector<HTMLElement>("#sb-rx")!;
      const sbTx = s.el.querySelector<HTMLElement>("#sb-tx")!;
      const sbRate = s.el.querySelector<HTMLElement>("#sb-rate")!;
      sbRx.textContent = `RX ${fmtBytes(st.rx_bytes)}`;
      sbTx.textContent = `TX ${fmtBytes(st.tx_bytes)}`;
      sbRate.textContent = t("sb.rate", { rx: st.rx_rate_kbs.toFixed(2), tx: st.tx_rate_kbs.toFixed(2) });
    })
    .catch(() => {});
}, 500);

setInterval(() => {
  const s = sessions.get(activeId);
  if (!s || !s.connected) return;
  s.api
    .captureState()
    .then(([capturing, size]) => {
      if (capturing) s.updateCaptureBadge(size);
    })
    .catch(() => {});
}, 500);

setInterval(() => {
  const s = sessions.get(activeId);
  if (!s) return;
  s.api
    .plotSnapshot(2000)
    .then((snap) => {
      if (s.currentPage === "plot") s.plotPage.update(snap);
      if (s.currentPage === "stats") s.statsPage.updateChannels(snap);
    })
    .catch(() => {
      /* 未连接等 */
    });
}, 50);

// ── 设置广播：字体/字号跨所有标签共享 ──
function applySettingsToAll() {
  const rootStyle = document.documentElement.style;
  rootStyle.setProperty("--log-size", `${currentSettings.logSize}px`);
  rootStyle.setProperty("--log-family", currentSettings.logFamily);
  // 界面整体缩放（DPI）：优先使用 Tauri 2 原生 WebView setZoom
  // 原生缩放由浏览器引擎处理视口缩放与 DPI，不影响 CSS 像素到视口坐标的映射，
  // 彻底避免 CSS zoom 导致鼠标事件坐标与 DOM getBoundingClientRect 错位（如 uPlot 十字线偏移、xterm 文本选中偏离等）
  const scaleFactor = (currentSettings.uiScale || 100) / 100;
  if (IS_TAURI) {
    void import("@tauri-apps/api/webview")
      .then(({ getCurrentWebview }) => getCurrentWebview().setZoom(scaleFactor))
      .catch((e) => console.error("setZoom failed:", e));
    rootStyle.removeProperty("zoom");
  } else {
    rootStyle.setProperty("zoom", String(scaleFactor));
  }
  applyTheme();
  const resolved = resolveThemeId();
  const termTheme = TERMINAL_THEMES[resolved] ?? TERMINAL_THEMES.dark;
  for (const s of sessions.values()) {
    s.applySettingsInputs(currentSettings);
    s.terminalPage.setFontSize(currentSettings.termSize);
    s.terminalPage.setTheme(termTheme);
    s.logViewPage.refreshRowHeight();
    s.logViewPage.setRowsPerPage(currentSettings.logPageRows);
    s.syncDirMark();
    // 统计表格式：即时重渲染（不必等下一轮 50ms 快照：设置页与统计页可能同时开着预览）
    s.statsPage.setFormat({ mode: currentSettings.numFmtMode, digits: currentSettings.numFmtDigits });
  }
}

function saveSettings(st: AppSettings) {
  currentSettings = st;
  localStorage.setItem(SETTINGS_KEY, JSON.stringify(st));
  applySettingsToAll();
  // 爆炸视图的显示页/布局取自 currentSettings，只在打开时读取一次；
  // 若此刻覆盖层正开着，改设置必须立刻重建，否则用户会看到「改了设置没反应」。
  if (explodeOpen) {
    closeExplode();
    openExplode();
  }
}

/**
 * 切换语言：持久化后，先断开所有标签的连接，再整页重载。
 * 引擎是单连接设计（connect 对已有活动连接会报「已有活动连接」），
 * 若重载前不断开，重载恢复的标签再次 connect 会撞到旧连接而报错。
 */
async function changeLanguage(l: Lang): Promise<void> {
  persistLang(l);
  await Promise.allSettled([...sessions.values()].map((s) => s.api.disconnect()));
  window.location.reload();
}


// ── 爆炸视图：顶栏右键打开；hyprland 风格平铺所有已连接会话的收发/终端 ──
interface ExplodeTile {
  sid: string;
  pageEl: HTMLElement;
  tileEl: HTMLDivElement;
}

let explodeOpen = false;
let explodeTiles: ExplodeTile[] = [];
let explodeGrid: HTMLElement | null = null;
let gutterColl: HTMLDivElement[] = [];
/** #win-controls 在标题栏的原始下一位兄弟节点；爆炸视图把窗口控制搬进顶栏，关闭时按此还原 */
let winCtlAnchor: Node | null = null;

/** 收集已连接会话的目标收发/终端 page section（未连接/缺失跳过） */
function collectExplodeTiles(): ExplodeTile[] {
  const type = currentSettings.explodeType;
  const sel = type === "terminal" ? "#page-terminal" : "#page-logview";
  const out: ExplodeTile[] = [];
  for (const s of sessions.values()) {
    if (!s.connected) continue;
    const page = s.el.querySelector<HTMLElement>(sel);
    if (!page) continue;
    out.push({ sid: s.id, pageEl: page, tileEl: document.createElement("div") });
  }
  return out;
}

/** ── 平铺式递归 split 树（i3/hyprland 模型）── */
type SplitDir = "row" | "col";
interface SplitLeaf {
  tile: HTMLDivElement; // 占位叶子：实际渲染 explodeTiles[i].tileEl
}
type SplitTree = SplitNode | SplitLeaf;
interface SplitNode {
  dir: SplitDir;
  ratio: number; // 左/上子节点占本节点 flex 的比例 0..1
  children: [SplitTree, SplitTree];
}

/**
 * 用 split 树表达 n 个窗口的初始平铺布局。
 *
 * 三种布局必须「任意窗口数下互相看得出差别」，否则改设置等于没改：
 * 曾经的实现里 grid/dwindle 都建立在「递归二分」上，窗口数少时会退化 ——
 * 2 窗时 grid 与 dwindle 完全同形（左右各半），3 窗时三者同为「左侧通高 + 右侧上下两格」
 * （即主从形态），用户只会看到「都用了主从模式」。故各布局改为各用专属几何：
 *   master  左主窗 60% + 右侧等高竖排
 *   grid    等分网格（列数 ceil(√n)，行高等分、行内等宽）
 *   dwindle 折半阶梯螺旋（首刀竖切，横向窗口下自上而下铺开）
 */
function buildSplitTree(n: number, layout: ExplodeLayout, leaves: HTMLDivElement[]): SplitTree {
  if (n <= 1) return { tile: leaves[0] };
  switch (layout) {
    case "master":
      // 侧栏必须「线性等高竖排」：若沿用二分，4 窗时侧栏下半会再横切成两列，外观不再像主从
      return { dir: "row", ratio: 0.6, children: [{ tile: leaves[0] }, stackSplit(leaves.slice(1), "col")] };
    case "dwindle":
      return dwindleSplit(leaves, "col");
    default:
      return gridSplit(leaves);
  }
}

/** 线性等分：n 个子项在同一方向依次各占 1/n（master 侧栏、grid 行间与行内都用它） */
function stackSplit(leaves: HTMLDivElement[], dir: SplitDir): SplitTree {
  if (leaves.length <= 1) return { tile: leaves[0] };
  return { dir, ratio: 1 / leaves.length, children: [{ tile: leaves[0] }, stackSplit(leaves.slice(1), dir)] };
}

/** 一行的若干窗口左右等分 */
function rowSplit(cells: HTMLDivElement[]): SplitTree {
  if (cells.length <= 1) return { tile: cells[0] };
  return { dir: "row", ratio: 1 / cells.length, children: [{ tile: cells[0] }, rowSplit(cells.slice(1))] };
}

/** 行之间上下等分 */
function rowsSplit(rows: HTMLDivElement[][]): SplitTree {
  if (rows.length <= 1) return rowSplit(rows[0]);
  return { dir: "col", ratio: 1 / rows.length, children: [rowSplit(rows[0]), rowsSplit(rows.slice(1))] };
}

/**
 * grid：等分网格。列数取 ceil(√n) 使单元接近正方形；末行不满时该行窗口平分整行宽度
 * （不留空洞，例如 3 窗 = 上二 + 下满宽，5 窗 = 上三 + 下二）。
 */
function gridSplit(leaves: HTMLDivElement[]): SplitTree {
  const cols = Math.ceil(Math.sqrt(leaves.length));
  const rows: HTMLDivElement[][] = [];
  for (let i = 0; i < leaves.length; i += cols) rows.push(leaves.slice(i, i + cols));
  return rowsSplit(rows);
}

/**
 * dwindle：折半阶梯螺旋，每个后续窗口拿走剩余区域的一半，方向逐级交替。
 * 首刀取竖切（上下）：横向爆炸视图下形成「上满宽 → 下二分 → 右下再二分」的阶梯，
 * 与 master 的「左大 + 右竖排」在小窗口数下也能一眼区分。
 */
function dwindleSplit(leaves: HTMLDivElement[], dir: SplitDir): SplitTree {
  if (leaves.length <= 1) return { tile: leaves[0] };
  const rest = dwindleSplit(leaves.slice(1), dir === "row" ? "col" : "row");
  return { dir, ratio: 0.5, children: [{ tile: leaves[0] }, rest] };
}

/** 把 split 树渲染成嵌套 flex 容器；中缝 gutter 独立可拖拽 */
function renderSplitTree(node: SplitTree, parent: HTMLElement, gutterColl: HTMLDivElement[]) {
  if ("tile" in node) {
    parent.appendChild(node.tile);
    return;
  }
  const wrap = document.createElement("div");
  wrap.className = "explode-split";
  wrap.style.flexDirection = node.dir === "row" ? "row" : "column";
  wrap.style.flex = "1 1 0%";
  wrap.style.minWidth = "0";
  wrap.style.minHeight = "0";
  wrap.style.position = "relative";
  parent.appendChild(wrap);
  // 左右/上下两个子容器（leaf 或嵌套 split），各自 flex 分配
  const a = document.createElement("div");
  a.className = "explode-split-child";
  a.style.flex = `${node.ratio} 1 0%`;
  a.style.minWidth = "0";
  a.style.minHeight = "0";
  a.style.display = "flex";
  const b = document.createElement("div");
  b.className = "explode-split-child";
  b.style.flex = `${1 - node.ratio} 1 0%`;
  b.style.minWidth = "0";
  b.style.minHeight = "0";
  b.style.display = "flex";
  wrap.append(a, b);
  // 中缝 gutter：绝对定位在 a/b 交界，是唯一可拖点（调两侧比例，总量守恒）
  const g = document.createElement("div");
  g.className = `explode-gutter gutter-${node.dir}`;
  g.style.position = "absolute";
  if (node.dir === "row") {
    g.style.top = "0";
    g.style.bottom = "0";
    g.style.left = `${node.ratio * 100}%`;
    g.style.marginLeft = "0";
  } else {
    g.style.left = "0";
    g.style.right = "0";
    g.style.top = `${node.ratio * 100}%`;
    g.style.marginTop = "0";
  }
  wrap.appendChild(g);
  wireSplitGutter(g, node, a, b);
  gutterColl.push(g);
  renderSplitTree(node.children[0], a, gutterColl);
  renderSplitTree(node.children[1], b, gutterColl);
}

/** 中缝 gutter 拖拽：调整当前 split 的 ratio；两侧子容器随动、总量守恒、不重叠 */
function wireSplitGutter(g: HTMLElement, node: SplitNode, a: HTMLElement, b: HTMLElement) {
  g.addEventListener("pointerdown", (e) => {
    e.preventDefault();
    e.stopPropagation();
    if (e.button !== 0) return;
    const wrap = g.parentElement as HTMLElement;
    const rect = wrap.getBoundingClientRect();
    if (rect.width < 2 || rect.height < 2) return;
    const startX = e.clientX, startY = e.clientY;
    const startRatio = node.ratio;
    g.setPointerCapture(e.pointerId);
    const main = (ev: PointerEvent) => {
      // 增量换算：row 用水平位移，col 用垂直位移；结果夹在 [0.12, 0.88] 防相邻块过度压缩
      const delta = node.dir === "row"
        ? (ev.clientX - startX) / rect.width
        : (ev.clientY - startY) / rect.height;
      const nr = Math.max(0.12, Math.min(0.88, startRatio + delta));
      node.ratio = nr;
      a.style.flex = `${nr} 1 0%`;
      b.style.flex = `${1 - nr} 1 0%`;
      if (node.dir === "row") g.style.left = `${nr * 100}%`;
      else g.style.top = `${nr * 100}%`;
    };
    const up = () => {
      g.removeEventListener("pointermove", main);
      g.removeEventListener("pointerup", up);
      g.removeEventListener("pointercancel", up);
    };
    g.addEventListener("pointermove", main);
    g.addEventListener("pointerup", up);
    g.addEventListener("pointercancel", up);
  });
}

/** 部署爆炸视图平铺布局（初始），挂到 explode-grid */
function applyExplodeLayout() {
  if (!explodeGrid) return;
  explodeGrid.replaceChildren();
  gutterColl = [];
  if (explodeTiles.length === 0) return; // 无已连接会话：不渲染任何 tile（改 split 树时 leaves 可能是空）
  const leaves = explodeTiles.map((t) => t.tileEl);
  const tree = buildSplitTree(leaves.length, currentSettings.explodeLayout, leaves);
  renderSplitTree(tree, explodeGrid, gutterColl);
}

function withinTile(tile: HTMLElement, x: number, y: number): boolean {
  const r = tile.getBoundingClientRect();
  return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom;
}

function wireExplodeDrag(tile: HTMLDivElement) {
  const head = tile.querySelector<HTMLElement>(".explode-tile-head");
  if (!head) return;

  // ── 拖拽重排：pointer 捕获，实时按落点换位（hyprland 风格，绕开 WebView2 HTML5 DnD 光标禁止）──
  let dragging = false;
  head.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    const ti = explodeTiles.findIndex((t) => t.tileEl === tile);
    if (ti < 0) return;
    dragging = true;
    tile.classList.add("dragging");
    head.setPointerCapture(e.pointerId);
    e.preventDefault();
  });
  head.addEventListener("pointermove", (e) => {
    if (!dragging) return;
    const target = explodeTiles.find((t) => t.tileEl !== tile && withinTile(t.tileEl, e.clientX, e.clientY));
    for (const t of explodeTiles) t.tileEl.classList.remove("drop-hover");
    if (!target) return;
    const from = explodeTiles.findIndex((t) => t.tileEl === tile);
    const to = explodeTiles.findIndex((t) => t.tileEl === target.tileEl);
    if (from < 0 || to < 0 || from === to) return;
    const [moved] = explodeTiles.splice(from, 1);
    explodeTiles.splice(to, 0, moved);
    // 重建 split 树（tile 现在嵌在嵌套 .explode-split-child 容器里，非 grid 顶层直接子节点）
    applyExplodeLayout();
  });
  head.addEventListener("pointerup", () => {
    if (!dragging) return;
    dragging = false;
    tile.classList.remove("dragging");
    for (const t of explodeTiles) t.tileEl.classList.remove("drop-hover");
  });
  head.addEventListener("pointercancel", () => {
    dragging = false;
    tile.classList.remove("dragging");
    for (const t of explodeTiles) t.tileEl.classList.remove("drop-hover");
  });
}

function openExplode() {
  if (explodeOpen) return;
  const grid = document.getElementById("explode-grid");
  const overlay = document.getElementById("explode-overlay");
  if (!grid || !overlay) return;
  explodeGrid = grid;
  explodeTiles = collectExplodeTiles();
  grid.replaceChildren();
  const hint = document.getElementById("explode-hint");
  if (hint) {
    hint.textContent = explodeTiles.length ? t("explode.hintDrag") : t("explode.hintNone");
  }
  explodeTiles.forEach((et) => {
    const tile = et.tileEl;
    tile.className = "explode-tile";
    // 标题头：可拖拽手柄
    const head = document.createElement("div");
    head.className = "explode-tile-head";
    head.draggable = true;
    const name = document.createElement("span");
    name.className = "explode-tile-name";
    const s = sessions.get(et.sid);
    name.textContent = s ? tabTitle(s) : et.sid;
    const live = document.createElement("span");
    live.className = "explode-tile-live";
    live.textContent = "●";
    live.title = t("explode.live");
    head.append(name, live);
    // 主体：会话收发/终端 page section
    const body = document.createElement("div");
    body.className = "explode-tile-body";
    et.pageEl.classList.remove("hidden");
    body.appendChild(et.pageEl);
    tile.append(head, body);
    wireExplodeDrag(tile);
  });
  // tile 由 split 树挂载（applyExplodeLayout 内 renderSplitTree 分配到嵌套容器）
  applyExplodeLayout();
  // 屏蔽多余 UI：藏标题栏与主会话区，露出覆盖层
  document.getElementById("titlebar")?.classList.add("hidden");
  document.getElementById("session-root")?.classList.add("hidden");
  // decorations:false 自绘窗口，可拖/缩放区集中在标题栏；标题栏被隐藏后窗口即失去拖动缩放。
  // 给爆炸视图顶栏的可拖元素补 drag-region，窗口在爆炸视图下仍能移动/调整大小。
  // 注意：Tauri drag-region 走 closest('[data-tauri-drag-region]')，绝不能加在 #explode-close 祖先上
  // （会把点击截成拖拽→关闭按钮失效）。只加 title / spacer / hint 三个空白元素。
  // 它们分别是 id/class：explode-title、explode-hint 是 id，explode-spacer 是 class——选择器必须区分。
  // close 按钮保持在 region 之外，仍可点。
  document.querySelectorAll("#explode-topbar .explode-spacer, #explode-topbar #explode-hint, #explode-topbar #explode-title").forEach((el) => {
    const h = el as HTMLElement;
    h.setAttribute("data-tauri-drag-region", "");
    h.style.userSelect = "none";
  });
  // 窗口控制按钮(最小化/最大化/关闭)原本在标题栏，标题栏被隐藏后即失效；
  // 把 #win-controls 整体搬进爆炸视图顶栏，保持最小化/最大化/关闭可用，关闭时再送回标题栏。
  // 用 insertBefore 记录原始位置，避免依赖 titlebar 子节点顺序。
  const winCtlEl = document.getElementById("win-controls");
  const explodeTopbar = document.getElementById("explode-topbar");
  if (winCtlEl && explodeTopbar) {
    winCtlAnchor = winCtlEl.nextSibling;
    explodeTopbar.appendChild(winCtlEl);
  }
  overlay.classList.remove("hidden");
  explodeOpen = true;
}

function closeExplode() {
  if (!explodeOpen) return;
  for (const t of explodeTiles) {
    const s = sessions.get(t.sid);
    if (s) {
      const pages = s.el.querySelector<HTMLElement>("#pages");
      if (pages) pages.appendChild(t.pageEl);
      s.switchPage(s.currentPage); // 恢复该会话页面显隐
    }
    t.tileEl.remove();
  }
  explodeTiles = [];
  document.getElementById("titlebar")?.classList.remove("hidden");
  document.getElementById("session-root")?.classList.remove("hidden");
  // 把搬进爆炸视图顶栏的窗口控制按钮送回标题栏原位（下次打开爆炸视图再搬走）
  const winCtl = document.getElementById("win-controls");
  const titlebar = document.getElementById("titlebar");
  if (winCtl && titlebar) {
    titlebar.insertBefore(winCtl, winCtlAnchor);
  }
  document.getElementById("explode-overlay")?.classList.add("hidden");
  explodeOpen = false;
}

document.getElementById("explode-close")?.addEventListener("click", () => closeExplode());
window.addEventListener("keydown", (e) => {
  if (e.key === "Escape" && explodeOpen) closeExplode();
});

// 顶栏右键 → 爆炸视图入口（避开按钮/标签格）
{
  const tb = document.getElementById("titlebar");
  if (tb) {
    tb.addEventListener("contextmenu", (e) => {
      if (e.shiftKey) return; // 保留原生菜单调试
      const tv = e.target as HTMLElement;
      if (tv.closest("button") || tv.closest(".tab")) return;
      e.preventDefault();
      e.stopPropagation();
      openContextMenu(
        [
          {
            label: t("explode.open"),
            hint: t("explode.open.hint"),
            action: () => openExplode(),
          },
        ],
        e.clientX,
        e.clientY,
      );
    });
  }
}

// ── 标签栏按钮 / 新建 ──
document.getElementById("tab-new")?.addEventListener("click", () => newTab());

// ── 标签条横滚：标签溢出时，把垂直滚轮转为左右滚动，滚到被遮挡的标签 ──
{
  const strip = document.getElementById("tabstrip");
  strip?.addEventListener(
    "wheel",
    (e: WheelEvent) => {
      // 仅当标签条确实横向可滚（内容溢出）时才劫持，避免干扰页面其他纵向滚动
      if (strip.scrollWidth <= strip.clientWidth + 1) return;
      if (Math.abs(e.deltaX) > Math.abs(e.deltaY)) return; // 原生横向滚轮不干预
      e.preventDefault();
      strip.scrollLeft += (e.deltaMode === 1 ? e.deltaY * 16 : e.deltaY) + e.deltaX;
    },
    { passive: false },
  );
}

// ── 外链打开逻辑──桌面 Tauri WebView 默认不响应 target=_blank 的 <a>，需经 opener
//    插件调系统浏览器（桌面：默认浏览器；移动端：对应 intent）。浏览器/演示模式走 window.open。
//    用 document 级事件委托，覆盖每个会话克隆出的「关于页」项目主页链接。 https/http 才拦。 */
document.addEventListener("click", (e) => {
  const a = (e.target as HTMLElement).closest?.("a[href]");
  if (!a) return;
  const href = (a.getAttribute("href") || "").trim();
  if (!/^https?:\/\//i.test(href)) return;
  e.preventDefault();
  if (IS_TAURI) void openExternal(href);
  else window.open(href, "_blank", "noopener");
});

// ── 标题栏静态标签（win-* 按钮 title 等）按当前语言落地 ──
{
  const titlebar = document.getElementById("titlebar");
  if (titlebar) applyStaticI18n(titlebar);
}

// ── 键盘快捷键：Ctrl+T 新建 / Ctrl+W 关闭 / Ctrl+Tab 切换 ──
window.addEventListener("keydown", (e) => {
  if (!(e.ctrlKey || e.metaKey)) return;
  const k = e.key.toLowerCase();
  if (k === "t") {
    e.preventDefault();
    newTab();
  } else if (k === "w" && !e.shiftKey) {
    e.preventDefault();
    closeTabById(activeId);
  } else if (e.key === "Tab") {
    e.preventDefault();
    cycleTab(e.shiftKey ? -1 : 1);
  } else if (k === "f") {
    // Ctrl+F：收发页的查找栏。preventDefault 拦掉 WebView2 内建查找条
    // （WebView2 侧已同时关闭浏览器加速键，双保险）。
    // 终端页**不接管** Ctrl+F —— 终端直通远端，远端 shell 的 Ctrl+F 有真实用途
    // （readline 的 forward-char、vim 翻页等），必须原样发给远端；
    // 终端页的查找条常驻在工具条上，纯鼠标操作，不需要快捷键。
    if (sessions.get(activeId)?.currentPage === "terminal") return;
    e.preventDefault();
    sessions.get(activeId)?.openFind();
  }
});

// Esc：任一会话的查找栏开着就收起（优先于爆炸视图的 Esc 退出）。
// 终端页的查找条常驻、不需要 Esc（终端自身的 Esc 要直通远端），故不在此处理。
window.addEventListener("keydown", (e) => {
  if (e.key !== "Escape") return;
  const s = sessions.get(activeId);
  if (s?.findOpen) {
    e.preventDefault();
    e.stopPropagation();
    s.closeFind();
  }
});

// ── 自绘标题栏：最小化 / 最大化 / 关闭（Tauri 权限已在 capabilities 开启）──
if (IS_TAURI) {
  void import("@tauri-apps/api/window").then(({ getCurrentWindow, availableMonitors }) => {
    const win = getCurrentWindow();
    document.getElementById("win-min")?.addEventListener("click", () => void win.minimize());
    document.getElementById("win-max")?.addEventListener("click", () => void win.toggleMaximize());
    document.getElementById("win-close")?.addEventListener("click", () => void win.close());
    // 捕获中关闭程序：先确认再退（防止丢失未保存的捕获数据）
    let closing = false; // 处理中标志，防 async 决策期间重复点击弹二次确认
    void (async () => {
      const { confirm } = await import("@tauri-apps/plugin-dialog");
      void win.onCloseRequested(async (event) => {
        if (closing) {
          event.preventDefault(); // 已在处理流程中：再拦一次，别弹第二个确认
          return;
        }
        closing = true;
        event.preventDefault(); // 一律先拦截，再异步判定（防 await 期间窗口已关）
        try {
          if (!(await anyCapturing())) {
            await win.destroy(); // 未在捕获：destroy 直接关（不重入 onCloseRequested，无死锁）
            return;
          }
          const ok = await confirm("正在捕获中，关闭将丢失未保存的捕获数据。确定要关闭吗？", {
            title: "确认关闭",
            okLabel: "关闭",
            cancelLabel: "取消",
          });
          if (ok) {
            await win.destroy(); // 确认：destroy 直接关（不再触发 closeRequested，规避 close() 重入不生效）
          }
        } finally {
          closing = false;
        }
      });
    })();
    void win.isMaximized().then((m) => document.getElementById("win-max")?.classList.toggle("maxed", m));
    void win.onResized(() => {
      void win.isMaximized().then((m) => document.getElementById("win-max")?.classList.toggle("maxed", m));
      scheduleSaveWindowState();
    });
    void win.onMoved(() => {
      scheduleSaveWindowState();
    });

    // ── 记忆与恢复上次关闭时的窗口尺寸和位置 ──
    const WINDOW_STATE_KEY = "maxcom_window_state";
    interface WindowState {
      x: number;
      y: number;
      width: number;
      height: number;
      maximized: boolean;
    }

    let saveTimer: ReturnType<typeof setTimeout> | null = null;
    function scheduleSaveWindowState() {
      if (!currentSettings.rememberWindowState) return;
      if (saveTimer) clearTimeout(saveTimer);
      saveTimer = setTimeout(() => {
        void (async () => {
          try {
            const maxed = await win.isMaximized();
            if (maxed) {
              const raw = localStorage.getItem(WINDOW_STATE_KEY);
              const prev: Partial<WindowState> = raw ? JSON.parse(raw) : {};
              localStorage.setItem(WINDOW_STATE_KEY, JSON.stringify({ ...prev, maximized: true }));
              return;
            }
            const pos = await win.outerPosition();
            const size = await win.outerSize();
            if (size.width > 100 && size.height > 100) {
              const state: WindowState = {
                x: pos.x,
                y: pos.y,
                width: size.width,
                height: size.height,
                maximized: false,
              };
              localStorage.setItem(WINDOW_STATE_KEY, JSON.stringify(state));
            }
          } catch {
            // 忽略读取或保存失败
          }
        })();
      }, 300);
    }

    // 启动时恢复窗口位置与尺寸
    void (async () => {
      try {
        if (!currentSettings.rememberWindowState) return;
        const raw = localStorage.getItem(WINDOW_STATE_KEY);
        if (!raw) return;
        const saved = JSON.parse(raw) as Partial<WindowState>;
        if (
          typeof saved.width === "number" &&
          typeof saved.height === "number" &&
          typeof saved.x === "number" &&
          typeof saved.y === "number" &&
          saved.width >= 300 &&
          saved.height >= 200
        ) {
          const monitors = await availableMonitors();
          const isVisibleOnAnyMonitor = monitors.some((m: any) => {
            const mx = m.position.x;
            const my = m.position.y;
            const mw = m.size.width;
            const mh = m.size.height;
            return (
              saved.x! + saved.width! > mx + 100 &&
              saved.x! < mx + mw - 100 &&
              saved.y! + saved.height! > my + 100 &&
              saved.y! < my + mh - 100
            );
          });
          if (isVisibleOnAnyMonitor || monitors.length === 0) {
            const { PhysicalPosition, PhysicalSize } = await import("@tauri-apps/api/dpi");
            await win.setSize(new PhysicalSize(saved.width, saved.height));
            await win.setPosition(new PhysicalPosition(saved.x, saved.y));
          }
        }
        if (saved.maximized) {
          await win.maximize();
        }
      } catch {
        // 恢复失败则采用默认布局
      }
    })();
  });
} else {
  document.getElementById("win-controls")?.classList.add("hidden");
}

// ── 全局右键菜单（绘图导出等）；Shift+右键保留原生菜单调试 ──
window.addEventListener("contextmenu", (e) => {
  const me = e as MouseEvent;
  if (me.shiftKey) return;
  me.preventDefault();
  const tv = me.target as HTMLElement;
  if (tv instanceof HTMLInputElement || tv instanceof HTMLTextAreaElement) tv.focus();
  const items: CtxItem[] = [];
  const S = sessions.get(activeId);
  // 终端页：右键走 xterm 选区/粘贴（xterm 内部选区不是 DOM 选区，commonEditItems 识别不到，
  // 且粘贴应经 onData 发往端口而非改 input 值）
  if (S && S.currentPage === "terminal" && tv.closest?.(".term-host")) {
    const tpage = S.terminalPage;
    items.push({
      label: t("ctx.copy"),
      enabled: !!tpage && tpage.getSelectionText().length > 0,
      action: () => {
        const text = tpage?.getSelectionText();
        if (text) void navigator.clipboard.writeText(text);
      },
    });
    items.push({
      label: t("ctx.paste"),
      hint: t("ctx.paste.hint"),
      action: () =>
        void navigator.clipboard
          .readText()
          .then((text) => tpage?.pasteTerm(text))
          .catch(() => {}),
    });
    items.push({ label: t("ctx.selectAll"), action: () => tpage?.selectAllTerm() });
  } else {
    if (S && S.currentPage === "plot") {
      const cell = tv.closest?.(".plot-cell") as HTMLElement | null;
      if (cell) {
        const chAttr = cell.dataset.ch;
        items.push({
          label: t("ctx.copyPng"),
          hint: t("ctx.copyPng.hint"),
          action: () => S.plotPage.copyChartPng(chAttr === undefined ? null : Number(chAttr)),
        });
        items.push({
          label: t("ctx.exportCsv"),
          hint: chAttr === undefined ? t("ctx.exportCsv.all") : t("ctx.exportCsv.ch", { n: Number(chAttr) + 1 }),
          action: () => S.plotPage.exportCsv(chAttr === undefined ? null : Number(chAttr)),
        });
        items.push({ sep: true });
      } else if (tv.closest?.("#plot-bars") || tv.closest?.("#plot-holder")) {
        items.push({
          label: t("ctx.exportCsv"),
          hint: t("ctx.exportCsv.all"),
          action: () => S.plotPage.exportCsv(null),
        });
        items.push({ sep: true });
      }
    }
    items.push(...commonEditItems());
  }
  // 顶置弹出接收窗口（收发页/终端页右键）：独立置顶小窗实时显示本会话接收区
  if (S && S.connected && (S.currentPage === "terminal" || S.currentPage === "logview")) {
    items.push({ sep: true });
    items.push({
      label: t("ctx.popupReceive"),
      hint: t("ctx.popupReceive.hint"),
      action: () => void openPopupWindow(S.id, S.currentPage === "terminal" ? "terminal" : "logview"),
    });
  }
  openContextMenu(items, me.clientX, me.clientY);
});
if (!import.meta.env.DEV) {
  window.addEventListener("keydown", (e) => {
    if (e.key === "F5" || ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key.toLowerCase() === "r")) {
      e.preventDefault();
    }
  });
}

// ── 启动：恢复持久化标签页（无存档则开一张默认页）──
{
  let store: TabStore | null = null;
  try {
    store = JSON.parse(localStorage.getItem(TABS_KEY) ?? "null") as TabStore | null;
  } catch {
    /* 坏档忽略 */
  }
  const seen = new Set<string>();
  let first = "";
  if (store?.tabs?.length) {
    for (const t of store.tabs.slice(0, MAX_TABS)) {
      if (!t || typeof t.id !== "string" || !t.id || seen.has(t.id)) continue;
      seen.add(t.id);
      const snap = t.snap && typeof t.snap === "object" ? (t.snap as Record<string, string>) : {};
      const name = typeof t.name === "string" && t.name ? t.name : null;
      const s = createSession(name, snap, t.id);
      if (!first) first = s.id;
    }
  }
  if (!sessions.size) first = createSession(null).id;
  activate(store?.active && sessions.has(store.active) ? store.active : first);
  applySettingsToAll();

  // MCP 开关与端口由前端持久化（与窗口尺寸记忆同一模式）：启动时把上次的选择同步给后端。
  // 后端 setup 时已按默认（或环境变量）拉起，这里负责把「用户上次改了端口/关掉了」落实下去，
  // 并顺手在「上次启动失败」时借这次同步重试一次。
  void (async () => {
    const info = await mcpStatus();
    if (!info) {
      applyMcpStatusToAll(null);
      return;
    }
    // 端口先对齐（被环境变量锁定时不下发，否则会把用户的设置变成"看起来生效了其实没生效"）
    let cur = info;
    if (!info.port_locked_by_env && info.requested_port !== currentSettings.mcpPort) {
      cur = (await mcpSetPort(currentSettings.mcpPort)) ?? info;
    }
    const want = currentSettings.mcpEnabled ?? true;
    applyMcpStatusToAll(cur.enabled === want ? cur : await mcpSetEnabled(want));
  })();
}

// 初始化完成标记（smoke 测试断言用）
(window as unknown as { __MAXCOM_READY__?: boolean }).__MAXCOM_READY__ = true;

// 测试/调试钩子：暴露当前活动会话，供回归脚本读取查找内部状态（生产无副作用）
(window as unknown as { __MAXCOM_DEBUG__?: () => unknown }).__MAXCOM_DEBUG__ = () => {
  const s = sessions.get(activeId);
  if (!s) return null;
  return {
    page: s.currentPage,
    findOpen: s.findOpen,
    findQuery: s.findQuery,
    lineCount: s.logViewPage.lineCount,
    findMatches: [...s.logViewPage.findMatches],
    findCurrent: s.logViewPage.findCurrent,
  };
};

// 终端查找探针：jsdom 里 mock 不产生终端字节（缓冲为空），回归脚本用它在真实
// Terminal 实例上造数据并读回查找状态 —— 这是唯一能验证「终端查找真的命中」的入口。
// 只读 + 写入终端缓冲，不触碰任何业务状态。
(window as unknown as { __MAXCOM_TERM_PROBE__?: (op: string, arg?: string) => unknown }).__MAXCOM_TERM_PROBE__ = (
  op: string,
  arg?: string,
) => {
  const s = sessions.get(activeId);
  if (!s) return null;
  const p = s.terminalPage;
  if (op === "write") {
    p.debugWrite(arg ?? "");
    return true;
  }
  if (op === "state") return p.debugFindState();
  return null;
};

// MCP 卡片状态探针（仅回归/调试用）：jsdom 里演示后端不会返回「端口被占用后自增」这类状态，
// 用它把指定状态喂给卡片渲染路径，覆盖"实际端口 ≠ 请求端口"的提示分支。
// 只重渲染设置页那张卡，不触碰会话/链路等业务状态（与 __MAXCOM_TERM_PROBE__ 同类）。
(window as unknown as { __MAXCOM_MCP_STATUS__?: (s: McpStatus) => void }).__MAXCOM_MCP_STATUS__ = (s) =>
  applyMcpStatusToAll(s);

// 统计表探针（仅回归/调试用）：jsdom 里的演示后端不产生通道指标，回归脚本靠它喂一条快照
// 再读回表格文本 —— 这是验证「设置页改的数值格式真的落到统计表上」的唯一入口。
// 只重渲染统计表，不触碰连接/链路等业务状态（与 __MAXCOM_TERM_PROBE__ 同类）。
(window as unknown as { __MAXCOM_STATS_PROBE__?: (snap?: unknown) => unknown }).__MAXCOM_STATS_PROBE__ = (
  snap?: unknown,
) => {
  const s = sessions.get(activeId);
  if (!s) return null;
  if (snap) s.statsPage.updateChannels(snap as PlotSnapshotDto);
  return [...s.el.querySelectorAll<HTMLTableRowElement>("#ch-metrics tbody tr")].map((tr) =>
    [...tr.children].map((td) => td.textContent ?? ""),
  );
};

// 启动页淡出移除（HTML 内联元素，零依赖首帧即显）
{
  const splash = document.querySelector<HTMLElement>("#splash");
  if (splash) {
    splash.style.transition = "opacity .25s ease";
    splash.style.opacity = "0";
    window.setTimeout(() => splash.remove(), 280);
  }
}
