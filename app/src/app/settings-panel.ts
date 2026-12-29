// 每个标签页各有一套设置控件，所有写操作经全局设置存储广播。
import { t, getLang, type Lang } from "../i18n";
import { mcpSetEnabled, mcpSetPort } from "../api";
import type { McpStatus } from "../types";
import {
  DEFAULT_NUM_FMT,
  NUM_FMT_LIMITS,
  clampDigits,
  formatNumber,
  isNumFmtMode,
  type NumFmt,
  type NumFmtMode,
} from "../numfmt";
import { clampInput } from "../numinput";
import { buildThemeGrid, markTheme } from "../theme";
import type { LogViewPage } from "../pages/logview";
import type { CaptureLogFormat } from "../capture";
import {
  DEFAULT_SETTINGS, type AppSettings, type ExplodeType, type ExplodeLayout, type PortNameMode, type SettingsStore,
} from "./settings-store";

/** 位数输入框的标签文案随模式变化：同一个框在小数位/有效位数/尾数小数位三种语义间切换 */
const NUM_FMT_LABEL_KEYS: Record<NumFmtMode, string> = {
  auto: "settings.numFmtDigitsDecimal",
  decimal: "settings.numFmtDigitsDecimal",
  significant: "settings.numFmtDigitsSignificant",
  sci: "settings.numFmtDigitsSci",
};

/** 复制成功：按钮文字短暂变为「已复制」（复制是高频小动作，不值得弹提示） */
function flashCopyLabel(btn: HTMLButtonElement): void {
  btn.textContent = t("settings.mcpCopied");
  window.setTimeout(() => {
    btn.textContent = t("settings.mcpCopy");
  }, 1200);
}

export class SettingsPanel {
  constructor(
    private readonly store: SettingsStore,
    private readonly q: <T extends HTMLElement>(selector: string) => T,
    private readonly logViewPage: LogViewPage,
  ) {}

  // ── 设置页输入框（每会话一份 DOM，值全局同步）──
  applySettingsInputs(st: AppSettings) {
    this.q<HTMLSelectElement>("#set-port-name").value = st.portName;
    (this.q("#set-log-size") as HTMLInputElement).value = String(st.logSize);
    (this.q("#set-log-family") as HTMLSelectElement).value = st.logFamily;
    (this.q("#set-term-size") as HTMLInputElement).value = String(st.termSize);
    markTheme(this.q("#set-theme"), st.theme);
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
  private applyNumFmtControls(st: AppSettings) {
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
    const { saveSettings, pickTheme, applyMcpStatusToAll, changeLanguage } = this.store;
    const portName = this.q<HTMLSelectElement>("#set-port-name");
    portName.addEventListener("change", () => saveSettings({ ...this.store.current, portName: portName.value as PortNameMode }));
    const logSizeInput = this.q<HTMLInputElement>("#set-log-size");
    const logFamilySel = this.q<HTMLSelectElement>("#set-log-family");
    const termSizeInput = this.q<HTMLInputElement>("#set-term-size");
    logSizeInput.addEventListener("change", () =>
      saveSettings({ ...this.store.current, logSize: clampInput(logSizeInput, DEFAULT_SETTINGS.logSize, false) }),
    );
    logFamilySel.addEventListener("change", () => saveSettings({ ...this.store.current, logFamily: logFamilySel.value }));
    termSizeInput.addEventListener("change", () =>
      saveSettings({ ...this.store.current, termSize: clampInput(termSizeInput, DEFAULT_SETTINGS.termSize) }),
    );
    const themeGrid = this.q("#set-theme");
    themeGrid.setAttribute("aria-label", t("settings.theme"));
    buildThemeGrid(themeGrid, this.store.current.theme, pickTheme);
    const chartStyleSel = this.q<HTMLSelectElement>("#set-chart-style");
    chartStyleSel.addEventListener("change", () =>
      saveSettings({ ...this.store.current, chartStyle: chartStyleSel.value }),
    );
    const rememberWinInput = this.q<HTMLInputElement>("#set-remember-window");
    if (rememberWinInput) {
      rememberWinInput.addEventListener("change", () => {
        const enabled = rememberWinInput.checked;
        saveSettings({ ...this.store.current, rememberWindowState: enabled });
        if (!enabled) {
          localStorage.removeItem("maxcom_window_state");
        }
      });
    }
    // 界面整体缩放（DPI）：即时生效并持久化；100% 时浏览器退回默认（zoom:1）
    const uiScaleSel = this.q<HTMLSelectElement>("#set-ui-scale");
    if (uiScaleSel) {
      uiScaleSel.addEventListener("change", () =>
        saveSettings({ ...this.store.current, uiScale: Number(uiScaleSel.value) || DEFAULT_SETTINGS.uiScale }),
      );
    }
    // 捕获日志时间戳格式：持久化，下次捕获生效
    const logFmtSel = this.q<HTMLSelectElement>("#set-capture-log-fmt");
    if (logFmtSel) {
      logFmtSel.addEventListener("change", () =>
        saveSettings({ ...this.store.current, captureLogFormat: logFmtSel.value as CaptureLogFormat }),
      );
    }
    // 收发区懒加载每页行数：持久化 + 即时生效（重建窗口）
    const pageRowsInput = this.q<HTMLInputElement>("#set-log-page-rows");
    if (pageRowsInput) {
      pageRowsInput.addEventListener("change", () => {
        saveSettings({ ...this.store.current, logPageRows: clampInput(pageRowsInput, DEFAULT_SETTINGS.logPageRows) });
        this.logViewPage.setRowsPerPage(this.store.current.logPageRows);
      });
    }
    // 收发区方向标记：持久化 + 即时生效（可见性还要看本标签页回显，见 syncDirMark）
    const dirMarkInput = this.q<HTMLInputElement>("#set-log-dir-mark");
    if (dirMarkInput) {
      dirMarkInput.addEventListener("change", () =>
        saveSettings({ ...this.store.current, logDirMark: dirMarkInput.checked }),
      );
    }
    // 爆炸视图：显示类型 + 布局方式（即时生效，下次打开爆炸视图应用）
    const explodeTypeSel = this.q<HTMLSelectElement>("#set-explode-type");
    if (explodeTypeSel) {
      explodeTypeSel.addEventListener("change", () =>
        saveSettings({ ...this.store.current, explodeType: explodeTypeSel.value as ExplodeType }),
      );
    }
    const explodeLayoutSel = this.q<HTMLSelectElement>("#set-explode-layout");
    if (explodeLayoutSel) {
      explodeLayoutSel.addEventListener("change", () =>
        saveSettings({ ...this.store.current, explodeLayout: explodeLayoutSel.value as ExplodeLayout }),
      );
    }
    // 数值显示（统计表）：切模式只改 mode，位数按模式各存一份（见 numfmt.ts 的 NumFmtDigits）
    const numFmtModeSel = this.q<HTMLSelectElement>("#set-num-fmt-mode");
    if (numFmtModeSel) {
      numFmtModeSel.addEventListener("change", () => {
        const mode: NumFmtMode = isNumFmtMode(numFmtModeSel.value) ? numFmtModeSel.value : DEFAULT_NUM_FMT.mode;
        saveSettings({ ...this.store.current, numFmtMode: mode });
      });
    }
    const numFmtDigitsInput = this.q<HTMLInputElement>("#set-num-fmt-digits");
    if (numFmtDigitsInput) {
      numFmtDigitsInput.addEventListener("change", () => {
        const mode = this.store.current.numFmtMode;
        const d = clampDigits(mode, numFmtDigitsInput.value);
        // 越界/非法输入不落库：先把框拨回合法值，避免「界面显示 99、实际按 10 生效」
        numFmtDigitsInput.value = String(d);
        saveSettings({ ...this.store.current, numFmtDigits: { ...this.store.current.numFmtDigits, [mode]: d } });
      });
    }
    this.q("#set-reset").addEventListener("click", () =>
      // 保留 MCP 开关与端口：它们是「功能性」设置，不属于「恢复外观默认」的语义范围，
      // 顺手把它打开/改回默认会让用户以为安全设置被重置了
      saveSettings({
        ...DEFAULT_SETTINGS,
        mcpEnabled: this.store.current.mcpEnabled,
        mcpPort: this.store.current.mcpPort,
      }),
    );
    // AI 接入（MCP）：状态是全局的，但每个标签页各有一份设置页 DOM，故变更后广播到所有卡片
    const mcpPortInput = this.q<HTMLInputElement>("#set-mcp-port");
    if (mcpPortInput) {
      mcpPortInput.addEventListener("change", () => {
        const port = Number(mcpPortInput.value);
        if (!Number.isInteger(port) || port < 1 || port > 65535) {
          // 非法输入不落库：先退回当前值，等用户改对再说（避免把脏值持久化）
          mcpPortInput.value = String(this.store.current.mcpPort);
          return;
        }
        saveSettings({ ...this.store.current, mcpPort: port });
        void mcpSetPort(port).then(applyMcpStatusToAll);
      });
    }
    const mcpEnabledInput = this.q<HTMLInputElement>("#set-mcp-enabled");
    if (mcpEnabledInput) {
      mcpEnabledInput.addEventListener("change", () => {
        const on = mcpEnabledInput.checked;
        saveSettings({ ...this.store.current, mcpEnabled: on });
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
