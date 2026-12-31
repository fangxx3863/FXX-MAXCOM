// MAXCOM 主窗口入口。装配全局交互与引擎事件路由，最后恢复标签和设置。
import "./styles.css";
import { t, applyStaticI18n } from "./i18n";
import { IS_TAURI, IS_MOBILE, onRaw, onEntries, onState, onOptions } from "./api";
import type { McpStatus, PlotSnapshotDto, StatsSnapshot } from "./types";
import { applyIcons } from "./icons";
import { wireHelpTips } from "./help-tip";
import { wireThemeButton } from "./theme";
import { openUrl as openExternal } from "@tauri-apps/plugin-opener";
import type { MockPlot } from "./mockplot";
import { activeId, closeTabs, cycleTab, explode, newTab, restoreTabs, sessions, settings, wireTabs } from "./app/tabs";
import { fmtBytes } from "./app/labels";
import { wireWindow } from "./app/window";
import { wireContextMenu } from "./app/context-menu";

settings.initialize();

// 手机/平板 UA 时标记 <html data-platform=mobile>，供 styles.css 对移动端做
// 专属布局门控（桌面 UA 永不匹配，故不触发，桌面布局不受影响）。
if (IS_MOBILE) {
  document.documentElement.setAttribute("data-platform", "mobile");
}

// 图标先填进静态 DOM 再留档模板：后面每个标签页克隆出来就带图标，不会闪
applyIcons(document);
wireHelpTips();
wireTabs();

// ── 全局事件路由：负载带 session 标签，分发到对应标签页 ──
onRaw((e) => {
  const s = sessions.get(e.session);
  if (!s) return;
  s.protocolPage.onRaw(e.bytes, e.skipped);
  return s.terminalPage.feed(e.bytes, e.skipped);
});
onEntries((e) => {
  const s = sessions.get(e.session);
  if (!s || s.waitForFreshLog) return;
  s.logViewPage.append(e.batch, e.skipped);
});
onState((e) => sessions.get(e.session)?.applyConnState(e.state));
onOptions((e) => sessions.get(e.session)?.applyOptions(e.options));

// 标签圆点和爆炸视图也显示非活动会话的状态。每秒只读状态，不重新打开设备。
if (IS_TAURI) {
  setInterval(() => {
    for (const s of sessions.values()) void s.checkConnState();
  }, 1000);
}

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
  if (s.isLogCapturing)
    s.api
      .logCaptureState()
      .then(([, lines]) => s.updateLogCaptureBadge(lines))
      .catch(() => {});
}, 500);

// 绘图页自带防重入（上一次没回来就跳过），波形不可见时完全不取数
setInterval(() => {
  const s = sessions.get(activeId);
  if (s?.currentPage === "plot" && !document.hidden) void s.plotPage.tick();
}, 50);

setInterval(() => {
  const s = sessions.get(activeId);
  if (s?.currentPage !== "stats") return;
  s.api
    .plotSnapshot(1)
    .then((snap) => s.statsPage.updateChannels(snap))
    .catch(() => {
      /* 未连接等 */
    });
}, 250);

explode.wire();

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
  if (themeBtn) wireThemeButton(themeBtn, () => settings.current.theme, settings.pickTheme);
}

// ── 键盘快捷键：Ctrl+T 新建 / Ctrl+W 关闭 / Ctrl+Tab 切换 ──
window.addEventListener("keydown", (e) => {
  if (!(e.ctrlKey || e.metaKey)) return;
  const k = e.key.toLowerCase();
  // 爆炸视图里看不到标签栏，格子也是打开时定下的：不新建、不关闭、不切换，只拦下按键
  if (explode.isOpen && (k === "t" || k === "w" || e.key === "Tab")) {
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
    if (sessions.get(activeId)?.currentPage === "terminal") return;
    e.preventDefault();
    // 爆炸视图里没有本标签的收发页：查找栏开了也看不见
    if (explode.isOpen && !explode.showsLog(activeId)) return;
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
  const s = sessions.get(activeId);
  if (s?.closeSerialSetup()) return;
  if (s?.findOpen) {
    e.preventDefault();
    e.stopPropagation();
    s.closeFind();
  } else explode.close();
});

wireWindow();
wireContextMenu();

if (!import.meta.env.DEV) {
  window.addEventListener("keydown", (e) => {
    if (e.key === "F5" || ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key.toLowerCase() === "r")) {
      e.preventDefault();
    }
  });
}

restoreTabs();
settings.applySettingsToAll();
settings.syncMcp();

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
  settings.applyMcpStatusToAll(s);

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

// 启动页淡出移除（HTML 内联元素，零依赖首帧即显）。
// 桌面端配置了非 100% 缩放时，等原生 setZoom 完成并重绘后再淡出，避免进主页时从 100% 跳一下。
{
  const splash = document.querySelector<HTMLElement>("#splash");
  if (splash) {
    const fadeOut = () => {
      splash.style.transition = "opacity .25s ease";
      splash.style.opacity = "0";
      window.setTimeout(() => splash.remove(), 280);
    };
    if (IS_TAURI && settings.current.uiScale !== 100) {
      let done = false;
      const finish = () => {
        if (done) return;
        done = true;
        window.clearTimeout(fallback);
        fadeOut();
      };
      const fallback = window.setTimeout(finish, 1200);
      void settings.zoomReady.then(() => {
        if (done) return;
        requestAnimationFrame(() => requestAnimationFrame(finish));
      });
    } else {
      fadeOut();
    }
  }
}
