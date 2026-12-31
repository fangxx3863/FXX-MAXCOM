// 置顶弹出接收窗口（popup.html 独立入口）：仅渲染某会话的收发/终端接收区，实时镜像。
// 由主窗口菜单「弹出并顶置接收窗口」创建（win11 任务管理器双击弹出风格）。
import "./styles.css";
import { IS_TAURI, makeApi, resetWrites, onEntries, onRaw, onState } from "./api";
import { LogViewPage } from "./pages/logview";
import { TerminalPage } from "./pages/terminal";
import { t } from "./i18n";
import { iconText } from "./icons";
import { applyTheme, onSystemThemeChange, terminalTheme } from "./theme";

const qs = new URLSearchParams(location.search);
const session = qs.get("session") ?? "";
const type = qs.get("type") === "terminal" ? "terminal" : "logview";

// 主题：popup 窗口无 <html data-theme>，按主窗口持久化设置恢复（缺省深色），主窗口换主题时跟着换
let theme: unknown;
try {
  const saved = JSON.parse(localStorage.getItem("maxcom.settings") ?? "{}");
  theme = saved.theme;
  if (saved.uiScale && saved.uiScale !== 100) {
    const factor = saved.uiScale / 100;
    if (IS_TAURI) {
      void import("@tauri-apps/api/webview")
        .then(({ getCurrentWebview }) => getCurrentWebview().setZoom(factor))
        .catch(() => {});
    } else {
      document.documentElement.style.setProperty("zoom", String(factor));
    }
  }
} catch {
  /* 忽略坏数据 */
}
applyTheme(theme);

let onThemeApplied = () => {};
const retheme = () => {
  applyTheme(theme);
  onThemeApplied();
};
onSystemThemeChange(retheme);
// 主窗口改设置会写 localStorage，同源的其他窗口收到 storage 事件
window.addEventListener("storage", (e) => {
  if (e.key !== "maxcom.settings") return;
  try {
    theme = JSON.parse(e.newValue ?? "{}").theme;
  } catch {
    return;
  }
  retheme();
});

const root = document.getElementById("pop-root")!;
root.className = "popup-body";
root.style.height = "100%";

if (!session) {
  const msg = document.createElement("div");
  msg.className = "popup-bar";
  msg.textContent = t("popup.noSession");
  root.appendChild(msg);
} else {
  const api = makeApi(session);
  if (type === "terminal") {
    // 终端：完整 xterm 面板（可读可发），实时镜像该会话原始流
    const term = new TerminalPage(root, api);
    term.bindEncoding(session, qs.get("encoding") ?? "auto");
    let peer: string | undefined;
    let replay = false;
    onState((e) => {
      if (e.session !== session) return;
      const next = e.state.tcp_peer;
      if (!e.state.connected || replay !== (e.state.kind === "replay")) term.resetDecoder();
      replay = e.state.kind === "replay";
      if (next !== peer) {
        resetWrites(session);
        term.clear();
        peer = next;
      }
    });
    term.syncPtySize();
    term.setTheme(terminalTheme());
    onThemeApplied = () => term.setTheme(terminalTheme());
    onRaw((e) => {
      if (e.session === session) return term.feed(e.bytes, e.skipped);
    }, session);
  } else {
    // 收发：时间戳-触发式日志视图，实时镜像该会话 entries 批
    const bar = document.createElement("div");
    bar.className = "popup-bar";
    const auto = document.createElement("input");
    auto.type = "checkbox";
    auto.checked = true;
    const autoLabel = document.createElement("label");
    autoLabel.className = "chk";
    autoLabel.append(auto, document.createTextNode(t("log.autoscroll")));
    const spacer = document.createElement("span");
    spacer.className = "spacer";
    const clearBtn = document.createElement("button");
    clearBtn.append(...iconText("trash", t("common.clear")));
    bar.append(autoLabel, spacer, clearBtn);
    const view = document.createElement("div");
    view.id = "log-view";
    view.tabIndex = 0; // 点过之后翻页键才归它；清空后内容不足一屏时浏览器自带的可聚焦会失效
    root.append(bar, view);
    const page = new LogViewPage(view, { autoscroll: auto, getTsMode: () => "none" });
    clearBtn.addEventListener("click", () => page.clear());
    onEntries((e) => {
      if (e.session === session) page.append(e.batch, e.skipped);
    }, session);
    onState((e) => {
      if (e.session === session && e.state.connected && e.state.kind !== "tcp_server") page.closeOpenRow();
    });
  }
}

// 初始化完成标记（供 popup 回归测试断言）
(window as unknown as { __MAXCOM_POPUP_READY__?: boolean }).__MAXCOM_POPUP_READY__ = true;
