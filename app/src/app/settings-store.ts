// 窗口内的全局偏好与 MCP 状态。新建标签读取同一份状态，保存后同步所有已打开的标签。
import { persistLang, type Lang } from "../i18n";
import { IS_TAURI, type makeApi, mcpStatus, mcpSetEnabled, mcpSetPort } from "../api";
import type { McpStatus } from "../types";
import { DEFAULT_NUM_FMT, normalizeNumFmt, type NumFmtDigits, type NumFmtMode } from "../numfmt";
import { applyTheme, onSystemThemeChange, terminalTheme } from "../theme";
import type { CaptureLogFormat } from "../capture";

// 爆炸视图布局类型（hyprland 风格平铺）
export type ExplodeLayout = "master" | "grid" | "dwindle";
export type ExplodeType = "terminal" | "logview";

// ── 设置（全局共享：字体/字号/配色跨标签一致）──
export type PortNameMode = "auto" | "system" | "product";
export interface AppSettings {
  portName: PortNameMode;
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
export const DEFAULT_SETTINGS: AppSettings = {
  portName: "auto",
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

function loadSettings(): AppSettings {
  try {
    const raw = JSON.parse(localStorage.getItem(SETTINGS_KEY) ?? "{}") as Partial<AppSettings>;
    const st = { ...DEFAULT_SETTINGS, ...raw };
    if (st.portName !== "system" && st.portName !== "product") st.portName = "auto";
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
    const rawScale = Number(st.uiScale);
    st.uiScale = Number.isFinite(rawScale) && rawScale > 0
      ? Math.min(300, Math.max(50, rawScale))
      : DEFAULT_SETTINGS.uiScale;
    return st;
  } catch {
    return { ...DEFAULT_SETTINGS };
  }
}

interface SettingsTarget {
  renderPorts(): void;
  applySettings(settings: AppSettings, theme: ReturnType<typeof terminalTheme>): void;
  settingsPanel: { applyMcpStatus(info: McpStatus | null): void };
  api: Pick<ReturnType<typeof makeApi>, "disconnect">;
}

export type SettingsStore = ReturnType<typeof createSettingsStore>;

export function createSettingsStore(sessions: ReadonlyMap<string, SettingsTarget>) {
  let currentSettings = loadSettings();
  const listeners = new Set<() => void>();

  /**
   * 最近一次取到的 MCP 状态。缓存它是为了新建标签页能立即渲染设置页里的那张卡，
   * 而不必每个标签页都打一次 IPC（状态是全局的，与标签页数量无关）。
   */
  let lastMcpStatus: McpStatus | null = null;

  /** 把 MCP 状态广播给所有标签页的设置页（每个标签页各有一份设置页 DOM） */
  function applyMcpStatusToAll(info: McpStatus | null): void {
    lastMcpStatus = info;
    for (const s of sessions.values()) s.settingsPanel.applyMcpStatus(info);
  }

  /** 最近一次下发给原生 WebView 的缩放系数（避免启动时重复调用 setZoom IPC） */
  let appliedZoom: number | null = null;
  let zoomReady: Promise<void> = Promise.resolve();

  /** 应用界面整体缩放（DPI）：桌面端走原生 WebView setZoom，浏览器端走 CSS zoom */
  function applyZoom(): Promise<void> {
    const rootStyle = document.documentElement.style;
    const scaleFactor = (currentSettings.uiScale || 100) / 100;
    if (IS_TAURI) {
      rootStyle.removeProperty("zoom");
      if (appliedZoom === scaleFactor) return zoomReady;
      appliedZoom = scaleFactor;
      const task = import("@tauri-apps/api/webview")
        .then(({ getCurrentWebview }) => getCurrentWebview().setZoom(scaleFactor))
        .catch((e) => {
          appliedZoom = null;
          console.error("setZoom failed:", e);
        });
      zoomReady = task;
      return task;
    }
    appliedZoom = scaleFactor;
    const was = rootStyle.getPropertyValue("zoom") || "1";
    rootStyle.setProperty("zoom", String(scaleFactor));
    // 桌面版缩放时 WebView 会报 resize，这里补上：开着的弹层据此重新摆放
    if (was !== String(scaleFactor)) window.dispatchEvent(new Event("resize"));
    zoomReady = Promise.resolve();
    return zoomReady;
  }

  function initialize() {
    applyTheme(currentSettings.theme);
    // 尽早发起界面缩放，让桌面端 setZoom 与 restoreTabs() 并行完成；
    // 默认 100% 时 WebView 初始就是 1.0，不阻塞启动页淡出。
    if (!IS_TAURI || currentSettings.uiScale !== 100) void applyZoom();

    // 跟随系统时监听系统深浅色变化（终端配色也要一起换）
    onSystemThemeChange(() => {
      if (currentSettings.theme === "system") applySettingsToAll();
    });
  }

  // ── 设置广播：字体/字号跨所有标签共享 ──
  function applySettingsToAll() {
    const rootStyle = document.documentElement.style;
    rootStyle.setProperty("--log-size", `${currentSettings.logSize}px`);
    rootStyle.setProperty("--log-family", currentSettings.logFamily);
    // 界面整体缩放（DPI）：优先使用 Tauri 2 原生 WebView setZoom
    // 原生缩放由浏览器引擎处理视口缩放与 DPI，不影响 CSS 像素到视口坐标的映射，
    // 彻底避免 CSS zoom 导致鼠标事件坐标与 DOM getBoundingClientRect 错位（如 uPlot 十字线偏移、xterm 文本选中偏离等）
    void applyZoom();
    applyTheme(currentSettings.theme);
    const termTheme = terminalTheme();
    for (const s of sessions.values()) s.applySettings(currentSettings, termTheme);
  }

  function pickTheme(theme: string) {
    saveSettings({ ...currentSettings, theme });
  }

  function saveSettings(st: AppSettings) {
    const renamePorts = currentSettings.portName !== st.portName;
    currentSettings = st;
    if (renamePorts) {
      // 直接用各标签页缓存的枚举结果改名，不重新扫描设备，也不重连。
      for (const s of sessions.values()) s.renderPorts();
    }
    localStorage.setItem(SETTINGS_KEY, JSON.stringify(st));
    applySettingsToAll();
    // 爆炸视图的显示页/布局取自 currentSettings，只在打开时读取一次；
    // 若此刻覆盖层正开着，改设置必须立刻重建，否则用户会看到「改了设置没反应」。
    for (const listener of listeners) listener();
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

  function syncMcp() {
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

  return {
    get current() { return currentSettings; },
    get mcp() { return lastMcpStatus; },
    get zoomReady() { return zoomReady; },
    initialize,
    syncMcp,
    applyMcpStatusToAll,
    applySettingsToAll,
    changeLanguage,
    saveSettings,
    pickTheme,
    onSave(listener: () => void) { listeners.add(listener); },
  };
}
