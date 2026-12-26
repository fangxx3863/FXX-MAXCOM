// MAXCOM 前端外壳：多标签页会话管理（每标签=独立串口/TCP 会话）+ 自绘标题栏 +
// 标签持久化（Notepad++ 式恢复）。单会话逻辑整体封装在 SessionApp；
// 标签栏/持久化/事件路由由模块级 TabManager 承担。
import { DESK, savedLayout, type LayoutId } from "./skin";
import { t, getLang, persistLang, applyStaticI18n, type Lang } from "./i18n";
import { type SessionOptionsDto, IS_TAURI, IS_MOBILE, makeApi, closeSession, transferRunning, setActiveSession, onRaw, onEntries, onState, onOptions, pickSavePath, listProbes, listChips, listUsbDevices, listHidDevices, saveTextFile, openPopupWindow, terminalPopupOpen, mcpStatus, mcpSetEnabled, mcpSetPort } from "./api";
import { defaultPort, formatRttAddress, isUserPort, parsePort, parseHexAddress, portAfterKindSwitch, hidConfig, hidDeviceKey, matchDeviceKey, parseBaud, parseDeviceKey, usbDeviceKey } from "./connform";
import type { ConnConfig, ConnKind, ConnPhase, ConnState, HidDeviceInfo, McpStatus, PlotSnapshotDto, PortInfo, StatsSnapshot, UsbDeviceInfo } from "./types";
import { DEFAULT_NUM_FMT, NUM_FMT_LIMITS, clampDigits, formatNumber, isNumFmtMode, normalizeNumFmt, type NumFmt, type NumFmtDigits, type NumFmtMode } from "./numfmt";
import { closeDropdown, createDropdown, type DropdownHandle } from "./dropdown";
import { setDeviceItems } from "./devicelist";
import { flattenChips, withAuto } from "./chips";
import { openContextMenu, commonEditItems, writeClipboard, type CtxItem } from "./contextmenu";
import { engineText, labelText } from "./enginetext";
import { clampInput } from "./numinput";
import { applyIcons, iconEl } from "./icons";
import { applyTheme, buildThemeGrid, markTheme, onSystemThemeChange, terminalTheme, wireThemeButton } from "./theme";
import { viewH, viewW } from "./viewport";
import { buildSplitTree, renderSplitTree, type ExplodeLayout } from "./tiling";
import { Desk, hexBad } from "./desk/session";
import { mountDesk, TOOL_GROUPS, wireShell, type Shell } from "./desk/shell";
import { modbusView } from "./desk/modbus";
import { createSegment } from "./desk/segment";
import { refreshInk } from "./desk/ink";
import { ui } from "./desk/state";
import { openUrl as openExternal } from "@tauri-apps/plugin-opener";
import { TerminalPage } from "./pages/terminal";
import { LogViewPage } from "./pages/logview";
import { PlotPage } from "./pages/plot";
import { PlotControls } from "./plotcontrols";
import type { MockPlot } from "./mockplot";
import { StatsPage } from "./pages/stats";
import { FlashPage, type FlashRunConfig } from "./pages/flash";
import { RulesPanel, type RulesSnapshot } from "./pages/rules";
import { ProtocolPage } from "./pages/protocol";
import { ToolsPage } from "./pages/tools";
import { captureStem, downloadTextFile, resolveLogFmt, type CaptureLogFormat } from "./capture";

type PageId = "terminal" | "logview" | "plot" | "stats" | "flash" | "protocol" | "tools" | "settings";
const PAGES: readonly PageId[] = ["terminal", "logview", "plot", "stats", "flash", "protocol", "tools", "settings"];

interface MsRow {
  enabled: boolean;
  content: string;
  hex: boolean;
  delayMs: number;
}

// 爆炸视图布局类型（hyprland 风格平铺）
type ExplodeType = "terminal" | "logview";

// ── 设置（全局共享：字体/字号/配色跨标签一致）──
interface AppSettings {
  logSize: number;
  logFamily: string;
  termSize: number;
  theme: string;
  /** 用哪种界面：new 新版 / old 旧界面。改了要重新载入（switchLayout） */
  layout: LayoutId;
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
  termSize: DESK ? 13 : 14,
  theme: "dark",
  layout: "new",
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
function loadSettings(): AppSettings {
  try {
    const raw = JSON.parse(localStorage.getItem(SETTINGS_KEY) ?? "{}") as Partial<AppSettings>;
    const st = { ...DEFAULT_SETTINGS, ...raw, layout: savedLayout() };
    delete (st as { ui?: unknown }).ui; // 中间版本存过的尺寸样式，已经取消
    // 数值显示格式存的是「每模式一份位数」的对象：旧库没有这两个字段、或被手改成脏值时，
    // 统一在入口收敛一次，后面各处就能假定它合法（见 numfmt.normalizeNumFmt）
    const nf = normalizeNumFmt({ mode: st.numFmtMode, digits: st.numFmtDigits });
    st.numFmtMode = nf.mode;
    st.numFmtDigits = nf.digits;
    // 旧版本不拦越界值，存档里可能有；范围与设置页各输入框的 min / max 一致
    const within = (v: unknown, lo: number, hi: number, d: number) => (Number(v) ? Math.min(hi, Math.max(lo, Number(v))) : d);
    st.logSize = within(st.logSize, 9, 28, DEFAULT_SETTINGS.logSize);
    st.termSize = within(st.termSize, 8, 32, DEFAULT_SETTINGS.termSize);
    st.logPageRows = within(st.logPageRows, 50, 5000, DEFAULT_SETTINGS.logPageRows);
    return st;
  } catch {
    return { ...DEFAULT_SETTINGS };
  }
}
let currentSettings = loadSettings();
applyTheme(currentSettings.theme);

// 手机/平板 UA 时标记 <html data-platform=mobile>，供 styles.css 对移动端做
// 专属布局门控（桌面 UA 永不匹配，故不触发，桌面布局不受影响）。
if (IS_MOBILE) {
  document.documentElement.setAttribute("data-platform", "mobile");
}

// 跟随系统时监听系统深浅色变化（终端配色也要一起换）
onSystemThemeChange(() => {
  if (currentSettings.theme === "system") applySettingsToAll();
});

function deepCopy<T>(v: T): T {
  return JSON.parse(JSON.stringify(v)) as T;
}

/** 改按钮文字但保留图标：带 .btn-label 的按钮，图标与文字是兄弟元素 */
function setBtnLabel(btn: HTMLElement, text: string): void {
  (btn.querySelector<HTMLElement>(".btn-label") ?? btn).textContent = text;
}

// 新界面的页面结构在这里换进去，之后的流程两种界面相同
if (DESK) mountDesk();
// 图标先填进静态 DOM 再留档模板：后面每个标签页克隆出来就带图标，不会闪
applyIcons(document);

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
  if (DESK) {
    // 左栏窄，放不下的在末尾：COM 号写在最前面，说明里重复的去掉
    const rest = desc.replace(`(${dev})`, "").replace(/^USB-SERIAL (?=\S)/i, "").trim();
    return rest && rest.toLowerCase() !== dev.toLowerCase() ? `${dev} ${rest}` : dev;
  }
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
  // 复合设备有好几项同名，靠接口号与 usage 分辨
  const iface = d.interface_number >= 0 ? t("hid.iface", { n: String(d.interface_number) }) : "";
  const usage = d.usage_page ? `usage ${hex4(d.usage_page)}:${hex4(d.usage)}` : "";
  const part = [iface, usage].filter(Boolean).join(", ");
  return `${label}${sn}${part ? ` (${part})` : ""}`;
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

/** 与 styles.css「小窗口下的收发页」的两档条件一致；移动端另有布局 */
const smallWindow = () => !IS_MOBILE && window.matchMedia("(max-width: 900px), (max-height: 560px)").matches;
const lowWindow = () => !IS_MOBILE && window.matchMedia("(max-height: 460px)").matches;

// ══════════════════════════ 单个会话（一个标签页）══════════════════════════
export type { SessionApp };
class SessionApp {
  readonly id: string;
  readonly seqNo: number;
  customName: string | null;
  el: HTMLDivElement;
  /** 新界面里管这个会话怎么显示的那一半；旧界面没有 */
  desk: Desk | null = null;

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
  /** 链路正常但需要用户知道的状况 */
  linkNotice = "";

  currentPage: PageId = "logview";

  // ── 查找（Ctrl+F）──
  // 每个会话一份查找状态：切标签时各自保留自己的词与当前命中位置。
  /** 查找词（空 = 未开启查找） */
  findQuery = "";
  /** 当前查找栏是否展开 */
  findOpen = false;

  // 定时器
  timerHandle: number | null = null; // 定时发送
  private msLoopRun = 0; // 多字符串循环的当前编号，见 runMsLoop
  private hintTimer: number | null = null;
  private notice: { msg: string; isError: boolean } | null = null; // 尚未收起的提示
  private quickFilterTimer: number | null = null;
  /** 查找输入去抖（长日志下每键一次全量扫描） */
  private findInputTimer: number | null = null;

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
  plotControls!: PlotControls;

  historyIdx = -1;
  msRows: MsRow[];
  /** 开启 HEX 显示前用户选的分包方式：关闭 HEX 后恢复。null=未处于 HEX 锁定时 */
  private hexPreSplit: string | null = null;

  /** 本会话的收发/终端 page 容器（爆炸视图会把它们移出 this.el，缓存后 q() 仍可回退查找） */
  pageEls: HTMLElement[] = [];
  /** 日志捕获的开始时刻（进行中非 null），用于默认文件名 */
  private logCaptureStart: number | null = null;
  private savingLog = false;

  /** 是否正在捕获日志（供关闭确认等模块级判断） */
  get isLogCapturing(): boolean {
    return this.logCaptureStart !== null;
  }
  /** 正在捕获时已有多少行 / 多少字节；没在捕获为 null */
  capLog: number | null = null;
  capBin: number | null = null;

  /**
   * 定时发送正在发的内容：开始那一刻从输入框记下来，之后怎么改输入框都不影响它，
   * 用户自己发送一次才换成新的。以前每次到点都重新读输入框，改到一半的内容会被发出去。
   */
  timed: { content: string; mode: string } | null = null;
  private staleTold = false;
  /** 正在发的文件；stop 由新界面的「停止」置上 */
  fileJob: { name: string; pct: number; stop: boolean } | null = null;
  /** 多字符串循环此刻发到哪一条 */
  private msNow: MsRow | null = null;

  constructor(id: string, name: string | null, snap?: Record<string, string>) {
    this.id = id;
    this.seqNo = ++tabCounter;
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
    this.pageEls = Array.from(this.el.querySelectorAll<HTMLElement>(DESK ? ".page, .tips, #send-panel" : ".page"));
    this.wireLogBar();
    if (!DESK) this.wirePanels();
    this.wireSendArea();
    this.wireMultistr();
    this.plotControls = new PlotControls(this.q("#page-plot"), this.plotPage, this.api, DESK ? this.el : undefined);
    this.applySettingsInputs(currentSettings);
    this.applyMcpStatus(lastMcpStatus);
    this.syncDirMark();
    if (DESK) {
      this.desk = new Desk(this);
      this.desk.showPages();
      this.renderConnUI();
    }

    rootEl.appendChild(this.el);

    if (snap) this.applySnapshot(snap);
    else this.plotControls.push(); // 新标签页没有可恢复的设置；引擎没有格式就不解析，MCP 直接连上时会丢掉开头的数据
    void this.refreshPorts();
  }

  q<T extends HTMLElement>(sel: string): T {
    const inRoot = this.el.querySelector<T>(sel);
    if (inRoot) return inRoot;
    // 爆炸视图会把本会话 .page（含 send-input / log-view / 控制条）移出 this.el，
    // 此时 this.el.querySelector 返回 null，导致发送/数据更新等二次查询失效。
    // 回退到捕获的 .page 容器内查找，移动后 q() 仍能命中。
    for (const p of this.pageEls) {
      const n = p.matches(sel) ? (p as unknown as T) : p.querySelector<T>(sel);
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
        if (DESK) return; // 新界面：改了参数先标出来，点「重连」才生效
        // 已连接时改波特率 → 自动断开并按新波特率重连（无需手动断开再连）
        if (this.connected && this.connKind === "serial" && this.baudRate() !== null) {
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
    this.usbDeviceDd = createDropdown({
      items: [],
      placeholder: t("conn.usb.placeholder"),
      width: 260,
      onChange: () => {
        this.usbIfaceDd.setValue(""); // 接口号属于原来那台设备
        this.setUsbIfaceItems();
      },
    });
    this.q("#usb-device-dd").replaceWith(this.usbDeviceDd.el);
    // replaceWith 会丢掉 placeholder 上的 usb-only/hidden class，必须补回（syncConnTypeUI 靠它显隐）
    this.usbDeviceDd.el.classList.add("usb-only", "hidden");
    this.usbIfaceDd = createDropdown({ items: [], placeholder: t("conn.usbIface.placeholder"), width: 150 });
    this.q("#usb-iface-dd").replaceWith(this.usbIfaceDd.el);
    this.usbIfaceDd.el.classList.add("usb-only", "hidden");
    this.q("#refresh-usb").addEventListener("click", () => void this.refreshUsbDevices());

    // ── HID 设备枚举 ──
    this.hidDeviceDd = createDropdown({ items: [], placeholder: t("conn.hid.placeholder"), width: 260 });
    this.q("#hid-device-dd").replaceWith(this.hidDeviceDd.el);
    this.hidDeviceDd.el.classList.add("hid-only", "hidden");
    this.q("#refresh-hid").addEventListener("click", () => void this.refreshHidDevices());

    const mkin = (id: string, items: string[], initial: string, labels: Record<string, string> = {}): DropdownHandle => {
      const dd = createDropdown({ items: items.map((v) => ({ value: v, label: labels[v] ?? v })), value: initial });
      this.q(`#${id}-dd`).replaceWith(dd.el);
      return dd;
    };
    this.parityDd = mkin("parity", ["none", "even", "odd"], "none");
    this.databitsDd = mkin("databits", ["8", "7", "6", "5"], "8");
    this.stopbitsDd = mkin("stopbits", ["1", "2"], "1");
    this.flowctlDd = mkin("flowctl", ["none", "software(XON/XOFF)", "hardware(RTS/CTS)"], "none", DESK ? { none: t("desk.flow.none"), "software(XON/XOFF)": "XON/XOFF", "hardware(RTS/CTS)": "RTS/CTS" } : {});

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

    // 新界面的串口参数都在左栏里，没有这个弹出面板
    this.q("#more-serial")?.addEventListener("click", () => {
      this.q("#serial-setup").classList.toggle("hidden");
      this.placeSerialSetup();
    });
    this.q("#setup-ok")?.addEventListener("click", () => this.closeSerialSetup());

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

    this.q<HTMLInputElement>("#tcp-port").addEventListener("input", (e) => {
      const el = e.target as HTMLInputElement;
      // 清空 = 交还给默认值；「502e」这类读不出的内容 value 也是空，但不算清空
      this.portByUser = el.value.trim() !== "" || el.validity.badInput;
    });

    this.probeDd = createDropdown({
      items: [],
      placeholder: t("conn.probe.placeholder"),
      width: 150,
    });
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

  /** 窄窗口时把串口设置面板往左挪进屏内、矮窗口时限高；界面缩放下 rect 是放大后的尺寸，要除回来 */
  placeSerialSetup() {
    const pop = this.q("#serial-setup");
    if (!pop) return;
    pop.style.cssText = "";
    const r = pop.getBoundingClientRect();
    const k = r.width / pop.offsetWidth || 1;
    const over = r.right - (viewW() - 8);
    if (over > 0) pop.style.left = `${-over / k}px`;
    // 很矮的窗口：放不下就在面板里滚动。平时不设，里面的下拉列表才能伸到面板外
    const room = viewH() - 8 - r.top;
    if (r.height > room) pop.style.cssText += `max-height:${Math.max(80, room / k)}px;overflow-y:auto`;
  }

  /** 收起串口设置面板；at 给出点击位置时，点在面板或它的按钮上不算 */
  closeSerialSetup(at?: Element): boolean {
    const pop = this.q("#serial-setup");
    if (!pop || pop.classList.contains("hidden") || at?.closest(".serial-setup-wrap, .dd-popup")) return false; // 列表可能移到了面板外面
    pop.classList.add("hidden");
    return true;
  }

  async refreshProbes() {
    try {
      const probes = await listProbes();
      setDeviceItems(
        this.probeDd,
        "probe",
        probes.map((p) => ({
          value: p.selector,
          label: `${p.identifier} [${p.selector}]`,
        })),
      );
    } catch (e) {
      this.setHint(t("probe.enumerate.error", { e }));
    }
  }

  /** USB 设备下拉数据（winusb 传输），键见 usbDeviceKey */
  private usbDevs: UsbDeviceInfo[] = [];

  async refreshUsbDevices() {
    try {
      this.usbDevs = await listUsbDevices();
      const items = this.usbDevs.map((d) => ({
        value: usbDeviceKey(d),
        label: usbDeviceLabel(d),
      }));
      this.usbDeviceDd.setValue(matchDeviceKey(this.usbDeviceDd.value, items.map((i) => i.value)));
      setDeviceItems(this.usbDeviceDd, "usb", items);
      this.setUsbIfaceItems();
    } catch (e) {
      this.setHint(t("usb.enumerate.error", { e }));
    }
  }

  /** 按当前选中的 USB 设备刷新接口下拉（key = 接口号字符串，"" = 自动） */
  private setUsbIfaceItems() {
    const dev = this.usbDevs.find((d) => usbDeviceKey(d) === this.usbDeviceDd.value);
    const cur = this.usbIfaceDd.value;
    if (!dev || dev.interfaces.length === 0) {
      const items = [{ value: "", label: t("conn.usbIface.auto") }];
      if (!dev && cur) items.push({ value: cur, label: `${t("conn.usbIface.prefix")} ${cur}` }); // 设备没插上：选过的接口留着
      this.usbIfaceDd.setItems(items);
      return;
    }
    this.usbIfaceDd.setItems(
      dev.interfaces.map((i) => ({
        value: String(i.number),
        label: `${t("conn.usbIface.prefix")} ${i.number} (0x${i.class.toString(16).padStart(2, "0")})`,
      })),
    );
  }

  /** HID 设备下拉数据（hid 传输），键见 hidDeviceKey */
  async refreshHidDevices() {
    try {
      const devs = await listHidDevices();
      const items = devs.map((d) => ({
        value: hidDeviceKey(d),
        label: hidDeviceLabel(d),
      }));
      this.hidDeviceDd.setValue(matchDeviceKey(this.hidDeviceDd.value, items.map((i) => i.value)));
      setDeviceItems(this.hidDeviceDd, "hid", items);
    } catch (e) {
      this.setHint(t("hid.enumerate.error", { e }));
    }
  }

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
      setDeviceItems(this.portDd, "port", ports.map((p) => ({ value: p.device, label: formatPortLabel(p) })));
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
      portEl.value = portAfterKindSwitch(portEl.value, this.portByUser, kind);
      if (kind === "rtt") void this.refreshProbes();
      if (kind === "winusb") void this.refreshUsbDevices();
      if (kind === "hid") void this.refreshHidDevices();
    }
    this.syncConnTypeUI();
  }

  /** 端口框里的值是用户自己填的（或恢复出来的用户值）→ 切换类型时不得改写 */
  private portByUser = false;

  /** 当前类型是否为带远端终端的链路（需要同步窗口尺寸） */
  private isRemoteTerminal(): boolean {
    return this.connKind === "ssh" || this.connKind === "telnet";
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
    this.el.querySelectorAll<HTMLElement>(".net-only").forEach((el) => el.classList.toggle("hidden", !isNetwork));
    this.el.querySelectorAll<HTMLElement>(".ssh-only").forEach((el) => el.classList.toggle("hidden", !isSsh));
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
  isBusy(): boolean {
    return this.phase === "connecting" || this.phase === "reconnecting";
  }

  /** 断开 / 取消还没返回（没有在断开时为已完成） */
  private releasing: Promise<void> = Promise.resolve();
  /** 正在发起连接：期间的重复点击不理会 */
  opening = false;
  /** 每次断开 +1：排队等着的连接据此知道自己已被取消 */
  private linkTurn = 0;
  /** 收到过的状态事件数，见 syncConnState */
  private stateSeq = 0;

  async toggleConnect(forceConnect = false) {
    if (!sessions.has(this.id)) return; // 标签页已关：「烧录并运行」烧完才走到这里
    // 已连接 → 断开；连接中 / 自动重连中 → 「取消」。
    // 界面先变，不等握手返回（SSH 最长 20s），也要能掐断自动重连循环
    if (!forceConnect && (this.connected || this.isBusy())) {
      const busy = this.isBusy();
      this.linkTurn++;
      this.setConnPhase("disconnected");
      this.releasing = this.release(busy, this.releasing);
      return;
    }
    if (this.opening) return;
    this.opening = true;
    try {
      await this.openLink();
    } finally {
      this.opening = false;
      this.desk?.settled();
    }
  }

  private async release(cancel: boolean, prev: Promise<void>) {
    try {
      if (cancel) await this.api.cancelConnect(); // 掐掉进行中的连接尝试
      await this.api.disconnect(); // 断开会话，含自动重连循环
    } catch {
      /* 忽略：状态以随后的核对为准 */
    }
    await prev;
    if (!this.opening) await this.syncConnState(); // 有连接在排队时由它收尾核对
  }

  /** 按顶栏的设置连接；引擎里还有连接（刚点的断开没做完、MCP 建立的、换波特率）就先断开 */
  private async openLink() {
    const turn = this.linkTurn;
    if (this.connKind === "serial" && !this.portDd.value) await this.refreshPorts(); // 刚启动列表还没到，或刚插上还没刷新
    if (turn !== this.linkTurn) return; // 等待期间关了标签页
    const cfg = this.connConfig();
    if (!cfg) return;
    let backend = this.connected;
    this.desk?.connecting();
    // 立刻把按钮切成「取消 + 转圈」：connect 只是「开始连接」，结果经 state 事件回来
    // （连接失败也走事件 → 顶栏红点 + 错误文案，不再弹模态框打断操作）
    this.setConnPhase("connecting");
    await this.releasing;
    try {
      const st = await this.api.connState();
      backend = st.connected || st.phase === "reconnecting";
    } catch {
      /* 查询失败：沿用本地状态 */
    }
    if (backend) await this.api.disconnect().catch(() => {});
    if (turn !== this.linkTurn) return; // 等待期间用户点了取消
    void this.api.setAutoReconnect(this.q<HTMLInputElement>("#auto-reconnect").checked);
    // 串口默认拉高 DTR/RTS（多数设备期望的打开姿态）；连接建立后由 onLinkUp 下发
    if (cfg.type === "serial") {
      this.dtrOn = true;
      this.rtsOn = true;
      this.q<HTMLInputElement>("#dtr-chk").checked = true;
      this.q<HTMLInputElement>("#rts-chk").checked = true;
    }
    this.setConnPhase("connecting"); // 旧连接的「已断开」可能刚刚到达
    try {
      await this.api.connect(cfg);
    } catch (e) {
      // 仅前置错误会同步 reject（参数非法 / 会话已被占用 / 线程创建失败）
      if (turn === this.linkTurn) this.setConnPhase("disconnected", String(e));
      this.setHint(t("conn.connectError", { e }));
    }
    // 发起期间点了取消或关了标签页：两条命令到引擎的先后不定，连接可能排在后面才开始
    if (!sessions.has(this.id)) return closeSession(this.id);
    if (turn !== this.linkTurn) await this.api.disconnect().catch(() => {});
    await this.syncConnState();
  }

  /**
   * 断开 / 连接返回后与引擎核对一次：界面是先变的，引擎的实际状态可能不同
   * （MCP 同时在操作、连接被拒绝时原有连接还在）。查询期间又来了事件就重查，免得用旧结果盖掉新状态。
   */
  private async syncConnState() {
    for (let i = 0; i < 5; i++) {
      const seq = this.stateSeq;
      const st = await this.api.connState().catch(() => null);
      if (!st || !sessions.has(this.id)) return;
      if (seq !== this.stateSeq) continue;
      const busy = st.phase === "connecting" || st.phase === "reconnecting";
      if (st.connected !== this.connected || busy !== this.isBusy()) this.applyConnState(st);
      return;
    }
  }

  /** 顶栏的波特率；填错时提示并返回 null，不拿别的值代替 */
  private baudRate(): number | null {
    const baud = parseBaud(this.baudDd.value);
    if (baud.ok) return baud.value;
    this.setHint(t("conn.badBaud", { v: this.baudDd.value }));
    return null;
  }

  /** 参数不对、连不了：旧界面弹框，新界面写在左栏旁边 */
  private refuse(msg: string) {
    if (DESK) this.setHint(msg);
    else alert(msg);
  }

  /** 由顶栏各项拼出连接参数；填错或没填时提示并返回 null，原有连接不动 */
  private connConfig(): ConnConfig | null {
    let cfg: ConnConfig;
    if (this.connKind === "serial") {
      const baud = this.baudRate();
      if (baud === null) return null;
      cfg = {
        type: "serial",
        port: this.portDd.value,
        baud,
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
        this.refuse(t("conn.noPort"));
        return null;
      }
    } else if (this.connKind === "rtt") {
      const probe = this.probeDd.value;
      const chip = this.chipDd.value.trim();
      const up = clampInput(this.q("#rtt-up"), 0);
      const down = clampInput(this.q("#rtt-down"), 0);
      const addrRaw = this.q<HTMLInputElement>("#rtt-addr").value.trim();
      const addr = parseHexAddress(addrRaw);
      if (!addr.ok) {
        this.refuse(t("conn.badRttAddr", { v: addrRaw }));
        return null;
      }
      // 空芯片名 / "auto" → probe-rs 自动识别目标芯片（后端处理），故不强制填写
      cfg = { type: "rtt", probe_selector: probe, chip, up_channel: up, down_channel: down, rtt_address: addr.value };
    } else if (this.connKind === "winusb") {
      const key = this.usbDeviceDd.value;
      const { vid, pid, serial } = parseDeviceKey(key);
      const ifaceRaw = this.usbIfaceDd.value;
      const ifaceNum = ifaceRaw === "" ? null : Number(ifaceRaw);
      cfg = { type: "winusb", vid, pid, serial, interface: ifaceNum };
      if (!key) {
        this.refuse(t("conn.noUsb"));
        return null;
      }
    } else if (this.connKind === "hid") {
      const key = this.hidDeviceDd.value;
      const report_id = clampInput(this.q("#hid-report-id"), 0);
      const strip_report_id = this.q<HTMLInputElement>("#hid-strip").checked;
      cfg = hidConfig(key, report_id, strip_report_id);
      if (!key) {
        this.refuse(t("conn.noHid"));
        return null;
      }
    } else {
      const host = this.tcpHostDd.value;
      const portEl = this.q<HTMLInputElement>("#tcp-port");
      const portRaw = portEl.value;
      const parsed = parsePort(portRaw, this.connKind);
      if (portEl.validity.badInput || !parsed.ok) {
        this.refuse(t("conn.badPort", { v: portRaw }));
        return null;
      }
      const port = parsed.value;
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
        cfg = { type: "telnet", host, port, cols: this.terminalPage.getCols(), rows: this.terminalPage.getRows() };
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
    return cfg;
  }

  /** 烧录页“一键运行”：把探针/芯片信息带回顶栏 RTT 配置并自动连接 */
  private connectRttAfterFlash(cfg: FlashRunConfig) {
    if (!sessions.has(this.id)) return; // 烧录期间标签页已关
    this.connTypeDd.setValue("rtt");
    this.connKind = "rtt";
    this.probeDd.setValue(cfg.probe_selector);
    this.chipDd.setValue(cfg.chip);
    (this.q("#rtt-up") as HTMLInputElement).value = String(cfg.up_channel);
    (this.q("#rtt-down") as HTMLInputElement).value = String(cfg.down_channel);
    // 地址本来就取自这个输入框；为 null 时可能是填错了 —— 保留原文，由 toggleConnect 提示，不静默改成自动扫描
    if (cfg.rtt_address != null) (this.q("#rtt-addr") as HTMLInputElement).value = formatRttAddress(cfg.rtt_address);
    this.syncConnTypeUI();
    // 强制连接：无论当前是否已有连接（含后端残留 active），先同步并在 toggleConnect 内释放再连。
    void this
      .toggleConnect(true)
      .catch((e) => this.setHint(t("rtt.switchError", { e })));
  }

  /** 左栏里填的连接参数，键名与会话存档一致 */
  connForm(): Record<string, string> {
    const v = (sel: string) => this.q<HTMLInputElement>(sel).value;
    return {
      kind: this.connKind,
      port: this.portDd.value,
      baud: this.baudDd.value,
      databits: this.databitsDd.value,
      parity: this.parityDd.value,
      stopbits: this.stopbitsDd.value,
      flowctl: this.flowctlDd.value,
      tcphost: this.tcpHostDd.value,
      tcpport: v("#tcp-port"),
      sshuser: v("#ssh-user"),
      sshpass: v("#ssh-pass"),
      probe: this.probeDd.value,
      chip: this.chipDd.value,
      rttup: v("#rtt-up"),
      rttdown: v("#rtt-down"),
      rttaddr: v("#rtt-addr"),
      usbdev: this.usbDeviceDd.value,
      usbiface: this.usbIfaceDd.value,
      hiddev: this.hidDeviceDd.value,
      hidreportid: v("#hid-report-id"),
      hidstrip: this.q<HTMLInputElement>("#hid-strip").checked ? "1" : "",
      portuser: this.portByUser ? "1" : "",
    };
  }

  /** 把参数改回 f 里的那一份（「还原」） */
  applyConnForm(f: Record<string, string>) {
    const put = (sel: string, k: string) => (this.q<HTMLInputElement>(sel).value = f[k]);
    this.switchConnKind(f.kind as ConnKind, true);
    this.portDd.setValue(f.port);
    this.baudDd.setValue(f.baud);
    this.databitsDd.setValue(f.databits);
    this.parityDd.setValue(f.parity);
    this.stopbitsDd.setValue(f.stopbits);
    this.flowctlDd.setValue(f.flowctl);
    this.tcpHostDd.setValue(f.tcphost);
    put("#tcp-port", "tcpport");
    this.portByUser = !!f.portuser;
    put("#ssh-user", "sshuser");
    put("#ssh-pass", "sshpass");
    this.probeDd.setValue(f.probe);
    this.chipDd.setValue(f.chip);
    put("#rtt-up", "rttup");
    put("#rtt-down", "rttdown");
    put("#rtt-addr", "rttaddr");
    this.usbDeviceDd.setValue(f.usbdev);
    this.setUsbIfaceItems();
    this.usbIfaceDd.setValue(f.usbiface);
    this.hidDeviceDd.setValue(f.hiddev);
    put("#hid-report-id", "hidreportid");
    this.q<HTMLInputElement>("#hid-strip").checked = !!f.hidstrip;
  }

  /** 按现在填的参数会连到哪；还没选设备时只写类型 */
  formTarget(): string {
    const label = (dd: DropdownHandle) => dd.el.querySelector(".dd-label:not(.placeholder)")?.textContent ?? "";
    const kind = label(this.connTypeDd);
    switch (this.connKind) {
      case "serial":
        return this.portDd.value ? `${shortPortName(this.portDd.value)} @ ${this.baudDd.value}` : kind;
      case "rtt":
        return `RTT ${this.chipDd.el.querySelector("input")?.value ?? ""}`.trim();
      case "winusb":
        return label(this.usbDeviceDd) || kind;
      case "hid":
        return label(this.hidDeviceDd) || kind;
      default: {
        const port = this.q<HTMLInputElement>("#tcp-port").value;
        const user = this.connKind === "ssh" ? this.q<HTMLInputElement>("#ssh-user").value.trim() : "";
        return `${kind} ${user && `${user}@`}${this.tcpHostDd.value}${port ? `:${port}` : ""}`.trim();
      }
    }
  }

  /** 界面上显示的连接标签；stateLabel 保持引擎原文（捕获文件名取自它） */
  get connText(): string {
    // 新界面地方窄，图标和类型框已经说明是串口，不再写一遍
    return labelText((this.stateLabel ?? "").replace(DESK ? /^(串口|Serial) / : "", ""));
  }

  /** 连接状态事件（引擎推送，经全局路由进入） */
  applyConnState(s: ConnState) {
    this.stateSeq++;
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
    // 类型和正在用的那份参数一致时，下拉里不同的那个是用户改了还没重连的，不能改回去
    if (s.connected && s.kind && s.kind !== this.connKind && s.kind !== this.desk?.inUse("kind")) {
      this.switchConnKind(s.kind, true);
      markSnapDirty(); // 可能是后台标签，定时比对只看当前标签
    }
    this.lastError = s.error ?? null;
    this.linkNotice = (s.connected && s.notice) || "";
    if (s.connected) {
      // 每次建立都收尾（不看 wasConnected）：自动重连时断开事件可能已被合并掉
      this.logViewPage.closeOpenRow();
    }
    if (!s.connected) this.terminalPage.clear();
    else if (this.isRemoteTerminal()) this.terminalPage.syncPtySize();
    this.protocolPage.setConnected(s.connected);
    if (s.connected || this.phase === "failed") this.flashPage.linkSettled();
    this.renderConnUI();
    renderTabs();
    if (s.connected && !wasConnected) this.onLinkUp();
  }

  /** 链路建立后的补发（显式连接的绘图格式 + DTR/RTS + SSH/Telnet 窗口尺寸） */
  private onLinkUp() {
    // DTR/RTS 无条件下发：连接可能是 **MCP 侧发起**的，此时本地 connKind（顶栏下拉的
    // 选择）未必与真实链路一致（AI 说"连了串口"，而用户下拉还停在 TCP），
    // 按 connKind 门控会漏掉这次补发。非串口传输的 setDtr/setRts 是 no-op，多发无副作用。
    void this.api.setDtr(this.dtrOn).catch(() => {});
    void this.api.setRts(this.rtsOn).catch(() => {});
    if (this.isRemoteTerminal()) this.terminalPage.syncPtySize();
    // 每次都下发绘图格式：连接也可能由 MCP 发起；与当前相同则引擎不动已有波形
    this.plotControls.push();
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
        : this.connected && this.linkNotice
          ? `${engineText(this.linkNotice)} · ${this.connText}`
          : this.connText;
    const labelEl = this.q("#conn-label");
    labelEl.textContent = label;
    labelEl.title = label;
    labelEl.classList.toggle("bad", hasError || (this.connected && !!this.linkNotice));

    this.renderStatusBar(busy, hasError);
    this.desk?.linkChanged();
  }

  /** 状态栏左端：平时是连接状态；看不见发送区的提示时（不在收发页，或窗口很矮）借它显示提示 */
  private renderStatusBar(busy = this.isBusy(), hasError = !this.connected && this.lastError !== null) {
    const sb = this.q("#sb-state");
    if (!DESK && this.notice && (this.currentPage !== "logview" || lowWindow())) {
      sb.textContent = sb.title = this.notice.msg;
      sb.style.color = this.notice.isError ? "var(--err)" : "var(--ok)";
      return;
    }
    sb.title = "";
    sb.textContent = busy
      ? this.phase === "connecting"
        ? t("conn.connecting")
        : t("conn.reconnecting", { n: String(this.reconnectAttempt) })
      : hasError
        ? t("state.error", { e: this.lastError ?? "" })
        : this.connected
          ? t("state.connectedWith", { label: this.connText })
          : t("state.disconnected");
    sb.style.color = hasError ? "var(--err)" : "";
  }

  /** 轻提示：发送区 hint；其他页面看不到发送区，改在状态栏显示。4 秒后收起 */
  setHint(msg: string, isError = true) {
    const hint = this.q("#send-hint");
    if (this.hintTimer !== null) window.clearTimeout(this.hintTimer);
    this.notice = { msg, isError };
    hint.textContent = msg;
    hint.style.color = isError ? "var(--err)" : "var(--ok)";
    this.renderStatusBar();
    this.desk?.tip(msg, isError);
    this.hintTimer = window.setTimeout(() => {
      hint.textContent = "";
      this.notice = null;
      this.renderStatusBar(); // 按此刻的连接状态重画：提示期间状态可能已经变了
    }, 4000);
  }

  // ── 页面构建与切换 ──
  private wirePages(rules0: Partial<RulesSnapshot>) {
    const slots = DESK ? { echo: this.q("#d-term-echo"), clear: this.q("#d-term-clear"), find: this.q("#d-term-find") } : undefined;
    this.terminalPage = new TerminalPage(this.q("#page-terminal"), this.api, (msg) => this.setHint(msg), slots);
    this.terminalPage.onCleared = (undo) => this.desk?.undoable(t("desk.cleared.term"), undo);
    this.logViewPage = new LogViewPage(this.q("#log-view"), {
      autoscroll: this.q<HTMLInputElement>("#autoscroll"),
      getTsMode: () => this.tsModeDd.value,
      lineHeight: DESK ? 1.2 : undefined,
    });
    // 小窗关闭的通知可能丢（主窗口期间重载过）：回到主终端打字时再核对一次
    this.q("#page-terminal").addEventListener("focusin", (e) => {
      if ((e.target as HTMLElement).classList.contains("xterm-helper-textarea")) void this.reclaimPty();
    });
    this.plotPage = new PlotPage(this.q("#page-plot"), this.api, DESK ? this.el : undefined);
    this.plotPage.onNotice = (msg, isError) => this.setHint(msg, isError);
    this.plotPage.onCleared = () =>
      this.desk?.undoable(t("desk.cleared.plot"), () => void this.plotPage.undoClear().then((ok) => ok || this.setHint(t("desk.undo.late"))), true);
    this.statsPage = new StatsPage(this.q("#page-stats"));
    this.flashPage = new FlashPage(
      this.q("#page-flash"),
      (cfg) => this.connectRttAfterFlash(cfg),
      () => ({
        up_channel: clampInput(this.q("#rtt-up"), 0),
        down_channel: clampInput(this.q("#rtt-down"), 0),
        rtt_address: (() => {
          const a = parseHexAddress((this.q("#rtt-addr") as HTMLInputElement).value);
          return a.ok ? a.value : null;
        })(),
      }),
      this.api,
      DESK ? this.el : undefined,
    );
    // 规则面板：初始规则来自标签快照；变更即推本会话引擎，值级持久化交给轮询
    this.rulesPanel = new RulesPanel(this.el, this.api, rules0, () => {}, (n, undo) => this.desk?.undoable(t("desk.cleared.rules", { n }), undo));
    // 协议页：传输复用本会话顶部栏连接（发送走 api.send，响应走 onRaw 原始流）
    this.protocolPage = new ProtocolPage(this.q("#page-protocol"), this.api, () => this.connected, DESK ? { modbus: modbusView, scope: this.el } : undefined);
    // 工具页：纯前端计算器目录，不依赖连接
    this.toolsPage = new ToolsPage(this.q("#page-tools"), DESK ? TOOL_GROUPS : undefined);

    // 控制条悬停时垂直滚轮 → 左右滚动（窄 tile 下控制条横滚更顺手）
    this.wireControlScrollHijack();

    this.el.querySelectorAll<HTMLButtonElement>("button[data-page]").forEach((btn) => {
      btn.addEventListener("click", () => {
        this.switchPage(btn.dataset.page as PageId);
        this.focusTerminal();
      });
    });
  }

  get title(): string {
    return tabTitle(this);
  }

  /** 此刻中间显示的画面；新界面平铺时按格子里的内容算 */
  get shownPage(): PageId {
    return this.desk ? this.desk.view : this.currentPage;
  }

  /** 去看这个会话的某个画面；null = 停在它现在的画面 */
  goTo(page: PageId | null) {
    activate(this.id);
    if (page) this.switchPage(page);
  }

  /** 终端画面里：光标直接进终端 */
  focusTerminal() {
    if (this.desk?.view === "terminal" && !ui.tiled) this.terminalPage.focus();
  }

  /** 把接收内容放进单独的置顶小窗 */
  popout(type: "terminal" | "logview") {
    void openPopupWindow(this.id, type, () => void this.reclaimPty()).catch((e) => this.setHint(t("ctx.popupReceive.fail", { e })));
  }

  /** 日志此刻看得见：新界面里绘图、Modbus、烧录画面下面也有日志 */
  get logVisible(): boolean {
    return this.desk ? this.desk.logShown : this.currentPage === "logview";
  }

  /** 悬停劫持：垂直滚轮 → 左右滚动（窄 tile/小窗口下控制条、发送动作行横滚，且不显示滚动条） */
  private wireControlScrollHijack() {
    for (const bar of [this.q<HTMLElement>("#log-controls"), this.q<HTMLElement>(".send-actions")]) {
      bar?.addEventListener(
        "wheel",
        (e: WheelEvent) => {
          // 仅当确实横向可滚（内容溢出）时劫持，避免干扰其他纵向滚动
          if (bar.scrollWidth <= bar.clientWidth + 1) return;
          if (Math.abs(e.deltaX) > Math.abs(e.deltaY)) return; // 原生横向滚轮不干预
          e.preventDefault();
          bar.scrollLeft += (e.deltaMode === 1 ? e.deltaY * 16 : e.deltaY) + e.deltaX;
        },
        { passive: false },
      );
    }
  }

  switchPage(id: PageId) {
    closeDropdown();
    this.closeSerialSetup();
    if (DESK && (id === "settings" || id === "tools")) return shell?.openWin(id); // 浮窗，不离开当前画面
    if (DESK && id === "stats") {
      // 旧界面单独的统计页，新界面放在波形下面
      this.desk!.table = true;
      id = "plot";
    }
    this.currentPage = id;
    if (this.desk) {
      this.desk.showPages();
      shell?.pageChanged();
    } else {
      for (const p of PAGES) this.q(`#page-${p}`).classList.toggle("hidden", p !== id);
      this.el.querySelectorAll<HTMLButtonElement>("#sidebar button").forEach((b) => b.classList.toggle("active", b.dataset.page === id));
    }
    this.renderStatusBar();
    if (id === "plot") this.plotPage.onShow(); // 隐藏期间量不到尺寸，显示后按真实容器重建
    if (id === "terminal") this.terminalPage.syncPtySize();
    // 收发页同理：隐藏期间 clientHeight 为 0，贴底算不出目标，scrollTop 又停在旧值 ——
    // 显示后按真实布局重算一次（勾着自动滚动就直接落到最新）。
    if (this.logVisible) this.logViewPage.resync();
    if (id === "flash") void this.flashPage.refreshProbes();
    if (this.desk) this.refreshFindUi(); // 日志藏着的时候量不到刻度轨的高度
    if (this.desk) return this.desk.paint(); // 新界面里终端和日志各有各的查找框，不用交接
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

  /**
   * 远端窗口尺寸改回主窗口终端的大小：弹出的终端小窗与主窗口共用一个 pty，后动的一方说了算。
   * 同会话还有别的终端小窗开着时不动，免得两边来回抢。
   */
  async reclaimPty() {
    if (this.connected && this.isRemoteTerminal() && !(await terminalPopupOpen(this.id))) this.terminalPage.syncPtySize(true);
  }

  /** 标签页被激活（从后台切到前台）：隐藏期尺寸失真，重建图表 */
  onActivated() {
    if (this.currentPage === "plot" || this.currentPage === "stats") this.plotPage.onShow();
    if (this.shownPage === "terminal") this.terminalPage.syncPtySize();
    // 收发页在隐藏期同样量不到尺寸：切回来必须重新贴底（勾着自动滚动）或还原阅读位置
    if (this.logVisible) this.logViewPage.resync();
    this.desk?.paint();
  }

  // ── 日志控制条 ──
  private wireLogBar() {
    this.q("#idle-timeout").addEventListener("change", () => this.applyLogOptions());
    this.q<HTMLInputElement>("#hex-display").addEventListener("change", (e) => {
      const on = (e.target as HTMLInputElement).checked;
      this.logViewPage.setHexDisplay(on);
      if (this.isLogCapturing) void this.api.setLogCaptureHex(on); // 捕获的内容跟随显示
      this.applyHexSplitLock(on);
      this.desk?.paint();
    });

    this.q("#clear-log").addEventListener("click", () => {
      const n = this.logViewPage.lineCount;
      const undo = this.logViewPage.clear();
      void this.api.clearLog();
      if (n) this.desk?.undoable(t("desk.cleared.log", { n }), () => this.desk!.restoreLog(undo));
      this.desk?.paint();
    });

    this.q("#save-history-btn").addEventListener("click", () => void this.saveHistory().catch(this.saveFailed));

    this.q("#quick-filter").addEventListener("input", (e) => {
      const v = (e.target as HTMLInputElement).value;
      if (this.quickFilterTimer !== null) window.clearTimeout(this.quickFilterTimer);
      this.quickFilterTimer = window.setTimeout(() => this.logViewPage.setQuickFilter(v), 150);
    });

    this.wireFind();
    if (DESK) return; // 多字符串和规则在右栏里，不会互相盖住
    this.q("#toggle-multistr").addEventListener("click", () => this.q("#multistr-panel").classList.toggle("hidden"));
    this.q("#ms-close").addEventListener("click", () => this.q("#multistr-panel").classList.add("hidden"));
    // 小窗口下两块面板浮在同一位置：打开一块就收起另一块。挂在父级上 = 在两个按钮各自的处理之后
    const asides = { "toggle-multistr": this.q("#multistr-panel"), "toggle-rules": this.q("#rules-panel") };
    this.q("#log-controls").addEventListener("click", (e) => {
      const id = (e.target as Element).closest("button")?.id;
      if ((id !== "toggle-multistr" && id !== "toggle-rules") || !smallWindow()) return;
      if (!asides[id].classList.contains("hidden")) asides[id === "toggle-rules" ? "toggle-multistr" : "toggle-rules"].classList.add("hidden");
    });
  }

  private wireFind() {
    const findInput = this.q<HTMLInputElement>("#find-input");
    findInput.addEventListener("input", () => {
      if (this.findInputTimer !== null) window.clearTimeout(this.findInputTimer);
      this.findInputTimer = null;
      // 短日志即时出结果；长日志等手停下来再扫
      if (this.logViewPage.lineCount < 2000) this.applyFind(true);
      else this.findInputTimer = window.setTimeout(() => this.applyFind(true), 120);
    });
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
      if (DESK || !this.findOpen || this.currentPage !== "terminal") return; // 新界面的终端查找框自己有计数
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
    if (this.shownPage === "terminal") return; // 终端页 Ctrl+F 直通远端，不开任何 UI
    if (this.desk) return this.desk.focusFind();
    this.findOpen = true;
    this.q("#find-bar").classList.remove("hidden");
    const input = this.q<HTMLInputElement>("#find-input");
    if (input.value !== this.findQuery) input.value = this.findQuery;
    input.focus();
    input.select();
    this.applyFind(true);
  }

  closeFind() {
    if (this.findInputTimer !== null) window.clearTimeout(this.findInputTimer);
    this.findInputTimer = null;
    this.findOpen = false;
    if (DESK) ui.finding = false; // 新界面的查找框一直在
    else this.q("#find-bar").classList.add("hidden");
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
    if (this.findInputTimer !== null) window.clearTimeout(this.findInputTimer);
    this.findInputTimer = null;
    const v = this.q<HTMLInputElement>("#find-input").value;
    this.findQuery = v;
    if (DESK) this.findOpen = !!v.trim();
    if (!v.trim()) {
      this.logViewPage.clearFind();
      this.q("#log-view-wrap").classList.remove("has-find");
      this.q("#find-marks").classList.add("hidden");
      this.updateFindCount(0, 0);
      return;
    }
    // 收发页：全量重扫 → 命中行集合 → 行高亮 + 分布刻度（刻度轨的显隐与让位由回调 refreshFindUi 定）
    this.logViewPage.setFind(v);
  }

  /** 在当前页的命中之间跳转（Enter / Shift+Enter / 上下按钮） */
  findStep(dir: 1 | -1) {
    if (this.shownPage === "terminal") {
      if (!this.findQuery) return;
      if (dir > 0) this.terminalPage.searchNext(this.findQuery);
      else this.terminalPage.searchPrev(this.findQuery);
      return;
    }
    if (this.findInputTimer !== null) this.applyFind(true); // 还在去抖：先按最新的词扫，再跳
    this.logViewPage.findStep(dir);
  }

  private updateFindCount(i: number, n: number) {
    const el = this.q("#find-count");
    el.textContent = n > 0 ? t("find.count", { i: i + 1, n }) : DESK && !this.findQuery.trim() ? "" : t("find.none");
    el.classList.toggle("empty", n === 0);
  }

  /**
   * 刷新查找栏周边（计数 + 分布刻度）。由 LogViewPage 在命中变化时回调。
   * 分布刻度按「命中行号 / 总行数」归一到轨道高度，因此刻度密度直接反映命中疏密：
   * 刻度挤在顶部 = 命中集中在日志前段；均匀铺满 = 全程散布。
   */
  refreshFindUi() {
    if (!this.findOpen) return;
    if (this.shownPage === "terminal") return; // 终端计数由 onSearchResults 事件驱动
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
    // 每个像素行至多一条刻度：命中可达数万行，逐条建元素会卡死整个窗口。当前命中总要画出来
    const marks: HTMLElement[] = [];
    let lastPx = -1;
    for (const rowIdx of hits) {
      const top = (rowIdx / total) * h;
      const cur = rowIdx === curRow;
      if (!cur && Math.floor(top) === lastPx) continue;
      lastPx = Math.floor(top);
      const i = document.createElement("i");
      i.style.top = `${top}px`;
      if (cur) i.className = "cur";
      marks.push(i);
    }
    rail.replaceChildren(...marks);
  }

  applyLogOptions() {
    void this.api
      .setLogOptions({
        idle_timeout_ms: clampInput(this.q("#idle-timeout"), 10),
        timestamp_mode: this.tsModeDd.value,
        encoding: this.encodingDd.value,
        split_mode: this.splitModeDd.value,
      })
      .catch(() => {});
  }

  /** MCP 改了选项：控件跟着变（代码赋值不触发 change，不会把值又发回去） */
  applyOptions(o: SessionOptionsDto) {
    this.q<HTMLInputElement>("#auto-reconnect").checked = o.auto_reconnect;
    const reformat = this.tsModeDd.value !== o.log.timestamp_mode;
    this.tsModeDd.setValue(o.log.timestamp_mode);
    if (reformat) this.logViewPage.setTsMode(); // 与用户自己改时一样，已有的行也换格式
    this.encodingDd.setValue(o.log.encoding);
    // HEX 显示期间只能超时分包：AI 选的换行分包先记下，关掉 HEX 后生效。
    // 传来的是整份选项，「超时分包」多半只是眼下强制的那个，不能当成新的选择
    const held = this.hexPreSplit !== null && o.log.split_mode !== "timeout";
    if (held) this.hexPreSplit = o.log.split_mode;
    this.splitModeDd.setValue(held ? "timeout" : o.log.split_mode);
    this.q<HTMLInputElement>("#idle-timeout").value = String(o.log.idle_timeout_ms);
    this.syncIdleTimeout();
    if (held) this.applyLogOptions();
    this.showCapturing(o.capturing);
    markSnapDirty(); // 同上：改的可能是后台标签
  }

  private showCapturing(on: boolean) {
    this.capBin = on ? (this.capBin ?? 0) : null;
    const btn = this.q("#capture-bin-btn");
    if (this.desk) {
      btn.classList.toggle("recording", on);
      this.desk.paintCaps();
    } else if (btn.classList.toggle("recording", on)) setBtnLabel(btn, t("log.captureBin.stop"));
    else setBtnLabel(btn, t("log.captureBin"));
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
      const startW = panel.offsetWidth;
      const k = panel.getBoundingClientRect().width / startW || 1; // 界面缩放（CSS zoom）
      const move = (ev: PointerEvent) => {
        const w = Math.round(startW + (startX - ev.clientX) / k);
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
    this.q("#send-btn").addEventListener("click", () => void (DESK ? this.sendAndSelect() : this.doSend()));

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

    this.sendModeDd = DESK
      ? createSegment({ items: [{ value: "text", label: t("desk.mode.text") }, { value: "hex", label: "HEX" }], value: "text", title: t("desk.mode.title"), onChange: () => this.desk?.paint() })
      : createDropdown({
          items: [
            { value: "text", label: t("send.mode.text") },
            { value: "hex", label: t("send.mode.hex") },
          ],
          value: "text",
        });
    this.q("#send-mode-dd").replaceWith(this.sendModeDd.el);

    sendInput.addEventListener("input", () => {
      if (DESK) this.historyIdx = -1; // 自己打了字，就从头翻历史
      else if (this.timed && !this.staleTold && sendInput.value !== this.timed.content) {
        this.staleTold = true;
        this.setHint(t("timer.stale"), false);
      }
    });
    // Ctrl+Enter 发送；新界面里单按 Enter 也发送（发送旁边的菜单可以改）。↑↓ 历史（光标在首行末/尾行首时接管）
    sendInput.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
        e.preventDefault();
        void (DESK ? this.sendAndSelect() : this.doSend());
        return;
      }
      if (DESK && e.key === "Enter" && ui.enterSends && !e.shiftKey && !e.altKey) {
        if (e.isComposing || e.keyCode === 229) return; // 输入法正在选字，回车是给它的
        e.preventDefault();
        void this.sendAndSelect();
        return;
      }
      if (!HISTORY.length || e.isComposing) return;
      // 单行内容时 ↑↓ 直接翻历史；多行编辑退回边界规则
      const singleLine = !sendInput.value.includes("\n") || (DESK && this.historyIdx >= 0);
      if (DESK && e.key === "ArrowUp" && this.historyIdx < 0 && sendInput.value === HISTORY[0]) this.historyIdx = 0; // 刚发过的还留在框里
      const col0 = sendInput.selectionStart === 0 && sendInput.selectionEnd === 0;
      const colEnd =
        sendInput.selectionStart === sendInput.value.length && sendInput.selectionEnd === sendInput.value.length;
      if (e.key === "ArrowUp" && (singleLine || col0)) {
        e.preventDefault();
        this.historyIdx = Math.min(this.historyIdx + 1, HISTORY.length - 1);
        sendInput.value = HISTORY[this.historyIdx];
        sendInput.selectionStart = sendInput.selectionEnd = sendInput.value.length;
        this.desk?.grow();
      } else if (e.key === "ArrowDown" && (singleLine || colEnd)) {
        e.preventDefault();
        this.historyIdx = Math.max(this.historyIdx - 1, -1);
        sendInput.value = this.historyIdx >= 0 ? HISTORY[this.historyIdx] : "";
        sendInput.selectionStart = sendInput.selectionEnd = sendInput.value.length;
        this.desk?.grow();
      }
    });

    // 定时发送：勾上时记下框里的内容；间隔改完立即生效（重启计时），内容不变
    this.q<HTMLInputElement>("#timer-send").addEventListener("change", (e) => {
      const chk = e.target as HTMLInputElement;
      this.timed = null;
      if (chk.checked && !this.retime()) chk.checked = false;
      this.applyTimer();
    });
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
        .catch((e) => this.setHint(t("log.send.error", { e })));
    const handleDirectKey = (e: KeyboardEvent) => {
      if (!direct.checked) return; // 直通关闭：完全放行，保留浏览器默认行为；常驻挂载不依赖 change 事件
      if (e.ctrlKey || e.metaKey || e.altKey) return; // 保留浏览器快捷键(复制/全选等)
      if (e.key === "Enter") {
        e.preventDefault();
        const nl = this.realNewline();
        sendRaw(nl === "none" ? "\r\n" : nl); // 「无换行」是给整段发送用的；直通里按回车总得发出换行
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
    this.q("#file-btn").addEventListener("click", () => {
      if (this.fileJob) this.fileJob.stop = true; // 只有新界面的按钮在发送期间还能点
      else this.q("#file-input").click();
    });
    this.q("#file-input").addEventListener("change", async (e) => {
      const input = e.target as HTMLInputElement;
      const file = input.files?.[0];
      if (!file) return;
      const fileBtn = this.q<HTMLButtonElement>("#file-btn");
      const CHUNK = 512;
      const baud = Math.max(1, Number(this.desk?.inUse("baud") ?? this.baudDd.value) || 115200); // 框里改了还没重连的不算
      let sentBytes = 0;
      const job = (this.fileJob = { name: file.name, pct: 0, stop: false });
      if (!DESK) fileBtn.disabled = true;
      this.desk?.paint();
      try {
        const bytes = new Uint8Array(await file.arrayBuffer()); // 文件选好后被删 / 无权限时会抛
        const t0 = performance.now();
        const totalChunks = Math.ceil(bytes.length / CHUNK);
        for (let i = 0; i < totalChunks && !job.stop; i++) {
          const chunk = bytes.subarray(i * CHUNK, (i + 1) * CHUNK);
          const hex = [...chunk].map((b) => b.toString(16).padStart(2, "0")).join("");
          await this.api.send({ hex, newline: "none" });
          sentBytes += chunk.length;
          job.pct = Math.min(99, Math.round((sentBytes / bytes.length) * 100));
          if (!DESK) setBtnLabel(fileBtn, t("log.file.progress", { pct: job.pct }));
          const dueMs = ((sentBytes * 10) / baud) * 1000;
          const wait = dueMs - (performance.now() - t0);
          if (wait > 0) await new Promise((r) => setTimeout(r, Math.ceil(wait)));
        }
        if (job.stop) {
          this.logViewPage.note(t("desk.note.fileCut", { name: job.name, pct: job.pct }));
          this.setHint(t("desk.file.stopped", { name: job.name, pct: job.pct }));
        } else {
          const done = t("log.file.done", { name: file.name, size: bytes.length });
          if (DESK) this.logViewPage.note(done);
          this.setHint(done, false);
        }
      } catch (err) {
        if (DESK) this.logViewPage.note(t("desk.note.fileCut", { name: job.name, pct: job.pct }));
        this.setHint(t("log.file.error", { e: err }));
      } finally {
        this.fileJob = null;
        if (!DESK) setBtnLabel(fileBtn, t("log.file"));
        fileBtn.disabled = false;
        input.value = "";
        this.desk?.paint();
      }
    });

    // 接收捕获（二进制 + 日志两个独立功能）
    this.q("#capture-bin-btn").addEventListener("click", () =>
      // 保存失败时捕获仍在，按钮保持「停止并保存」，可换个位置再存
      void this.toggleBinaryCapture().catch((e) => this.setHint(t("log.captureBin.error", { e }))),
    );
    this.q("#capture-log-btn").addEventListener("click", () => void this.toggleLogCapture().catch(this.saveFailed));
  }

  /** 定时改发输入框里现在的内容；没内容或 HEX 写错了就提示，返回 false，原来的不变 */
  retime(): boolean {
    const content = this.q<HTMLTextAreaElement>("#send-input").value;
    const mode = this.sendModeDd.value;
    const wrong = !content ? "timer.empty" : mode === "hex" && hexBad(content) ? "desk.badHex" : "";
    if (wrong) {
      this.setHint(t(wrong));
      return false;
    }
    this.timed = { content, mode };
    this.staleTold = false;
    return true;
  }

  /** 定时发送：按当前开关/间隔启动、停止或重启。开关切换与间隔值变更都会调用，
      间隔值改完立即生效（重启间隔），无需再开关一次。 */
  private applyTimer() {
    const ms = clampInput(this.q("#timer-ms"), 1000);
    if (this.timerHandle !== null) {
      window.clearInterval(this.timerHandle);
      this.timerHandle = null;
    }
    this.desk?.paint();
    if (this.timed) {
      // 链路比定时慢时跳过这一拍，不能越积越多：否则取消定时后还会继续发很久
      let sending = false;
      this.timerHandle = window.setInterval(() => {
        if (sending || !this.timed) return;
        sending = true;
        void this.doSend(this.timed).finally(() => (sending = false));
      }, ms);
    }
  }

  sendHistory(): readonly string[] {
    return HISTORY;
  }

  /** 新界面：发出去以后全选，接着打字就换成下一条，再按回车就是重发；没发成功就留着好改 */
  private async sendAndSelect() {
    const box = this.q<HTMLTextAreaElement>("#send-input");
    box.focus();
    const was = box.value;
    if ((await this.doSend()) && box.value === was && document.activeElement === box) box.select();
    this.desk?.paint();
  }

  /** 发送输入框里的内容；定时到点时传入 timed，发它开始时记下的内容。发成功返回 true */
  private async doSend(timed?: { content: string; mode: string }): Promise<boolean> {
    const { content, mode } = timed ?? { content: this.q<HTMLTextAreaElement>("#send-input").value, mode: this.sendModeDd.value };
    if (!content) return false;
    const payload =
      mode === "hex"
        ? { hex: content.trim(), newline: this.realNewline(), echo: this.localEchoOn() }
        : { text: content, newline: this.realNewline(), echo: this.localEchoOn() };
    try {
      await this.api.send(payload);
      if (!timed) {
        pushHistory(content);
        this.historyIdx = -1;
        if (this.timed) {
          this.timed = { content, mode }; // 用户自己发了一次：定时跟着换成这一条
          this.staleTold = false;
        }
      }
      return true;
    } catch (e) {
      this.setHint(t("log.send.error", { e }));
      return false;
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
      const { vid, pid } = parseDeviceKey(key);
      return key ? `${kind.toUpperCase()}_${hex4(vid)}:${hex4(pid)}` : kind.toUpperCase();
    }
    const host = this.tcpHostDd.value.trim();
    const port = this.q<HTMLInputElement>("#tcp-port").value.trim();
    const tag = kind === "ssh" ? "SSH" : kind === "telnet" ? "Telnet" : kind === "udp_client" ? "UDP" : "TCP";
    return host ? `${tag}_${host}${port ? `_${port}` : ""}` : tag;
  }

  /** 保存 / 捕获失败（目录不可写、磁盘满等） */
  saveFailed = (e: unknown) => this.setHint(t("log.save.fail", { e }));

  private async toggleBinaryCapture() {
    const [capturing, , lost] = await this.api.captureState();
    if (!capturing) {
      await this.api.startCapture();
      this.showCapturing(true);
      return;
    }
    // 停止并保存：默认文件名 = 连接标识 + 开始时间(到ms)，防止重名
    const startMs = Date.now();
    const stem = captureStem(this.captureBaseName(""), this.captureDeviceToken(), startMs);
    const defaultName = `${stem}.bin`;
    const path = await pickSavePath(defaultName);
    if (path) {
      const n = await this.api.saveCapture(path as string);
      if (lost) this.setHint(t("log.captureBin.lost", { size: n, lost }));
      else this.setHint(t("log.captureBin.savedPath", { size: n, path }), false);
    } else if (IS_TAURI) {
      // 只是没选位置：继续捕获，再点一次即可保存。放弃另走 discardCapture
      return this.setHint(t("log.captureBin.kept"));
    } else {
      // 浏览器演示模式：mock 直接触发下载
      const n = await this.api.saveCapture(defaultName);
      this.setHint(t("log.captureBin.saved", { size: n }), false);
    }
    this.showCapturing(false);
  }

  /** 保存当前收发窗口的历史快照：直接导出 LogViewPage 已渲染语义的内容。 */
  private async saveHistory() {
    const content = this.logViewPage.historyText();
    if (!content) {
      this.setHint(t("log.saveHistory.empty"), false);
      return;
    }

    const cut = this.logViewPage.cutText;
    const done = (msg: string) => this.setHint(cut ? `${msg} · ${cut}` : msg, false);
    const stem = captureStem(this.captureBaseName(""), this.captureDeviceToken(), Date.now());
    const defaultName = `${stem}_history.log`;
    const path = await pickSavePath(defaultName);
    if (path) {
      const n = await saveTextFile(path, content);
      done(t("log.saveHistory.savedPath", { size: n, path }));
    } else if (IS_TAURI) {
      this.setHint(t("log.saveHistory.cancelled"), false);
    } else {
      downloadTextFile(defaultName, content);
      done(t("log.saveHistory.saved", { size: content.length }));
    }
  }

  /** 日志捕获切换：引擎边收边写临时文件，停止时保存为可读文本 */
  private async toggleLogCapture() {
    if (this.savingLog) return; // 正在开始，或保存对话框还开着
    this.savingLog = true;
    try {
      if (this.logCaptureStart) return await this.saveLogCapture(this.logCaptureStart);
      const fmt = resolveLogFmt(currentSettings.captureLogFormat, this.tsModeDd.value);
      const [running] = await this.api.logCaptureState(); // 页面重新加载过：接着用引擎里那一份
      if (!running) await this.api.startLogCapture(fmt, this.logViewPage.hexView);
      this.logCaptureStart = Date.now();
      this.showLogCapturing(true);
    } finally {
      this.savingLog = false;
    }
  }

  /** 没选位置或写盘失败都保持捕获：内容还在，再点一次即可。放弃另走 discardCapture */
  private async saveLogCapture(startMs: number) {
    const defaultName = `${captureStem(this.captureBaseName(""), this.captureDeviceToken(), startMs)}.log`;
    const path = await pickSavePath(defaultName);
    if (!path && IS_TAURI) return this.setHint(t("log.captureLog.kept"));
    const [, , lost] = await this.api.logCaptureState();
    const size = await this.api.saveLogCapture(path ?? defaultName);
    if (lost) this.setHint(t("log.captureLog.lost", { size, lost }));
    else this.setHint(path ? t("log.captureLog.savedPath", { size, path }) : t("log.captureLog.saved", { size }), false);
    this.showLogCapturing(false);
  }

  private showLogCapturing(on: boolean) {
    this.capLog = on ? (this.capLog ?? 0) : null;
    const btn = this.q("#capture-log-btn");
    btn.classList.toggle("recording", on);
    if (this.desk) this.desk.paintCaps();
    else setBtnLabel(btn, t(on ? "log.captureLog.stop" : "log.captureLog"));
    if (!on) this.logCaptureStart = null;
  }

  /** 放弃进行中的捕获，不保存（捕获按钮的右键菜单） */
  async discardCapture(bin: boolean) {
    if (bin) {
      await this.api.cancelCapture();
      this.showCapturing(false);
    } else {
      await this.api.cancelLogCapture();
      this.showLogCapturing(false);
    }
    this.setHint(t(bin ? "log.captureBin.cancelled" : "log.captureLog.cancelled"), false);
  }

  /** 二进制捕获徽标（轮询刷新活动标签） */
  updateCaptureBadge(size: number) {
    const btn = this.q("#capture-bin-btn");
    if (btn.classList.contains("recording")) {
      this.capBin = size;
      if (this.desk) this.desk.paintCaps();
      else setBtnLabel(btn, t("log.captureBin.stopsize", { size: (size / 1024).toFixed(1) }));
    }
  }

  /** 日志捕获徽标（行数） */
  updateLogCaptureBadge(lines: number) {
    if (!this.isLogCapturing) return;
    this.capLog = lines;
    if (this.desk) this.desk.paintCaps();
    else setBtnLabel(this.q("#capture-log-btn"), t("log.captureLog.stopsize", { size: lines }));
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
      const was = this.msRows.splice(0);
      this.persistMs();
      this.renderMsRows();
      if (was.length)
        this.desk?.undoable(t("desk.cleared.ms", { n: was.length }), () => {
          this.msRows.unshift(...was);
          this.persistMs();
          this.renderMsRows();
        });
    });
    this.q("#ms-loop").addEventListener("change", (e) => {
      const on = (e.target as HTMLInputElement).checked;
      const run = ++this.msLoopRun;
      if (on) void this.runMsLoop(run);
      else {
        this.q("#ms-status").textContent = "";
        this.markMsRow(null);
      }
      this.desk?.paint();
    });
  }

  /** 循环发送。编号变了（取消、重新勾选、关闭标签页）就退出，因此任何时候至多一条循环在跑 */
  private async runMsLoop(run: number) {
    const status = this.q("#ms-status");
    const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
    // 已提示过失败的行：断线期间每轮都会失败，只在第一次说；发成功后再失败才重新提示
    const failed = new Set<MsRow>();
    while (run === this.msLoopRun) {
      for (const row of this.msRows.filter((r) => r.enabled && r.content)) {
        let error: unknown = null;
        this.markMsRow(row);
        await this.sendMsRow(row).catch((e) => (error = e));
        if (run !== this.msLoopRun) return;
        if (error === null) {
          failed.delete(row);
          status.textContent = t("multistr.sent", { content: row.content.slice(0, 24) });
        } else {
          status.textContent = "";
          if (!failed.has(row)) this.setHint(t("log.send.error", { e: error }));
          failed.add(row);
        }
        await sleep(Math.max(10, row.delayMs)); // 失败也照常等待：重连后自动接着发，与定时发送一致
        if (run !== this.msLoopRun) return;
      }
      await sleep(50);
    }
  }

  /** 循环发送时标出此刻发到的那一条 */
  private markMsRow(row: MsRow | null) {
    this.msNow = row;
    [...this.q("#ms-rows").children].forEach((el, i) => el.classList.toggle("now", row !== null && this.msRows[i] === row));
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
        div.className = "ms-row" + (row === this.msNow ? " now" : "");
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
        typeBtn.className = "ms-type" + (row.hex ? " on" : "");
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
        delay.max = "86400000";
        delay.title = t("multistr.delay.title");
        delay.addEventListener("change", () => {
          row.delayMs = clampInput(delay, 1000);
          this.persistMs();
        });
        const sendOne = document.createElement("button");
        sendOne.textContent = t("multistr.send");
        sendOne.addEventListener("click", () =>
          void this.sendMsRow(row).catch((e) => this.setHint(t("log.send.error", { e }))),
        );
        const del = document.createElement("button");
        del.className = "icon-btn close";
        del.append(iconEl("close"));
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
    r["conn.tcpport.user"] = this.portByUser ? "1" : "";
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
    r["splitmode"] = this.hexPreSplit ?? this.splitModeDd.value; // HEX 显示强制的「超时分包」不算用户的选择
    r["localecho"] = this.q<HTMLInputElement>("#local-echo").checked ? "1" : "";
    r["idletimeout"] = (this.q("#idle-timeout") as HTMLInputElement).value;
    r["hexdisp"] = this.q<HTMLInputElement>("#hex-display").checked ? "1" : "";
    r["autoscroll"] = this.q<HTMLInputElement>("#autoscroll").checked ? "1" : "";
    r["quickfilter"] = (this.q("#quick-filter") as HTMLInputElement).value;
    r["sendmode"] = this.sendModeDd.value;
    r["newline"] = this.newlineDd.value;
    r["timerms"] = (this.q("#timer-ms") as HTMLInputElement).value;
    r["direct"] = this.q<HTMLInputElement>("#direct-input").checked ? "1" : "";
    Object.assign(r, this.plotControls.snapshot());
    r["rulesjson"] = JSON.stringify(this.rulesPanel.snapshot());
    r["msjson"] = JSON.stringify(this.msRows);
    r["protjson"] = JSON.stringify(this.protocolPage.snapshot());
    r["tooljson"] = JSON.stringify(this.toolsPage.snapshot());
    if (this.desk) Object.assign(r, this.desk.snapshot());
    return r;
  }

  /** 恢复快照：只填控件，不自动连接；定时发送的开关不存也不恢复，重启后绝不自己开始发 */
  private applySnapshot(r: Record<string, string>) {
    const g = (k: string) => r[k] ?? "";
    if (g("conn.kind")) {
      this.connKind = g("conn.kind") as ConnKind;
      this.connTypeDd.setValue(this.connKind);
      this.syncConnTypeUI();
    }
    if (g("conn.port")) this.portDd.setValue(g("conn.port"));
    if (g("conn.baud")) this.baudDd.setValue(g("conn.baud"));
    if (g("conn.parity")) this.parityDd.setValue(g("conn.parity"));
    if (g("conn.databits")) this.databitsDd.setValue(g("conn.databits"));
    if (g("conn.stopbits")) this.stopbitsDd.setValue(g("conn.stopbits"));
    if (g("conn.flowctl")) this.flowctlDd.setValue(g("conn.flowctl"));
    if (g("conn.tcphost")) this.tcpHostDd.setValue(g("conn.tcphost"));
    if (g("conn.tcpport")) {
      (this.q("#tcp-port") as HTMLInputElement).value = g("conn.tcpport");
      this.portByUser = isUserPort(g("conn.tcpport"), this.connKind, r["conn.tcpport.user"]);
    }
    if (g("conn.sshuser")) (this.q("#ssh-user") as HTMLInputElement).value = g("conn.sshuser");
    if (g("conn.sshpass")) (this.q("#ssh-pass") as HTMLInputElement).value = g("conn.sshpass");
    if (g("conn.probe")) this.probeDd.setValue(g("conn.probe"));
    if (g("conn.chip")) this.chipDd.setValue(g("conn.chip"));
    if (g("conn.rttup")) (this.q("#rtt-up") as HTMLInputElement).value = g("conn.rttup");
    if (g("conn.rttdown")) (this.q("#rtt-down") as HTMLInputElement).value = g("conn.rttdown");
    if (g("conn.rttaddr")) (this.q("#rtt-addr") as HTMLInputElement).value = g("conn.rttaddr");
    if (g("conn.usbdev")) this.usbDeviceDd.setValue(g("conn.usbdev"));
    if (g("conn.usbiface")) {
      this.usbIfaceDd.setValue(g("conn.usbiface"));
      this.setUsbIfaceItems();
    }
    if (g("conn.hiddev")) this.hidDeviceDd.setValue(g("conn.hiddev"));
    if (g("conn.hidreportid")) (this.q("#hid-report-id") as HTMLInputElement).value = g("conn.hidreportid");
    // 这两项默认勾选：快照里有记录就照它来，取消勾选也要能恢复
    const restoreChk = (key: string, sel: string) => {
      if (r[key] !== undefined) this.q<HTMLInputElement>(sel).checked = !!r[key];
    };
    restoreChk("conn.hidstrip", "#hid-strip");
    // setValue 不触发 onChange：恢复这几种类型时显式拉取设备列表
    if (this.connKind === "rtt") void this.refreshProbes();
    if (this.connKind === "winusb") void this.refreshUsbDevices();
    if (this.connKind === "hid") void this.refreshHidDevices();
    restoreChk("conn.autoreconn", "#auto-reconnect");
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
    if (g("direct")) this.q<HTMLInputElement>("#direct-input").checked = true; // 直通仅恢复勾选态；keydown 常驻，点击即生效
    this.plotControls.restore(r);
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
    // 后端默认开；不告诉它的话，AI 先连上时仍会重连，还会把这个勾选改回去
    void this.api.setAutoReconnect(this.q<HTMLInputElement>("#auto-reconnect").checked);
    this.desk?.restore(r);
  }

  /** 销毁：停定时器 + 摘 DOM；后端会话由 closeSession 回收 */
  destroy() {
    if (this.timerHandle !== null) window.clearInterval(this.timerHandle);
    for (const h of [this.hintTimer, this.quickFilterTimer, this.findInputTimer]) if (h !== null) window.clearTimeout(h);
    if (this.fileJob) this.fileJob.stop = true;
    this.msLoopRun++; // 让循环发送退出
    this.linkTurn++; // 还在排队的连接作罢
    this.plotPage.destroy();
    this.terminalPage.dispose();
    this.logViewPage.dispose();
    this.flashPage.dispose();
    this.el.remove();
  }

  // ── 设置页输入框（每会话一份 DOM，值全局同步）──
  applySettingsInputs(st: AppSettings) {
    (this.q("#set-log-size") as HTMLInputElement).value = String(st.logSize);
    (this.q("#set-log-family") as HTMLSelectElement).value = st.logFamily;
    (this.q("#set-term-size") as HTMLInputElement).value = String(st.termSize);
    markTheme(this.q("#set-theme"), st.theme);
    this.q<HTMLSelectElement>("#set-layout").value = st.layout;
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
    if (DESK) this.q("#d-mcp").textContent = info?.running ? t("desk.mcpOn") : "";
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

    stateNote.className = DESK ? "ind" : "set-note";
    stateNote.textContent = text;
    stateNote.classList.add(cls);
  }

  wireSettings() {
    const logSizeInput = this.q<HTMLInputElement>("#set-log-size");
    const logFamilySel = this.q<HTMLSelectElement>("#set-log-family");
    const termSizeInput = this.q<HTMLInputElement>("#set-term-size");
    logSizeInput.addEventListener("change", () =>
      saveSettings({ ...currentSettings, logSize: clampInput(logSizeInput, DEFAULT_SETTINGS.logSize, false) }),
    );
    logFamilySel.addEventListener("change", () => saveSettings({ ...currentSettings, logFamily: logFamilySel.value }));
    termSizeInput.addEventListener("change", () =>
      saveSettings({ ...currentSettings, termSize: clampInput(termSizeInput, DEFAULT_SETTINGS.termSize) }),
    );
    const themeGrid = this.q("#set-theme");
    themeGrid.setAttribute("aria-label", t("settings.theme"));
    buildThemeGrid(themeGrid, currentSettings.theme, pickTheme);
    const layoutSel = this.q<HTMLSelectElement>("#set-layout");
    layoutSel.closest(".set-card")?.classList.toggle("hidden", IS_MOBILE); // 手机、平板只有一种
    layoutSel.addEventListener("change", () => void switchLayout(layoutSel.value as LayoutId).finally(() => (layoutSel.value = currentSettings.layout)));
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
        saveSettings({ ...currentSettings, logPageRows: clampInput(pageRowsInput, DEFAULT_SETTINGS.logPageRows) });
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
        layout: currentSettings.layout, // 换界面要断开连接，不跟着外观一起悄悄换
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
let tabCounter = 0; // 标签序号（「新建 n」）
let idCounter = 0; // 会话 id 后缀；与序号分开计，否则每开一个标签序号跳两格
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

/** 这些标签页里有没有未保存的捕获。以引擎为准：AI 发起的、页面重新加载之前开始的都算 */
async function anyCapturing(ids: Iterable<string>): Promise<boolean> {
  for (const id of ids) {
    const s = sessions.get(id);
    if (!s) continue;
    const query = [s.api.captureState(), s.api.logCaptureState()].map((q) => q.then((r) => r[0]).catch(() => false));
    if (s.isLogCapturing || (await Promise.all(query)).includes(true)) return true;
  }
  return false;
}

/** 关闭前的确认框还开着（关标签页与关程序共用，免得叠出第二个） */
let askingClose = false;

async function confirmClose(title: string, losses: string[], okLabel = t("quit.ok")): Promise<boolean> {
  if (!IS_TAURI) return window.confirm(`${title}\n\n${losses.join("\n\n")}`);
  const { confirm } = await import("@tauri-apps/plugin-dialog");
  return confirm(losses.join("\n\n"), { title, okLabel, cancelLabel: t("common.cancel") });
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
  return `t${Date.now().toString(36)}-${(++idCounter).toString(36)}`;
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
  if (s.connected && s.stateLabel) return s.connText;
  if (s.connKind === "serial" && s.portDd.value) return `${shortPortName(s.portDd.value)} @ ${s.baudDd.value}`;
  if ((s.connKind === "tcp_client" || s.connKind === "udp_client" || s.connKind === "ssh" || s.connKind === "telnet") && s.tcpHostDd.value) {
    const proto =
      s.connKind === "udp_client" ? "UDP"
        : s.connKind === "ssh" ? "SSH"
          : s.connKind === "telnet" ? "Telnet"
            : "TCP";
    if (s.connKind === "ssh") {
      const user = (s.el.querySelector<HTMLInputElement>("#ssh-user")?.value || "").trim();
      return `${proto} ${user ? `${user}@` : ""}${s.tcpHostDd.value}:${(s.el.querySelector<HTMLInputElement>("#tcp-port") as HTMLInputElement).value || defaultPort(s.connKind)}`;
    }
    return `${proto} ${s.tcpHostDd.value}:${(s.el.querySelector<HTMLInputElement>("#tcp-port") as HTMLInputElement).value || defaultPort(s.connKind)}`;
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
  at: number,
): { targetId: string; side: "left" | "right" } | null {
  const tabs = [...strip.querySelectorAll<HTMLElement>(".tab")].filter((t) => t !== draggedTab);
  for (const t of strip.querySelectorAll(".tab")) {
    t.classList.remove("drag-over-left", "drag-over-right");
  }
  if (!tabs.length) return null;

  // 1. 如果光标在第一个其余 tab 的左半边，或更靠左
  // 新界面的会话竖着排：同一套判断，左右换成上下
  const mid = (r: DOMRect) => (DESK ? r.top + r.height / 2 : r.left + r.width / 2);
  if (at < mid(tabs[0].getBoundingClientRect())) {
    tabs[0].classList.add("drag-over-left");
    return { targetId: tabs[0].dataset.sessionId!, side: "left" };
  }

  // 2. 如果光标在最后一个其余 tab 的右半边，或更靠右（包括末尾空白区域）
  if (at > mid(tabs[tabs.length - 1].getBoundingClientRect())) {
    tabs[tabs.length - 1].classList.add("drag-over-right");
    return { targetId: tabs[tabs.length - 1].dataset.sessionId!, side: "right" };
  }

  // 3. 遍历中间各 tab
  for (const t of tabs) {
    const rect = t.getBoundingClientRect();
    if (at >= (DESK ? rect.top : rect.left) && at <= (DESK ? rect.bottom : rect.right)) {
      const isLeft = at < mid(rect);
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

/** 会话 id → 标签节点。状态事件随时会来，节点必须沿用：重建会打断正在进行的改名、点击与拖拽 */
const tabEls = new Map<string, HTMLElement>();

function renderTabs() {
  const strip = document.getElementById("tabstrip")!;
  for (const [id, el] of tabEls) {
    if (sessions.has(id)) continue;
    tabEls.delete(id);
    el.remove();
  }
  let i = 0;
  for (const [id, s] of sessions) {
    let tab = tabEls.get(id);
    if (!tab) tabEls.set(id, (tab = makeTab(id, strip)));
    if (strip.children[i] !== tab) strip.insertBefore(tab, strip.children[i] ?? null);
    i++;
    tab.classList.toggle("active", id === activeId);
    tab.title = s.lastError ? t("state.error", { e: s.lastError }) : tabTitle(s);
    // 与顶栏指示灯同一判据（连接中/重连中=脉冲，失败=红，未连接=灰）
    tab.querySelector(".tab-dot")!.className = `tab-dot ${connDotState(s.connected, s.phase, s.lastError !== null)}`;
    const label = tab.querySelector<HTMLElement>(".tab-label")!;
    if (renamingId === id) {
      if (!label.querySelector("input")) label.replaceChildren(makeRenameInput(s));
    } else {
      const title = tabTitle(s);
      if (label.textContent !== title || label.firstElementChild) label.textContent = title;
    }
  }
  syncExplodeDots();
  shell?.tabsChanged();
  const act = sessions.get(activeId);
  document.title = act ? `${tabTitle(act)} · MAXCOM` : "MAXCOM";
}

/** 建一个标签节点并接好事件；文字与状态由 renderTabs 填 */
function makeTab(id: string, strip: HTMLElement): HTMLElement {
  const tab = document.createElement("div");
  tab.className = "tab";
  tab.dataset.sessionId = id;

  const dot = document.createElement("span");
  dot.className = "tab-dot";

  const label = document.createElement("span");
  label.className = "tab-label";
  label.addEventListener("dblclick", (e) => {
    if (renamingId === id) return; // 双击输入框是选词
    e.stopPropagation();
    startRename(id);
  });

  const close = document.createElement("button");
  close.className = "tab-close";
  close.append(iconEl("close"));
  close.title = t("tab.close");
  close.addEventListener("click", (e) => {
    e.stopPropagation();
    void closeTabs(id);
  });
  close.addEventListener("auxclick", (e) => e.stopPropagation());

  tab.append(dot, label, close);
  if (DESK) {
    // 会话列表里还写着连到哪、正在跑什么（由 desk/shell.ts 填），并且能用键盘操作
    const to = document.createElement("span");
    to.className = "tab-to";
    const marks = document.createElement("span");
    marks.className = "marks";
    close.before(to, marks);
    close.title = t("desk.sess.close");
    tab.tabIndex = 0;
    tab.setAttribute("role", "listitem");
    tab.addEventListener("keydown", (e) => {
      if (e.target !== tab) return;
      const act: Record<string, () => void> = { Enter: () => activate(id), " ": () => activate(id), F2: () => startRename(id), Delete: () => void closeTabs(id) };
      if (!act[e.key]) return;
      e.preventDefault();
      act[e.key]();
    });
  }

  // ── 标签页拖拽重排（Pointer Capture 保证 WebView2 / 浏览器环境均流畅无阻）──
  tab.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    if (sessions.size <= 1) return;
    if (renamingId === id) return;
    if ((e.target as HTMLElement)?.closest(".tab-close, .mark, input")) return;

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
        // 松手处不是起点标签时浏览器可能不派发 click：不撤掉就会吃掉下一次真正的点击
        window.setTimeout(() => window.removeEventListener("click", captureClick, true), 50);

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

      const stripRect = strip.getBoundingClientRect();
      if (DESK) {
        tab.style.transform = `translateY(${dy}px)`;
        if (ev.clientY < stripRect.top + 12) strip.scrollTop -= 6;
        else if (ev.clientY > stripRect.bottom - 12) strip.scrollTop += 6;
        dropTarget = updateTabDropIndicator(strip, tab, ev.clientY);
        return;
      }
      tab.style.transform = `translateX(${dx}px)`;

      // 标签栏边缘自动横向平滑滚动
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

  tab.addEventListener("click", () => {
    activate(id);
    sessions.get(id)?.focusTerminal();
  });
  tab.addEventListener("auxclick", (e) => {
    if (e.button === 1) void closeTabs(id); // 中键关闭
  });
  tab.addEventListener("contextmenu", (e) => {
    e.preventDefault();
    e.stopPropagation(); // 不落入全局右键菜单
    openContextMenu(tabMenu(id), e.clientX, e.clientY);
  });
  return tab;
}

function tabMenu(id: string): CtxItem[] {
  const ks = [...sessions.keys()];
  const others = ks.filter((k) => k !== id);
  const after = ks.slice(ks.indexOf(id) + 1);
  return [
    { icon: "rename", label: t("tab.rename"), hint: t("tab.rename.hint"), action: () => startRename(id) },
    { icon: "duplicate", label: t(DESK ? "desk.dup" : "tab.duplicate"), hint: t("tab.duplicate.hint"), action: () => duplicateTab(id) },
    { sep: true },
    { icon: "close", label: t("tab.closeItem"), hint: "Ctrl+W", action: () => void closeTabs(id) },
    { icon: "close-others", label: t(DESK ? "desk.closeOthers" : "tab.closeOther"), enabled: !DESK || others.length > 0, action: () => void closeTabs(...others) },
    { icon: "close-right", label: t(DESK ? "desk.closeBelow" : "tab.closeRight"), enabled: !DESK || after.length > 0, action: () => void closeTabs(...after) },
  ];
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
    if (renamingId !== s.id) return; // 标签已关闭，或输入框已被收起
    renamingId = null;
    if (!cancelled) {
      s.customName = input.value.trim() || null; // 空名回退自动标题
      saveTabs();
    }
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
  if (renamingId !== null) (document.activeElement as HTMLElement | null)?.blur(); // 先提交上一个
  renamingId = id;
  renderTabs();
}

function activate(id: string) {
  if (!sessions.has(id)) return;
  closeDropdown();
  sessions.get(activeId)?.closeSerialSetup();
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

/** 到达标签页上限：提示并返回 true */
function tabsFull(): boolean {
  if (sessions.size < MAX_TABS) return false;
  sessions.get(activeId)?.setHint(t("tab.max", { n: MAX_TABS }));
  return true;
}

function newTab(): void {
  if (tabsFull()) return;
  const s = createSession(null);
  activate(s.id);
}

function duplicateTab(id: string): void {
  const src = sessions.get(id);
  if (!src || tabsFull()) return;
  const s = createSession(null, deepCopy(src.snapshot()));
  activate(s.id);
}

/** 用户要关标签页：会丢东西的先问，与关闭程序时一致。一次关好几个也只问一次，取消则一个都不关 */
async function closeTabs(...ids: string[]): Promise<void> {
  if (IS_TAURI) {
    const losses: string[] = [];
    if ((await Promise.all(ids.map((id) => transferRunning(id)))).includes(true)) losses.push(t("tab.close.transfer"));
    if (await anyCapturing(ids)) losses.push(t("tab.close.capturing"));
    if (losses.length) {
      if (askingClose) return;
      askingClose = true;
      try {
        if (!(await confirmClose(t("tab.closeItem"), losses))) return;
      } finally {
        askingClose = false;
      }
    }
  }
  ids.forEach(closeTabById);
}

function closeTabById(id: string): void {
  const s = sessions.get(id);
  if (!s) return;
  // 先算邻居（删除后 Map 里就没有它了）：优先右邻，其次左邻
  const ids = [...sessions.keys()];
  const pos = ids.indexOf(id);
  const next = ids[pos + 1] ?? ids[pos - 1] ?? "";
  if (renamingId === id) renamingId = null;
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
  s.protocolPage.onRaw(e.bytes);
  return s.terminalPage.feed(e.bytes, e.skipped);
});
onEntries((e) => {
  const s = sessions.get(e.session);
  if (!s) return;
  s.logViewPage.append(e.batch, e.skipped);
});
onState((e) => sessions.get(e.session)?.applyConnState(e.state));
onOptions((e) => sessions.get(e.session)?.applyOptions(e.options));

// ── 轮询循环（只处理活动标签；后台标签数据由引擎缓冲，事件照常追加）──
setInterval(() => {
  const s = sessions.get(activeId);
  if (!s) return;
  void s.api
    .getStats()
    .then((st: StatsSnapshot) => {
      if (s.desk) return s.desk.stats(st);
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
  if (s.isLogCapturing)
    s.api
      .logCaptureState()
      .then(([, lines]) => s.updateLogCaptureBadge(lines))
      .catch(() => {});
}, 500);

// 绘图页自带防重入（上一次没回来就跳过），波形不可见时完全不取数
setInterval(() => {
  const s = sessions.get(activeId);
  if (s?.shownPage === "plot" && !document.hidden) void s.plotPage.tick();
}, 50);

setInterval(() => {
  const s = sessions.get(activeId);
  if (!s || !(s.desk ? s.desk.tableShown : s.currentPage === "stats")) return;
  s.api
    .plotSnapshot(1)
    .then((snap) => s.statsPage.updateChannels(snap))
    .catch(() => {
      /* 未连接等 */
    });
}, 250);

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
    const was = rootStyle.getPropertyValue("zoom") || "1";
    rootStyle.setProperty("zoom", String(scaleFactor));
    // 桌面版缩放时 WebView 会报 resize，这里补上：开着的弹层据此重新摆放
    if (was !== String(scaleFactor)) window.dispatchEvent(new Event("resize"));
  }
  applyTheme(currentSettings.theme);
  if (DESK) refreshInk();
  const termTheme = terminalTheme();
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

function pickTheme(theme: string) {
  saveSettings({ ...currentSettings, theme });
}

function saveSettings(st: AppSettings) {
  const was = currentSettings;
  currentSettings = st;
  localStorage.setItem(SETTINGS_KEY, JSON.stringify(st));
  applySettingsToAll();
  if (was.explodeType !== st.explodeType || was.explodeLayout !== st.explodeLayout) shell?.tilesChanged();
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
  await reloadApp();
}

async function reloadApp(): Promise<void> {
  saveTabs();
  await Promise.allSettled([...sessions.values()].map((s) => s.api.disconnect()));
  window.location.reload();
}

/** 换界面：页面结构不同，要整页重载。会断开连接或丢东西的先问，取消就什么都不动 */
async function switchLayout(layout: LayoutId): Promise<void> {
  if (layout === currentSettings.layout || askingClose) return;
  askingClose = true;
  try {
    const losses: string[] = [];
    if (await transferRunning().catch(() => false)) losses.push(t("layout.switch.transfer"));
    if (await anyCapturing(sessions.keys())) losses.push(t("layout.switch.capturing"));
    const linked = [...sessions.values()].filter((s) => s.connected).map((s) => tabTitle(s));
    if (linked.length) losses.push(t("layout.switch.linked", { names: linked.join(t("layout.switch.sep")) }));
    if (losses.length && !(await confirmClose(t("layout.switch.title"), losses, t("layout.switch.ok")))) return;
  } finally {
    askingClose = false;
  }
  saveSettings({ ...currentSettings, layout });
  await reloadApp();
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
    resyncExplodeLogs(explodeTiles);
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

/** 格子标题上的圆点跟着连接状态走（与标签页圆点同一套规则） */
function syncExplodeDots() {
  for (const et of explodeTiles) {
    const s = sessions.get(et.sid);
    const live = et.tileEl.querySelector<HTMLElement>(".explode-tile-live");
    if (!s || !live) continue;
    const st = connDotState(s.connected, s.phase, s.lastError !== null);
    live.className = `explode-tile-live ${st}`;
    live.title = t(st === "on" ? "explode.live" : st === "busy" ? "conn.connecting" : "state.disconnected");
  }
}

/** 换容器会把收发区的 scrollTop 归零，格子大小没变时连尺寸观察都不触发 → 摆好后逐个复位 */
function resyncExplodeLogs(tiles: ExplodeTile[]) {
  for (const t of tiles) sessions.get(t.sid)?.logViewPage.resync();
}

function openExplode() {
  if (explodeOpen) return;
  const grid = document.getElementById("explode-grid");
  const overlay = document.getElementById("explode-overlay");
  if (!grid || !overlay) return;
  explodeGrid = grid;
  explodeTiles = collectExplodeTiles();
  grid.replaceChildren();
  applyStaticI18n(overlay); // 覆盖层在会话 DOM 之外，切语言时没人管它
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
  syncExplodeDots();
  resyncExplodeLogs(explodeTiles);
}

function closeExplode() {
  if (!explodeOpen) return;
  closeDropdown(); // 列表可能正挂在覆盖层上
  for (const t of explodeTiles) {
    const s = sessions.get(t.sid);
    if (s) {
      const pages = s.el.querySelector<HTMLElement>("#pages");
      if (pages) pages.appendChild(t.pageEl);
      s.switchPage(s.currentPage); // 恢复该会话页面显隐
    }
    t.tileEl.remove();
  }
  const moved = explodeTiles;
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
  resyncExplodeLogs(moved);
}

document.getElementById("explode-close")?.addEventListener("click", () => closeExplode());

// 顶栏右键 → 爆炸视图入口（避开按钮/标签格）
{
  const tb = document.getElementById("titlebar");
  if (tb) {
    tb.addEventListener("contextmenu", (e) => {
      if (e.shiftKey) return; // 保留原生菜单调试
      const tv = e.target as HTMLElement;
      if (DESK || tv.closest("button") || tv.closest(".tab")) return;
      e.preventDefault();
      e.stopPropagation();
      openContextMenu(
        [
          {
            icon: "tiles",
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
  if (!DESK) strip?.addEventListener(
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

// ── 绘图页的空格 / 方向键等快捷键：鼠标点过页外的按钮（连接、标签栏、侧栏）后焦点会留在按钮上，
//    接着按空格就又按了它一次（比如断开连接）。页内的按钮由 plotcontrols 处理；键盘操作（detail = 0）不动。
window.addEventListener(
  "click",
  (e) => {
    if (e.detail === 0 || sessions.get(activeId)?.currentPage !== "plot") return;
    const el = (e.target as HTMLElement).closest?.<HTMLElement>("button, input[type=checkbox]");
    if (el && !el.closest(".dd, #page-plot")) el.blur();
  },
  true,
);

// ── 标题栏静态标签（win-* 按钮 title 等）按当前语言落地 ──
{
  const titlebar = document.getElementById("titlebar");
  if (titlebar) applyStaticI18n(titlebar);
  applyStaticI18n(document.getElementById("explode-overlay")!);
  const themeBtn = document.getElementById("theme-btn");
  if (themeBtn) wireThemeButton(themeBtn, () => currentSettings.theme, pickTheme);
}

// ── 键盘快捷键：Ctrl+T 新建 / Ctrl+W 关闭 / Ctrl+Tab 切换 ──
window.addEventListener("keydown", (e) => {
  if (!(e.ctrlKey || e.metaKey)) return;
  const k = e.key.toLowerCase();
  // 爆炸视图里看不到标签栏，格子也是打开时定下的：不新建、不关闭、不切换，只拦下按键
  if (explodeOpen && (k === "t" || k === "w" || e.key === "Tab")) {
    e.preventDefault();
    return;
  }
  if (k === "t") {
    e.preventDefault();
    newTab();
  } else if (k === "w" && !e.shiftKey) {
    e.preventDefault();
    void closeTabs(activeId);
  } else if (e.key === "Tab") {
    e.preventDefault();
    cycleTab(e.shiftKey ? -1 : 1);
  } else if (k === "f") {
    // Ctrl+F：收发页的查找栏。preventDefault 拦掉 WebView2 内建查找条
    // （WebView2 侧已同时关闭浏览器加速键，双保险）。
    // 终端页**不接管** Ctrl+F —— 终端直通远端，远端 shell 的 Ctrl+F 有真实用途
    // （readline 的 forward-char、vim 翻页等），必须原样发给远端；
    // 终端页的查找条常驻在工具条上，纯鼠标操作，不需要快捷键。
    if (sessions.get(activeId)?.shownPage === "terminal") return;
    e.preventDefault();
    if (DESK && !sessions.get(activeId)?.logVisible) return; // 波形下面收起了日志，没有可查的
    // 爆炸视图里没有本标签的收发页：查找栏开了也看不见
    if (explodeOpen && !explodeTiles.some((et) => et.sid === activeId && et.pageEl.id === "page-logview")) return;
    sessions.get(activeId)?.openFind();
  }
});

// 串口设置面板：点别处收起，窗口变窄时跟着挪
document.addEventListener("pointerdown", (e) => void sessions.get(activeId)?.closeSerialSetup(e.target as Element), true);
window.addEventListener("resize", () => sessions.get(activeId)?.placeSerialSetup());

// Esc：一次只收一层，依次为串口设置面板、查找栏、爆炸视图。
// 终端页的查找条常驻、不需要 Esc（终端自身的 Esc 要直通远端），故不在此处理。
window.addEventListener("keydown", (e) => {
  if (e.key !== "Escape") return;
  if (shell) {
    // 新界面：先收浮窗，再退出平铺。终端里的 Esc 归设备；查找框里的 Esc 由它自己处理
    const at = document.activeElement;
    if (!at?.closest("#page-terminal") && shell.escape(at)) e.preventDefault();
    return;
  }
  const s = sessions.get(activeId);
  if (s?.closeSerialSetup()) return;
  if (s?.findOpen) {
    e.preventDefault();
    e.stopPropagation();
    s.closeFind();
  } else closeExplode();
});

// ── 自绘标题栏：最小化 / 最大化 / 关闭（Tauri 权限已在 capabilities 开启）──
if (IS_TAURI) {
  void import("@tauri-apps/api/window").then(({ getCurrentWindow, availableMonitors }) => {
    const win = getCurrentWindow();
    document.getElementById("win-min")?.addEventListener("click", () => void win.minimize());
    document.getElementById("win-max")?.addEventListener("click", () => void win.toggleMaximize());
    document.getElementById("win-close")?.addEventListener("click", () => void win.close());
    // 关闭程序：正在烧录 / 传输文件，或有未保存的捕获时，先确认再退
    void win.onCloseRequested(async (event) => {
      event.preventDefault(); // 一律先拦截，再异步判定（防 await 期间窗口已关）
      if (askingClose) return; // 已在处理：别弹第二个确认
      askingClose = true;
      try {
        const losses: string[] = [];
        if (await transferRunning()) losses.push(t("quit.transfer"));
        if (await anyCapturing(sessions.keys())) losses.push(t("quit.capturing"));
        // destroy 直接关：不再触发 closeRequested（close() 重入不生效）
        if (!losses.length || (await confirmClose(t("quit.title"), losses))) await win.destroy();
      } finally {
        askingClose = false;
      }
    });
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
  // 捕获中的按钮：点击 = 保存，放弃放在右键
  const capBtn = tv.closest?.("#capture-bin-btn.recording, #capture-log-btn.recording");
  if (S?.desk && tv.closest?.("#d-cap.recording")) return openContextMenu(S.desk.dropItems(), me.clientX, me.clientY);
  if (S && capBtn) {
    const bin = capBtn.id === "capture-bin-btn";
    items.push({
      icon: "trash",
      label: t(bin ? "log.captureBin.discard" : "log.captureLog.discard"),
      hint: t("log.capture.discard.hint"),
      action: () => void S.discardCapture(bin).catch(S.saveFailed),
    });
    openContextMenu(items, me.clientX, me.clientY);
    return;
  }
  // 新界面：顶条空白处可以平铺；日志有自己的一份菜单（选中的字在重画时要保住）
  if (DESK && S?.desk) {
    if (tv.closest?.("#titlebar, .d-top") && !tv.closest("button, input, label, .dd")) {
      return openContextMenu([{ icon: "tiles", label: t(ui.tiled ? "desk.untile.title" : "desk.tile"), action: () => shell?.tile(!ui.tiled) }], me.clientX, me.clientY);
    }
    if (tv.closest?.("#page-logview")) return openContextMenu(S.desk.logMenu(), me.clientX, me.clientY);
  }
  // 终端页：右键走 xterm 选区/粘贴（xterm 内部选区不是 DOM 选区，commonEditItems 识别不到，
  // 且粘贴应经 onData 发往端口而非改 input 值）
  if (S && S.shownPage === "terminal" && tv.closest?.(".term-host")) {
    const tpage = S.terminalPage;
    items.push({
      icon: "copy",
      label: t("ctx.copy"),
      enabled: !!tpage && tpage.getSelectionText().length > 0,
      action: () => {
        const text = tpage?.getSelectionText();
        if (text) void writeClipboard(text).then((ok) => ok || S.setHint(t("ctx.copy.fail")));
      },
    });
    items.push({
      icon: "paste",
      label: t("ctx.paste"),
      hint: t("ctx.paste.hint"),
      action: () =>
        void navigator.clipboard
          .readText()
          .then((text) => tpage?.pasteTerm(text))
          .catch(() => S.setHint(t("ctx.paste.failTerm"))),
    });
    items.push({ icon: "select-all", label: t("ctx.selectAll"), action: () => tpage?.selectAllTerm() });
  } else {
    if (S && S.currentPage === "plot") {
      const cell = tv.closest?.(".plot-cell") as HTMLElement | null;
      if (cell) {
        const chAttr = cell.dataset.ch;
        items.push({
          icon: "image",
          label: t("ctx.copyPng"),
          hint: t("ctx.copyPng.hint"),
          action: () => {
            const ch = chAttr === undefined ? null : Number(chAttr);
            void (DESK ? S.plotPage.copyImage(ch) : S.plotPage.copyChartPng(ch));
          },
        });
        items.push({
          icon: "file-csv",
          label: t("ctx.exportCsv"),
          hint: chAttr === undefined ? t("ctx.exportCsv.all") : S.plotPage.labelFor(Number(chAttr)),
          action: () => void S.plotPage.exportCsv(chAttr === undefined ? null : Number(chAttr)),
        });
        items.push({
          label: t("ctx.exportCsvView"),
          hint: t("ctx.exportCsv.all"),
          action: () => void S.plotPage.exportCsv(null, true),
        });
        items.push({ sep: true });
      } else if (tv.closest?.("#plot-bars") || tv.closest?.("#plot-holder")) {
        items.push({
          icon: "file-csv",
          label: t("ctx.exportCsv"),
          hint: t("ctx.exportCsv.all"),
          action: () => void S.plotPage.exportCsv(null),
        });
        items.push({ sep: true });
      }
    }
    items.push(...commonEditItems((msg) => S?.setHint(msg)));
  }
  // 顶置弹出接收窗口（收发页/终端页右键）：独立置顶小窗实时显示本会话接收区
  if (S && S.connected && (DESK ? tv.closest?.(".term-host") : S.currentPage === "terminal" || S.currentPage === "logview")) {
    items.push({ sep: true });
    items.push({
      icon: "pin",
      label: t("ctx.popupReceive"),
      hint: t("ctx.popupReceive.hint"),
      action: () => S.popout(S.shownPage === "terminal" ? "terminal" : "logview"),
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

// ── 新界面的外壳：侧栏、浮窗、平铺。要在建会话之前接好 ──
const shell: Shell | null = DESK
  ? wireShell({
      sessions,
      active: () => sessions.get(activeId),
      activate,
      sessMenu: tabMenu,
      swap: (id, target) => {
        const ks = [...sessions.keys()];
        reorderSessions(id, target, ks.indexOf(id) < ks.indexOf(target) ? "right" : "left");
      },
      dot: (s) => connDotState(s.connected, s.phase, s.lastError !== null),
      tiles: () => ({ type: currentSettings.explodeType, layout: currentSettings.explodeLayout }),
      setTiles: (v) => saveSettings({ ...currentSettings, explodeType: v.type ?? currentSettings.explodeType, explodeLayout: v.layout ?? currentSettings.explodeLayout }),
    })
  : null;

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

// 绘图探针（仅回归/调试用）：读视口状态、手动推进演示数据，让浏览器用例不依赖时钟。
(window as unknown as { __MAXCOM_PLOT_PROBE__?: unknown }).__MAXCOM_PLOT_PROBE__ = {
  state: () => sessions.get(activeId)?.plotPage.debugState(),
  tick: () => sessions.get(activeId)?.plotPage.tick(),
  /** 停表并推进 n 个点 / 组 */
  feed: (n: number) => {
    const m = (sessions.get(activeId)?.api as { plot?: MockPlot } | undefined)?.plot;
    if (m) m.manual = true;
    m?.feed(n);
  },
};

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
