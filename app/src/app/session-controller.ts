// 单个标签页的生命周期、连接状态、页面与快照协调。
import { t, applyStaticI18n } from "../i18n";
import {
  type SessionOptionsDto,
  IS_TAURI,
  IS_MOBILE,
  makeApi,
  closeSession,
  pickSavePath,
  listProbes,
  listChips,
  listUsbDevices,
  listHidDevices,
  saveTextFile,
  terminalPopupOpen,
} from "../api";
import {
  defaultPort,
  formatRttAddress,
  isUserPort,
  parsePort,
  parseHexAddress,
  portAfterKindSwitch,
  hidConfig,
  hidDeviceKey,
  matchDeviceKey,
  parseBaud,
  parseDeviceKey,
  usbDeviceKey,
} from "../connform";
import type { ConnConfig, ConnKind, ConnPhase, ConnState, PortInfo, UsbDeviceInfo } from "../types";
import { closeDropdown, createDropdown, type DropdownHandle } from "../dropdown";
import { setDeviceItems } from "../devicelist";
import { flattenChips, withAuto } from "../chips";
import { engineText, labelText } from "../enginetext";
import { clampInput } from "../numinput";
import type { terminalTheme } from "../theme";
import { viewH, viewW } from "../viewport";
import { TerminalPage } from "../pages/terminal";
import { receiveEncodings } from "../terminal-decoder";
import { LogViewPage } from "../pages/logview";
import { PlotPage } from "../pages/plot";
import { PlotControls } from "../plotcontrols";
import { StatsPage } from "../pages/stats";
import { FlashPage, type FlashRunConfig } from "../pages/flash";
import { SshSettings } from "../ssh-settings";
import { RulesPanel, type RulesSnapshot } from "../pages/rules";
import { ProtocolPage } from "../pages/protocol";
import { AutomationPage } from "../pages/automation";
import { ToolsPage } from "../pages/tools";
import { captureStem, downloadTextFile, resolveLogFmt } from "../capture";
import { MultiSend } from "./multi-send";
import { SettingsPanel } from "./settings-panel";
import type { AppSettings, SettingsStore } from "./settings-store";
import {
  connDotState, displayLabel, formatPortLabel, hex4, hidDeviceLabel, phaseOf,
  setBtnLabel, shortPortName, usbDeviceLabel, type DotState,
} from "./labels";

type PageId = "terminal" | "logview" | "plot" | "stats" | "flash" | "protocol" | "automation" | "tools" | "settings";
const PAGES: readonly PageId[] = ["terminal", "logview", "plot", "stats", "flash", "protocol", "automation", "tools", "settings"];

const BAUD_PRESETS = [
  "1200", "2400", "4800", "9600", "14400", "19200", "28800", "38400", "57600",
  "76800", "115200", "230400", "250000", "460800", "500000", "921600",
  "1000000", "1152000", "1500000", "2000000",
];

// RTT 常见目标芯片不再内置硬编码列表：芯片候选一律由 probe-rs 提供（见 loadChips），
// 浏览器演示模式由 api.ts 的 DEMO_CHIP_FAMILIES 兜底。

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

/** 与 styles.css「小窗口下的收发页」的两档条件一致；移动端另有布局 */
const smallWindow = () => !IS_MOBILE && window.matchMedia("(max-width: 900px), (max-height: 560px)").matches;
const lowWindow = () => !IS_MOBILE && window.matchMedia("(max-height: 460px)").matches;

/** 拔出后仍能按当前显示策略标注上次选中的端口。 */
const PORT_INFO = new Map<string, PortInfo>();

/** 由标签管理器注入。控制器不导入 tabs 或持有全局活动标签。 */
interface SessionHost {
  root: HTMLElement;
  template: readonly HTMLElement[];
  sessions: ReadonlyMap<string, SessionApp>;
  settings: SettingsStore;
  renderTabs(): void;
  saveTabs(): void;
  markSnapDirty(): void;
}

// ══════════════════════════ 单个会话（一个标签页）══════════════════════════
export class SessionApp {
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
  /** 链路正常但需要用户知道的状况 */
  linkNotice = "";
  private tcpPeer?: string;

  currentPage: PageId = "logview";

  // ── 查找（Ctrl+F）──
  // 每个会话一份查找状态：切标签时各自保留自己的词与当前命中位置。
  /** 查找词（空 = 未开启查找） */
  findQuery = "";
  /** 当前查找栏是否展开 */
  findOpen = false;

  // 定时器
  private hintTimer: number | null = null;
  private notice: { msg: string; isError: boolean } | null = null; // 尚未收起的提示
  private quickFilterTimer: number | null = null;
  /** 查找输入去抖（长日志下每键一次全量扫描） */
  private findInputTimer: number | null = null;

  api: ReturnType<typeof makeApi>;
  private ssh: SshSettings;
  terminalPage!: TerminalPage;
  logViewPage!: LogViewPage;
  plotPage!: PlotPage;
  statsPage!: StatsPage;
  flashPage!: FlashPage;
  rulesPanel!: RulesPanel;
  protocolPage!: ProtocolPage;
  toolsPage!: ToolsPage;
  private automation!: AutomationPage;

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
  plotControls!: PlotControls;

  private readonly sender: MultiSend;
  readonly settingsPanel: SettingsPanel;

  /** 开启 HEX 显示前用户选的分包方式：关闭 HEX 后恢复。null=未处于 HEX 锁定时 */
  private hexPreSplit: string | null = null;

  /** 本会话的收发/终端 page 容器（爆炸视图会把它们移出 this.el，缓存后 q() 仍可回退查找） */
  private pageEls: HTMLElement[] = [];
  /** 日志捕获的开始时刻（进行中非 null），用于默认文件名 */
  private logCaptureStart: number | null = null;
  private savingLog = false;

  /** 是否正在捕获日志（供关闭确认等模块级判断） */
  get isLogCapturing(): boolean {
    return this.logCaptureStart !== null;
  }

  constructor(
    private readonly host: SessionHost,
    id: string,
    seqNo: number,
    name: string | null,
    snap?: Record<string, string>,
  ) {
    this.id = id;
    this.seqNo = seqNo;
    this.customName = name;
    this.el = document.createElement("div");
    this.el.className = "session-ui hidden-session";
    for (const n of host.template) this.el.appendChild(n.cloneNode(true));
    // 静态标签（data-i18n）按当前语言落地
    applyStaticI18n(this.el);

    this.api = makeApi(id, () => this.replayReadOnly);
    this.ssh = new SshSettings(this.el, this.api);

    // 快照派生数据先解析（页面构造时要用）
    let rules0: Partial<RulesSnapshot> = {};
    if (snap?.["rulesjson"]) {
      try {
        rules0 = JSON.parse(snap["rulesjson"]) as Partial<RulesSnapshot>;
      } catch {
        /* 忽略坏数据 */
      }
    }
    this.sender = new MultiSend({
      id,
      api: this.api,
      q: (selector) => this.q(selector),
      blocked: () => this.replayReadOnly || this.serverWithoutPeer,
      baud: () => this.baudDd.value,
      syncDirMark: () => this.syncDirMark(),
      setHint: (message, isError) => this.setHint(message, isError),
      saveTabs: host.saveTabs,
      markSnapDirty: host.markSnapDirty,
    }, snap?.["msjson"]);

    this.wireConnectionArea();
    this.wirePages(rules0);
    // 捕获本会话 .page 容器引用：爆炸视图移动 pageEl 后，q() 回退仍能命中
    this.pageEls = Array.from(this.el.querySelectorAll<HTMLElement>(".page"));
    this.wireLogBar();
    this.wirePanels();
    this.sender.wire();
    this.wireCapture();
    this.plotControls = new PlotControls(this.q("#page-plot"), this.plotPage, this.api);
    this.settingsPanel = new SettingsPanel(host.settings, (selector) => this.q(selector), this.logViewPage);
    this.settingsPanel.applySettingsInputs(host.settings.current);
    this.settingsPanel.applyMcpStatus(host.settings.mcp);
    this.syncDirMark();

    host.root.appendChild(this.el);

    if (snap) this.applySnapshot(snap);
    else this.plotControls.push(); // 新标签页没有可恢复的设置；引擎没有格式就不解析，MCP 直接连上时会丢掉开头的数据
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

  applySettings(currentSettings: AppSettings, termTheme: ReturnType<typeof terminalTheme>) {
    this.settingsPanel.applySettingsInputs(currentSettings);
    this.terminalPage.setFontSize(currentSettings.termSize);
    this.terminalPage.setTheme(termTheme);
    this.logViewPage.refreshRowHeight();
    this.logViewPage.setRowsPerPage(currentSettings.logPageRows);
    this.syncDirMark();
    // 统计表格式：即时重渲染（不必等下一轮 50ms 快照：设置页与统计页可能同时开着预览）
    this.statsPage.setFormat({ mode: currentSettings.numFmtMode, digits: currentSettings.numFmtDigits });
  }

  // ── 顶栏连接区 ──
  private wireConnectionArea() {
    this.connTypeDd = createDropdown({
      items: [
        { value: "serial", label: t("conn.serial") },
        { value: "tcp_client", label: t("conn.tcp") },
        { value: "tcp_server", label: t("conn.tcpServer") },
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
        if (this.connected && !this.replayReadOnly && this.connKind === "serial" && this.baudRate() !== null) {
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
      items: receiveEncodings(),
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

    this.q("#more-serial").addEventListener("click", () => {
      this.q("#serial-setup").classList.toggle("hidden");
      this.placeSerialSetup();
    });
    this.q("#setup-ok").addEventListener("click", () => this.closeSerialSetup());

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
    const choices = this.q("#tcp-bind-field datalist");
    choices.id = "tcp-addresses-" + this.seqNo;
    this.q("#tcp-bind").setAttribute("list", choices.id);
    this.q("#tcp-bind").addEventListener("change", () => this.host.saveTabs());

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
    if (pop.classList.contains("hidden") || at?.closest(".serial-setup-wrap, .dd-popup")) return false; // 列表可能移到了面板外面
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

  private ports: PortInfo[] = [];
  private portRefresh = 0;

  renderPorts() {
    const selected = PORT_INFO.get(this.portDd.value);
    const mode = this.host.settings.current.portName;
    setDeviceItems(this.portDd, "port",
      this.ports.map((p) => ({ value: p.device, label: formatPortLabel(p, mode) })),
      selected && formatPortLabel(selected, mode));
  }

  async refreshPorts() {
    const turn = ++this.portRefresh;
    try {
      const ports = await this.api.listPorts();
      if (turn !== this.portRefresh) return;
      this.ports = ports;
      for (const p of ports) PORT_INFO.set(p.device, p);
      this.renderPorts();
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
    const server = this.connKind === "tcp_server";
    this.q("#tcp-port").classList.toggle("hidden", !isNetwork && !server);
    this.q("#tcp-bind-field").classList.toggle("hidden", !server);
    this.q("#auto-reconnect").closest("label")!.classList.toggle("hidden", server);
    this.q("#ssh-user").classList.toggle("hidden", !isSsh);
    this.renderConnUI();
  }

  private syncSsh() {
    this.ssh.sync(this.connKind === "ssh", this.isBusy(), this.connected && this.linkedKind === "ssh");
  }

  /** 连接过程进行中（连接中 / 自动重连中）——此时连接按钮显示「取消」 */
  private isBusy(): boolean {
    return this.phase === "connecting" || this.phase === "reconnecting";
  }

  /** 断开 / 取消还没返回时，新连接要等它，后台校准也不能提前把旧连接重新点亮。 */
  private releasing: Promise<void> | null = null;
  private checkingState = false;
  /** 上次上报的实际类型，独立于正在编辑的「下次连接」下拉框。 */
  private linkedKind?: ConnState["kind"];
  private loadingReplay = false;

  private get replayReadOnly() {
    return this.loadingReplay || this.linkedKind === "replay";
  }

  /** 文件读取期间先关掉旧发送任务。即使设备状态事件漏到，也从引擎核对一次。 */
  async openReplay<T>(load: () => Promise<T>): Promise<T> {
    if (this.connected || this.opening || this.releasing || this.loadingReplay || this.isBusy()) {
      throw new Error(t("project.busy"));
    }
    this.loadingReplay = true;
    this.sender.changePeer();
    this.renderConnUI();
    try {
      const progress = await load();
      if (this.host.sessions.get(this.id) === this) await this.syncConnState();
      return progress;
    } finally {
      this.loadingReplay = false;
      if (this.host.sessions.get(this.id) === this) this.renderConnUI();
    }
  }
  /** 断开后清屏才启用，旧链路仍在排空的日志不应再次进入显示区。 */
  waitForFreshLog = false;
  /** 正在发起连接：期间的重复点击不理会 */
  private opening = false;
  /** 每次断开 +1：排队等着的连接据此知道自己已被取消 */
  private linkTurn = 0;
  /** 状态事件和本地主动操作都会使旧查询失效。 */
  private stateSeq = 0;

  private async toggleConnect(forceConnect = false) {
    if (this.loadingReplay || (forceConnect && this.replayReadOnly)) return;
    if (!this.host.sessions.has(this.id)) return; // 标签页已关：「烧录并运行」烧完才走到这里
    // 已连接 → 断开；连接中 / 自动重连中 → 「取消」。
    // 界面先变，不等握手返回（SSH 最长 20s），也要能掐断自动重连循环
    if (!forceConnect && (this.connected || this.isBusy())) {
      const busy = this.isBusy();
      this.linkTurn++;
      this.setConnPhase("disconnected");
      const pending = this.release(busy, this.releasing);
      this.releasing = pending;
      try {
        await pending;
      } finally {
        if (this.releasing === pending) this.releasing = null;
      }
      return;
    }
    if (this.opening) return;
    this.opening = true;
    try {
      await this.openLink();
    } finally {
      this.opening = false;
    }
  }

  private async release(cancel: boolean, prev: Promise<void> | null) {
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
    const ssh = cfg.type === "ssh" ? this.ssh.options() : undefined;
    let backend = this.connected;
    // 立刻把按钮切成「取消 + 转圈」：connect 只是「开始连接」，结果经 state 事件回来
    // （连接失败也走事件 → 顶栏红点 + 错误文案，不再弹模态框打断操作）
    this.setConnPhase("connecting");
    await this.releasing;
    try {
      const st = await this.api.connState();
      if (st.connected && st.kind === "replay") {
        this.applyConnState(st, true);
        return;
      }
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
      await this.api.connect(cfg, ssh);
    } catch (e) {
      // 仅前置错误会同步 reject（参数非法 / 会话已被占用 / 线程创建失败）
      if (turn === this.linkTurn) this.setConnPhase("disconnected", String(e));
      this.setHint(t("conn.connectError", { e }));
    }
    // 发起期间点了取消或关了标签页：两条命令到引擎的先后不定，连接可能排在后面才开始
    if (!this.host.sessions.has(this.id)) return closeSession(this.id);
    if (turn !== this.linkTurn) await this.api.disconnect().catch(() => {});
    await this.syncConnState();
  }

  /**
   * 断开 / 连接返回后与引擎核对一次：界面是先变的，引擎的实际状态可能不同
   * （MCP 同时在操作、连接被拒绝时原有连接还在）。查询期间又来了事件就重查，免得用旧结果盖掉新状态。
   */
  private async syncConnState(background = false) {
    const turn = this.linkTurn;
    for (let i = 0; i < 5; i++) {
      const seq = this.stateSeq;
      const st = await this.api.connState().catch(() => null);
      if (!st || this.host.sessions.get(this.id) !== this || turn !== this.linkTurn) return;
      if (seq !== this.stateSeq) {
        if (background) return; // 期间有新事件或用户操作，下次再校准
        continue;
      }
      if (st.connected !== this.connected || phaseOf(st) !== this.phase ||
          (st.attempt ?? 0) !== this.reconnectAttempt || (st.error ?? null) !== this.lastError ||
          (st.label && displayLabel(st.label) !== this.stateLabel) ||
          (st.connected && (st.tcp_peer !== this.tcpPeer || (st.notice ?? "") !== this.linkNotice || (st.kind && st.kind !== this.linkedKind)))) {
        this.applyConnState(st, true);
      }
      return;
    }
  }

  /** 事件仍负责即时反馈。事件漏到时按会话校准，不重叠查询，也不干扰连接或释放。 */
  async checkConnState() {
    if (this.opening || this.releasing || this.checkingState) return;
    this.checkingState = true;
    try {
      await this.syncConnState(true);
    } finally {
      this.checkingState = false;
    }
  }

  /** 顶栏的波特率；填错时提示并返回 null，不拿别的值代替 */
  private baudRate(): number | null {
    const baud = parseBaud(this.baudDd.value);
    if (baud.ok) return baud.value;
    this.setHint(t("conn.badBaud", { v: this.baudDd.value }));
    return null;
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
        alert(t("conn.noPort"));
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
        alert(t("conn.badRttAddr", { v: addrRaw }));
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
        alert(t("conn.noUsb"));
        return null;
      }
    } else if (this.connKind === "hid") {
      const key = this.hidDeviceDd.value;
      const report_id = clampInput(this.q("#hid-report-id"), 0);
      const strip_report_id = this.q<HTMLInputElement>("#hid-strip").checked;
      cfg = hidConfig(key, report_id, strip_report_id);
      if (!key) {
        alert(t("conn.noHid"));
        return null;
      }
    } else {
      const host = this.tcpHostDd.value;
      const portEl = this.q<HTMLInputElement>("#tcp-port");
      const portRaw = portEl.value;
      const parsed = parsePort(portRaw, this.connKind);
      if (portEl.validity.badInput || !parsed.ok) {
        alert(t("conn.badPort", { v: portRaw }));
        return null;
      }
      const port = parsed.value;
      if (this.connKind === "tcp_server") {
        // 监听地址独立于客户端的远端历史，切换模式时不能用远端主机名绑定本机。
        const bind = this.q<HTMLInputElement>("#tcp-bind");
        bind.value = bind.value.trim() || "127.0.0.1";
        return { type: "tcp_server", host: bind.value, port };
      }
      if (this.connKind === "ssh") {
        cfg = {
          type: "ssh",
          host,
          port,
          username: this.q<HTMLInputElement>("#ssh-user").value.trim(),
          password: this.ssh.options().sshKey ? undefined : this.q<HTMLInputElement>("#ssh-pass").value,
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
      for (const s of this.host.sessions.values()) s.refreshTcpHostItems();
    }
    return cfg;
  }

  /** 烧录页“一键运行”：把探针/芯片信息带回顶栏 RTT 配置并自动连接 */
  private connectRttAfterFlash(cfg: FlashRunConfig) {
    if (!this.host.sessions.has(this.id)) return; // 烧录期间标签页已关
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

  /** 界面上显示的连接标签；stateLabel 保持引擎原文（捕获文件名取自它） */
  get connText(): string {
    const label = labelText(this.stateLabel ?? "");
    if (!this.connected || this.linkedKind !== "tcp_server") return label;
    const peer = this.tcpPeer ? t("tcp.peer", { peer: this.tcpPeer }) : t("tcp.wait");
    return peer + " · " + label.replace("TCP Server", t("conn.tcpServer"));
  }

  get serverAddress(): string {
    const ip = this.q<HTMLInputElement>("#tcp-bind").value.trim() || "127.0.0.1";
    const host = ip.includes(":") && !ip.startsWith("[") ? "[" + ip + "]" : ip;
    return host + ":" + (this.q<HTMLInputElement>("#tcp-port").value || defaultPort("tcp_server"));
  }

  private get serverWithoutPeer(): boolean {
    return (this.connected ? this.linkedKind : this.connKind) === "tcp_server" && !this.tcpPeer;
  }

  get dotState(): DotState {
    if (this.connected && this.serverWithoutPeer) return "listening";
    return connDotState(this.connected, this.phase, this.lastError !== null);
  }

  /** 切换客户端不会关闭监听会话，发送队列、定时器和分块文件仍须在这里分界。 */
  private changePeer(next?: string, sourceChanged = false) {
    if (this.tcpPeer === next && !sourceChanged) return;
    this.tcpPeer = next;
    this.sender.changePeer();
    this.terminalPage.clear();
  }

  /** 连接状态事件（引擎推送，经全局路由进入） */
  applyConnState(s: ConnState, queried = false) {
    // 主动断开期间迟到的旧链路事件不能再次点亮绿灯、解开清屏保护或重放 DTR/RTS。
    // 若断开命令实际失败，release() 会在命令返回后主动核对。
    if (!queried && this.releasing && (s.connected || s.phase === "reconnecting" || s.phase === "connecting")) return;
    this.stateSeq++;
    const wasConnected = this.connected;
    // 后端的 connecting 在旧队列排空后发出。即便随后漏掉 connected，也要接住新连接首包。
    if (!queried && s.phase === "connecting") this.waitForFreshLog = false;
    const kindChanged = this.linkedKind !== s.kind;
    const wasReplay = this.linkedKind === "replay";
    this.linkedKind = s.connected ? s.kind : undefined;
    if (!s.connected || s.label?.startsWith("Offline replay") || (s.kind === "tcp_server" && s.tcp_peer !== this.tcpPeer)) this.automation.stop();
    this.connected = s.connected;
    // 回放与真实链路之间不能继承文件分块、定时器、循环发送和排队中的写入。
    this.changePeer(this.linkedKind === "tcp_server" ? s.tcp_peer : undefined, wasReplay !== (this.linkedKind === "replay"));
    this.phase = phaseOf(s);
    this.reconnectAttempt = s.attempt ?? 0;
    // 空 label（连接中/已取消）保留上一次的连接标签，避免顶栏文案闪空
    if (s.label) this.stateLabel = displayLabel(s.label);
    // 链路类型回填：连接可能是 **MCP/AI 侧发起**的，此时顶栏「连接类型」下拉还停在
    // 用户上次的选择上，会显示成另一种传输（例如真连串口却显示 TCP）。
    // 只在链路确实可用时回填；断开态不回填，让用户的选择留着便于原样重连。
    // 注意只回填**类型**、不动地址输入：那些字段是用户"下一次连接"的填写区，
    // 本次链路的确切目标由顶栏 #conn-label（引擎给的 label）权威表示。
    if (s.connected && s.kind && s.kind !== "replay" && s.kind !== this.connKind && (!queried || kindChanged || !wasConnected)) {
      this.switchConnKind(s.kind, true);
      this.host.markSnapDirty(); // 可能是后台标签，定时比对只看当前标签
    }
    this.lastError = s.error ?? null;
    this.linkNotice = (s.connected && s.notice) || "";
    if (s.connected) {
      this.waitForFreshLog = false;
      // 实际的连接事件要封行（自动重连的断开事件可能已被合并）；核对到的提示文字变化不封行。
      // 服务器的换客边界随日志按序送达，不能在较早到达的状态事件里抢先截断半行。
      if (!wasConnected || kindChanged || (!queried && s.kind !== "tcp_server")) this.logViewPage.closeOpenRow();
    }
    if (!s.connected) this.terminalPage.clear();
    else if (this.isRemoteTerminal()) this.terminalPage.syncPtySize();
    this.protocolPage.setConnected(s.connected && this.linkedKind !== "replay" && !this.serverWithoutPeer);
    this.renderConnUI();
    this.host.renderTabs();
    if (s.connected && !wasConnected && this.linkedKind !== "replay") this.onLinkUp();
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
    this.stateSeq++; // 让用户点击之前发出的状态查询失效
    this.phase = phase;
    this.reconnectAttempt = 0;
    if (phase === "connecting") {
      this.connected = false;
      this.lastError = null; // 新一次尝试：清掉上次的失败原因
    } else if (phase === "disconnected" || phase === "cancelled") {
      this.connected = false;
      this.lastError = error;
    }
    if (!this.connected) { this.automation.stop(); this.changePeer(); }
    if (error !== null) this.lastError = error;
    this.renderConnUI();
    this.host.renderTabs();
  }

  /**
   * 渲染连接区（按钮 + 顶栏指示灯 + 连接标签 + 状态栏）。
   * 顶栏圆点与标签页圆点共用 connDotState（同一会话颜色永远一致）。
   */
  private renderConnUI() {
    this.syncSsh();
    const busy = this.isBusy();
    const hasError = !this.connected && this.lastError !== null;

    // 按钮：连接 / 连接中（取消，带转圈）/ 断开
    const btn = this.q<HTMLButtonElement>("#connect-btn");
    btn.disabled = this.loadingReplay;
    const server = (this.connected ? this.linkedKind : this.connKind) === "tcp_server";
    btn.textContent = busy ? t("conn.cancel")
      : this.connected ? t(server ? "tcp.stop" : "conn.disconnect")
      : t(server ? "tcp.start" : "conn.connect");
    this.sender.updateAvailability();
    btn.classList.toggle("danger", this.connected && !busy);
    btn.classList.toggle("busy", busy);
    btn.title = busy ? t("conn.cancelHint") : "";

    // 顶栏指示灯
    const dot = this.q("#conn-state");
    dot.className = `dot ${this.dotState}`;
    dot.title = hasError
      ? t("state.error", { e: this.lastError ?? "" })
      : this.phase === "reconnecting"
        ? t("conn.reconnecting", { n: String(this.reconnectAttempt) })
        : this.phase === "connecting"
          ? t("conn.connecting")
          : this.connected
            ? (this.serverWithoutPeer ? t("tcp.wait") : t("state.connected"))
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
  }

  /** 状态栏左端：平时是连接状态；看不见发送区的提示时（不在收发页，或窗口很矮）借它显示提示 */
  private renderStatusBar(busy = this.isBusy(), hasError = !this.connected && this.lastError !== null) {
    const sb = this.q("#sb-state");
    if (this.notice && (this.currentPage !== "logview" || lowWindow())) {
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
          ? (this.serverWithoutPeer ? this.connText : t("state.connectedWith", { label: this.connText }))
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
    this.hintTimer = window.setTimeout(() => {
      hint.textContent = "";
      this.notice = null;
      this.renderStatusBar(); // 按此刻的连接状态重画：提示期间状态可能已经变了
    }, 4000);
  }

  // ── 页面构建与切换 ──
  private wirePages(rules0: Partial<RulesSnapshot>) {
    this.terminalPage = new TerminalPage(this.q("#page-terminal"), this.api, (msg) => this.setHint(msg));
    this.terminalPage.bindEncoding(this.id, this.encodingDd.value, (value) => {
      this.encodingDd.setValue(value);
      this.applyLogOptions();
      this.host.markSnapDirty();
    });
    this.logViewPage = new LogViewPage(this.q("#log-view"), {
      autoscroll: this.q<HTMLInputElement>("#autoscroll"),
      getTsMode: () => this.tsModeDd.value,
    });
    // 小窗关闭的通知可能丢（主窗口期间重载过）：回到主终端打字时再核对一次
    this.q("#page-terminal").addEventListener("focusin", (e) => {
      if ((e.target as HTMLElement).classList.contains("xterm-helper-textarea")) void this.reclaimPty();
    });
    this.plotPage = new PlotPage(this.q("#page-plot"), this.api);
    this.plotPage.onNotice = (msg, isError) => this.setHint(msg, isError);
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
    );
    // 规则面板：初始规则来自标签快照；变更即推本会话引擎，值级持久化交给轮询
    this.rulesPanel = new RulesPanel(this.el, this.api, rules0, this.host.saveTabs);
    // 协议页：传输复用本会话顶部栏连接（发送走 api.send，响应走 onRaw 原始流）
    this.protocolPage = new ProtocolPage(
      this.q("#page-protocol"), this.api, () => this.connected && !this.replayReadOnly && !this.serverWithoutPeer,
      this.plotPage.appendSignals.bind(this.plotPage),
    );
    // 工具页：纯前端计算器目录，不依赖连接
    this.toolsPage = new ToolsPage(this.q("#page-tools"));
    this.automation = new AutomationPage(this.q("#page-automation"), this.id,
      () => this.connected && !this.serverWithoutPeer && !this.stateLabel?.startsWith("Offline replay"));

    // 控制条悬停时垂直滚轮 → 左右滚动（窄 tile 下控制条横滚更顺手）
    this.wireControlScrollHijack();

    this.el.querySelectorAll<HTMLButtonElement>("#sidebar button").forEach((btn) => {
      btn.addEventListener("click", () => this.switchPage(btn.dataset.page as PageId));
    });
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
    this.currentPage = id;
    for (const p of PAGES) this.q(`#page-${p}`).classList.toggle("hidden", p !== id);
    this.el.querySelectorAll<HTMLButtonElement>("#sidebar button").forEach((b) =>
      b.classList.toggle("active", b.dataset.page === id),
    );
    this.renderStatusBar();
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
      if (this.isLogCapturing) void this.api.setLogCaptureHex(on); // 捕获的内容跟随显示
      this.applyHexSplitLock(on);
    });

    this.q("#clear-log").addEventListener("click", () => {
      // 后端会先排空旧连接的日志，再分发新连接状态和首批数据。只拦清空后的旧尾批。
      this.waitForFreshLog = !this.connected;
      this.logViewPage.clear();
      void this.api.clearLog();
    });

    this.q("#save-history-btn").addEventListener("click", () => void this.saveHistory().catch(this.saveFailed));

    this.q("#quick-filter").addEventListener("input", (e) => {
      const v = (e.target as HTMLInputElement).value;
      if (this.quickFilterTimer !== null) window.clearTimeout(this.quickFilterTimer);
      this.quickFilterTimer = window.setTimeout(() => this.logViewPage.setQuickFilter(v), 150);
    });

    this.q("#toggle-multistr").addEventListener("click", () => this.q("#multistr-panel").classList.toggle("hidden"));
    this.q("#ms-close").addEventListener("click", () => this.q("#multistr-panel").classList.add("hidden"));
    // 小窗口下两块面板浮在同一位置：打开一块就收起另一块。挂在父级上 = 在两个按钮各自的处理之后
    const asides = { "toggle-multistr": this.q("#multistr-panel"), "toggle-rules": this.q("#rules-panel") };
    this.q("#log-controls").addEventListener("click", (e) => {
      const id = (e.target as Element).closest("button")?.id;
      if ((id !== "toggle-multistr" && id !== "toggle-rules") || !smallWindow()) return;
      if (!asides[id].classList.contains("hidden")) asides[id === "toggle-rules" ? "toggle-multistr" : "toggle-rules"].classList.add("hidden");
    });

    // ── 查找栏交互 ──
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
    if (this.findInputTimer !== null) window.clearTimeout(this.findInputTimer);
    this.findInputTimer = null;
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
    if (this.findInputTimer !== null) window.clearTimeout(this.findInputTimer);
    this.findInputTimer = null;
    const v = this.q<HTMLInputElement>("#find-input").value;
    this.findQuery = v;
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
    if (this.currentPage === "terminal") {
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
    this.terminalPage.setEncoding(this.encodingDd.value);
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
    this.terminalPage.setEncoding(this.encodingDd.value);
    // HEX 显示期间只能超时分包：AI 选的换行分包先记下，关掉 HEX 后生效。
    // 传来的是整份选项，「超时分包」多半只是眼下强制的那个，不能当成新的选择
    const held = this.hexPreSplit !== null && o.log.split_mode !== "timeout";
    if (held) this.hexPreSplit = o.log.split_mode;
    this.splitModeDd.setValue(held ? "timeout" : o.log.split_mode);
    this.q<HTMLInputElement>("#idle-timeout").value = String(o.log.idle_timeout_ms);
    this.syncIdleTimeout();
    if (held) this.applyLogOptions();
    this.showCapturing(o.capturing);
    this.host.markSnapDirty(); // 同上：改的可能是后台标签
  }

  private showCapturing(on: boolean) {
    const btn = this.q("#capture-bin-btn");
    if (btn.classList.toggle("recording", on)) setBtnLabel(btn, t("log.captureBin.stop"));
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

  private wireCapture() {
    // 接收捕获（二进制 + 日志两个独立功能）
    this.q("#capture-bin-btn").addEventListener("click", () =>
      // 保存失败时捕获仍在，按钮保持「停止并保存」，可换个位置再存
      void this.toggleBinaryCapture().catch((e) => this.setHint(t("log.captureBin.error", { e }))),
    );
    this.q("#capture-log-btn").addEventListener("click", () => void this.toggleLogCapture().catch(this.saveFailed));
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
  private syncDirMark() {
    const on = (this.host.settings.current.logDirMark ?? true) && this.sender.localEchoOn();
    this.logViewPage.setDirMark(on);
  }

  private captureBaseName(device: string): string {
    return this.customName || PORT_INFO.get(device)?.description || shortPortName(device) || device;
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
    if (kind === "tcp_server") return "TCP_Server_" + this.serverAddress;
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
      const fmt = resolveLogFmt(this.host.settings.current.captureLogFormat, this.tsModeDd.value);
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
    const btn = this.q("#capture-log-btn");
    btn.classList.toggle("recording", on);
    setBtnLabel(btn, t(on ? "log.captureLog.stop" : "log.captureLog"));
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
      setBtnLabel(btn, t("log.captureBin.stopsize", { size: (size / 1024).toFixed(1) }));
    }
  }

  /** 日志捕获徽标（行数） */
  updateLogCaptureBadge(lines: number) {
    if (this.isLogCapturing) setBtnLabel(this.q("#capture-log-btn"), t("log.captureLog.stopsize", { size: lines }));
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
    r["conn.tcpbind"] = this.q<HTMLInputElement>("#tcp-bind").value.trim();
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
    this.sender.writeSnapshot(r);
    Object.assign(r, this.plotControls.snapshot());
    r["rulesjson"] = JSON.stringify(this.rulesPanel.snapshot());
    r["msjson"] = this.sender.rowsJson();
    r["protjson"] = JSON.stringify(this.protocolPage.snapshot());
    r["tooljson"] = JSON.stringify(this.toolsPage.snapshot());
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
    if (g("conn.tcpbind")) this.q<HTMLInputElement>("#tcp-bind").value = g("conn.tcpbind");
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
    this.sender.restore(r);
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
  }

  /** 销毁：停定时器 + 摘 DOM；后端会话由 closeSession 回收 */
  destroy() {
    this.automation.destroy();
    this.sender.destroy();
    for (const h of [this.hintTimer, this.quickFilterTimer, this.findInputTimer]) if (h !== null) window.clearTimeout(h);
    this.linkTurn++; // 还在排队的连接作罢
    this.protocolPage.destroy();
    this.plotPage.destroy();
    this.terminalPage.dispose();
    this.logViewPage.dispose();
    this.flashPage.dispose();
    this.el.remove();
  }
}
