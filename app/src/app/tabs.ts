// 标签页的创建、排序、切换、关闭和快照持久化。
import { t } from "../i18n";
import { IS_TAURI, closeSession, transferRunning, setActiveSession } from "../api";
import { defaultPort } from "../connform";
import { closeDropdown } from "../dropdown";
import { openContextMenu } from "../contextmenu";
import { iconEl } from "../icons";
import { wireProject } from "./project";
import { SessionApp } from "./session-controller";
import { createExplode } from "./explode";
import { createSettingsStore } from "./settings-store";
import { shortPortName } from "./labels";

// ══════════════════════════ 标签页管理器（模块级）══════════════════════════
export const sessions = new Map<string, SessionApp>();
export let activeId = "";
let tabCounter = 0; // 标签序号（「新建 n」）
let idCounter = 0; // 会话 id 后缀；与序号分开计，否则每开一个标签序号跳两格
let renamingId: string | null = null;
let lastSnapJson = "";

export const settings = createSettingsStore(sessions);
export const explode = createExplode(sessions, tabTitle, settings);
const template: HTMLElement[] = [];
const host = {
  root: document.getElementById("session-root")!,
  template,
  sessions,
  settings,
  renderTabs,
  saveTabs,
  markSnapDirty,
};

function deepCopy<T>(v: T): T {
  return JSON.parse(JSON.stringify(v)) as T;
}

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

async function confirmClose(title: string, losses: string[]): Promise<boolean> {
  const { confirm } = await import("@tauri-apps/plugin-dialog");
  return confirm(losses.join("\n\n"), { title, okLabel: t("quit.ok"), cancelLabel: t("common.cancel") });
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
const closeProject = new WeakMap<SessionApp, () => void>();
const MAX_TABS = 12;

function newSessionId(): string {
  return `t${Date.now().toString(36)}-${(++idCounter).toString(36)}`;
}

function createSession(name: string | null, snap?: Record<string, string>, id?: string): SessionApp {
  const s = new SessionApp(host, id ?? newSessionId(), ++tabCounter, name, snap);
  sessions.set(s.id, s);
  s.settingsPanel.wireSettings();
  closeProject.set(s, wireProject(s, ({ name, snapshot }) => {
    if (tabsFull()) return;
    const imported = createSession(name || null, snapshot);
    activate(imported.id);
    saveTabs();
  }));
  return s;
}

/** 自动标题：自定义名 > 连接态标签 > 连接参数 > 序号 */
function tabTitle(s: SessionApp): string {
  if (s.customName) return s.customName;
  if (s.connected && s.stateLabel) return s.connText;
  if (s.connKind === "tcp_server") return t("conn.tcpServer") + " " + s.serverAddress;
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
    if (v.el.parentElement === host.root) {
      host.root.appendChild(v.el);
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
    tab.querySelector(".tab-dot")!.className = `tab-dot ${s.dotState}`;
    const label = tab.querySelector<HTMLElement>(".tab-label")!;
    if (renamingId === id) {
      if (!label.querySelector("input")) label.replaceChildren(makeRenameInput(s));
    } else {
      const title = tabTitle(s);
      if (label.textContent !== title || label.firstElementChild) label.textContent = title;
    }
  }
  explode.syncDots();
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
    if (e.button === 1) void closeTabs(id); // 中键关闭
  });
  tab.addEventListener("contextmenu", (e) => {
    e.preventDefault();
    e.stopPropagation(); // 不落入全局右键菜单
    openContextMenu(
      [
        { icon: "rename", label: t("tab.rename"), hint: t("tab.rename.hint"), action: () => startRename(id) },
        { icon: "duplicate", label: t("tab.duplicate"), hint: t("tab.duplicate.hint"), action: () => duplicateTab(id) },
        { sep: true },
        { icon: "close", label: t("tab.closeItem"), hint: "Ctrl+W", action: () => void closeTabs(id) },
        {
          icon: "close-others",
          label: t("tab.closeOther"),
          action: () => {
            void closeTabs(...[...sessions.keys()].filter((k) => k !== id));
          },
        },
        {
          icon: "close-right",
          label: t("tab.closeRight"),
          action: () => {
            const ks = [...sessions.keys()];
            void closeTabs(...ks.slice(ks.indexOf(id) + 1));
          },
        },
      ],
      e.clientX,
      e.clientY,
    );
  });
  return tab;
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

export function newTab(): void {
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
export async function closeTabs(...ids: string[]): Promise<void> {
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
  closeProject.get(s)?.();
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

export function cycleTab(dir: 1 | -1): void {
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

export async function requestQuit(destroy: () => Promise<void>) {
  if (askingClose) return; // 已在处理：别弹第二个确认
  askingClose = true;
  try {
    const losses: string[] = [];
    if (await transferRunning()) losses.push(t("quit.transfer"));
    if (await anyCapturing(sessions.keys())) losses.push(t("quit.capturing"));
    // destroy 直接关：不再触发 closeRequested（close() 重入不生效）
    if (!losses.length || (await confirmClose(t("quit.title"), losses))) await destroy();
  } finally {
    askingClose = false;
  }
}

export function wireTabs() {
  // 主入口先填好图标，再克隆会话模板。所有标签页都从相同的初始 DOM 开始。
  for (const node of host.root.children) template.push(node.cloneNode(true) as HTMLElement);
  host.root.replaceChildren();

  setInterval(() => {
    const s = sessions.get(activeId);
    if (!s) return;
    const j = JSON.stringify(s.snapshot());
    if (j !== lastSnapJson) {
      lastSnapJson = j;
      saveTabs();
    }
  }, 1200);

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
}

// ── 启动：恢复持久化标签页（无存档则开一张默认页）──
export function restoreTabs() {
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
}
