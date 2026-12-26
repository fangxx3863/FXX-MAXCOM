// 新界面的外壳：窗口多宽就怎么排、两侧栏和分隔条、浮窗、会话列表上的标记、顶条右边的按钮。
// 只管整个窗口的事；一个会话怎么显示在 session.ts，平铺在 tiles.ts。
import { t } from "../i18n";
import type { SessionApp } from "../main";
import type { CtxItem } from "../contextmenu";
import { viewH, viewW } from "../viewport";
import { sessionHtml, titleHtml, treeHtml } from "./layout";
import { dragBar, menuAt, setText, setTitle, show, zoomOf } from "./kit";
import { hooks, LEFT_W, rightOpen, saveUi, setRight, ui, type Size } from "./state";
import { buildTiles, clearTiles, paintTiles, tiledIds } from "./tiles";
import type { Run } from "./session";
import type { ExplodeLayout } from "../tiling";

/** 主程序给外壳用的：会话有哪些、切换、新建、关闭 */
export interface ShellHost {
  sessions: ReadonlyMap<string, SessionApp>;
  active(): SessionApp | undefined;
  activate(id: string): void;
  /** 会话的右键菜单 */
  sessMenu(id: string): CtxItem[];
  /** 把 id 挪到 target 的位置 */
  swap(id: string, target: string): void;
  dot(s: SessionApp): string;
  tiles(): { type: "logview" | "terminal"; layout: ExplodeLayout };
  setTiles(v: { type?: "logview" | "terminal"; layout?: ExplodeLayout }): void;
}
export interface Shell {
  openWin(id: "settings" | "tools"): void;
  /** 切了画面或会话，两侧栏和发送条要跟着变 */
  pageChanged(): void;
  tabsChanged(): void;
  /** 平铺看什么、怎么排变了 */
  tilesChanged(): void;
  tile(on: boolean): void;
  /** Esc 收起一层；收了返回 true */
  escape(at: Element | null): boolean;
}

/** 启动时把页面换成新界面的结构；要赶在主程序找控件之前 */
export function mountDesk(): void {
  const bar = document.getElementById("titlebar")!;
  const win = document.getElementById("win-controls")!;
  bar.innerHTML = titleHtml();
  bar.querySelector(".d-tr")!.append(win);
  const tree = document.createElement("section");
  tree.id = "d-tree";
  tree.innerHTML = treeHtml();
  const edge = document.createElement("div");
  edge.id = "d-vbar";
  edge.className = "vbar";
  edge.title = t("desk.resize");
  bar.after(tree, edge);
  document.getElementById("session-root")!.innerHTML = sessionHtml();
}

/** 计算工具的分组：嵌入式调试最常用的在前 */
export const TOOL_GROUPS: [string, string[]][] = [
  ["desk.tools.data", ["number-base", "checksum", "fraction"]],
  ["desk.tools.circuit", ["ohm", "voltage-divider", "current-divider", "parallel-series-res", "parallel-series-cap", "led-resistor", "time-constant", "filter", "reactance", "555", "thermistor", "capacitor-safe-discharge", "battery-life", "three-phase"]],
  ["desk.tools.mark", ["color-code", "smd-resistor", "smd-capacitor"]],
  ["desk.tools.pcb", ["trace-impedance", "pcb-trace-width", "wire-gauge"]],
  ["desk.tools.signal", ["dbm-watt", "db-linear", "attenuator", "bandwidth", "frequency-wavelength", "audio-db"]],
  ["desk.tools.unit", ["capacitance-conversion", "inductance", "length", "weight", "volume", "temperature", "pressure", "energy", "force", "power"]],
];

const WIN = { settings: [560, 500], tools: [640, 420] } as const;
const byId = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const setData = (k: string, v: string | null) => {
  const d = document.body.dataset;
  if (v === null) delete d[k];
  else if (d[k] !== v) d[k] = v;
};
const setVar = (k: string, v: string) => {
  const st = document.documentElement.style;
  if (st.getPropertyValue(k) !== v) st.setProperty(k, v);
};

export function wireShell(host: ShellHost): Shell {
  // ── 排版 ──
  /** 波形下面日志的高度：最多拉到波形只剩 140；没拖过时按窗口高度给 */
  const fitLog = (v: number) => {
    const room = host.active()?.q("#pages").clientHeight ?? 0;
    return Math.round(Math.max(60, Math.min(Math.max(60, room - 26 - 140), v)));
  };
  const logH = () => fitLog(ui.logH || Math.min(170, (host.active()?.q("#pages").clientHeight ?? 0) * 0.24));

  const layout = () => {
    const k = zoomOf();
    ui.w = viewW() / k;
    ui.h = viewH() / k;
    const size: Size = ui.w < 900 ? "slim" : ui.w < 1180 ? "mid" : "wide";
    if (size !== ui.size) {
      if (size === "slim") ui.left = ui.slimRight = false;
      else if (ui.size === "slim") ui.left = true;
      ui.size = size;
    }
    const s = host.active();
    if (!s?.desk) return;
    const v = s.desk.view;
    const right = rightOpen(v);
    setData("size", size);
    setData("left", ui.left ? null : "off");
    setData("right", right ? null : "off");
    setData("page", v);
    setData("low", ui.h < 560 ? "" : null);
    setData("onecap", ui.w < 940 ? "" : null);
    setData("find", ui.finding ? "on" : null);
    setData("tiled", ui.tiled ? "" : null);
    setVar("--lw", `${ui.leftW}px`);
    setVar("--rw", `${ui.rightW}px`);
    if (v === "plot") setVar("--logh", `${logH()}px`);
    // 会话列表取整行高，最后一行不会只露半截
    const strip = byId("tabstrip");
    const room = strip.parentElement!.clientHeight;
    if (room) {
      const h = `${Math.max(1, Math.floor(room / 20)) * 20}px`;
      if (strip.style.maxHeight !== h) strip.style.maxHeight = h;
    }
    byId("d-left").classList.toggle("on", ui.left);
    const params = byId("d-params");
    params.classList.toggle("on", right);
    const warning = s.desk.warning;
    params.classList.toggle("badge", !!warning);
    setTitle(params, warning || t("desk.params.title"));
    const pop = byId<HTMLButtonElement>("d-popout");
    pop.disabled = !s.connected;
    setTitle(pop, t(s.connected ? "desk.popout" : "desk.popout.off"));
    byId("d-tile").classList.toggle("on", ui.tiled);
    show(byId("d-tilerow"), ui.tiled);
  };

  // ── 会话上的标记 ──
  const fill = (box: Element, list: { s: SessionApp; r: Run }[], room: number) => {
    const shown = list.length > room ? list.slice(0, room - 1) : list;
    const more = list.length - shown.length;
    const key = shown.map(({ s, r }) => s.id + r.key).join() + (more ? "+" : "");
    if ((box as HTMLElement).dataset.key !== key) {
      (box as HTMLElement).dataset.key = key;
      box.replaceChildren(
        ...shown.map(({ s, r }) => {
          const b = document.createElement("button");
          b.type = "button";
          b.className = "mark";
          b.addEventListener("click", (e) => {
            e.stopPropagation();
            s.desk?.runs().find((x) => x.key === r.key)?.run();
            soon();
          });
          return b;
        }),
      );
      if (more) {
        const b = document.createElement("button");
        b.type = "button";
        b.className = "mark";
        b.title = t("desk.marks.more");
        b.addEventListener("click", () => {
          ui.left = true;
          paint();
        });
        box.append(b);
      }
    }
    shown.forEach(({ s, r }, i) => {
      const b = box.children[i] as HTMLElement;
      setText(b, r.mark);
      setTitle(b, `${s.title}　${r.title}`);
    });
    if (more) setText(box.lastElementChild!, `+${more}`);
  };
  const paintTabs = () => {
    const all: { s: SessionApp; r: Run }[] = [];
    for (const [id, s] of host.sessions) {
      const tab = byId("tabstrip").querySelector<HTMLElement>(`.tab[data-session-id="${id}"]`);
      if (!tab || !s.desk) continue;
      const mine = s.desk.runs().map((r) => ({ s, r }));
      all.push(...mine);
      fill(tab.querySelector(".marks")!, mine, 99);
      const now = s.desk.target();
      const label = tab.querySelector(".tab-label")!;
      if (!label.firstElementChild) setText(label, s.title); // 里面有输入框 = 正在改名
      const next = s.desk.nextTarget;
      const to = next && next !== now ? `→ ${next}` : "";
      setText(tab.querySelector(".tab-to")!, s.customName ? `${now} ${to}`.trim() : to);
      setTitle(tab, [s.title, s.title === now ? "" : now, s.desk.statusText(), next ? t("desk.sess.next", { to: next }) : ""].filter(Boolean).join("\n"));
    }
    const top = host.active()?.q("#d-topmarks");
    if (top) fill(top, ui.left ? [] : all, 2);
  };

  // ── 刷新：点了什么就在下一帧刷，平时每 250 毫秒看一眼 ──
  const paint = () => {
    layout();
    if (ui.tiled) {
      for (const s of host.sessions.values()) s.desk?.paint();
      paintTiles(host);
    } else host.active()?.desk?.paint();
    paintTabs();
  };
  let queued = false;
  const soon = () => {
    if (queued) return;
    queued = true;
    requestAnimationFrame(() => {
      queued = false;
      paint();
    });
  };
  hooks.layout = layout;
  hooks.paint = soon;
  hooks.logH = logH;
  hooks.fitLog = fitLog;
  window.setInterval(() => document.hidden || paint(), 250);
  window.addEventListener("resize", () => {
    paint();
    placeWin();
  });
  document.addEventListener("click", soon);
  document.addEventListener("selectionchange", soon);

  // ── 浮窗：开着时挂到最外层，切会话也还在原处 ──
  let win: { id: "settings" | "tools"; owner: SessionApp; el: HTMLElement; home: Comment } | null = null;
  const placeWin = () => {
    if (!win) return;
    const k = zoomOf();
    const { el } = win;
    const r = el.getBoundingClientRect();
    const [w, h] = [viewW(), viewH()];
    if (r.width > w - 8) el.style.width = `${(w - 8) / k}px`;
    if (r.height > h - 40) el.style.height = `${(h - 40) / k}px`;
    el.style.left = `${Math.max(4 - Math.max(0, r.width - 60), Math.min(w - 60, r.left)) / k}px`;
    el.style.top = `${Math.max(32, Math.min(h - 50, r.top)) / k}px`;
  };
  const closeWin = () => {
    if (!win) return;
    const { el, home } = win;
    if (el.contains(document.activeElement)) (document.activeElement as HTMLElement).blur(); // 正在填的框先提交
    el.classList.add("hidden");
    home.replaceWith(el);
    win = null;
    ui.win = null;
  };
  const openWin = (id: "settings" | "tools") => {
    if (ui.size === "slim") ui.left = false;
    const again = win?.id === id;
    closeWin();
    const owner = host.active();
    if (again || !owner) return paint();
    const el = owner.q(`#page-${id}`);
    const home = document.createComment(id);
    el.replaceWith(home);
    document.body.append(el);
    win = { id, owner, el, home };
    ui.win = id;
    const k = zoomOf();
    const [vw, vh] = [viewW() / k, viewH() / k];
    const w = Math.min(WIN[id][0], vw - 8);
    const h = Math.min(WIN[id][1], vh - 40);
    // 设置各页内容多少不一，窗口随内容高；计算工具要有地方放图和表，给定高度
    Object.assign(el.style, { width: `${w}px`, height: id === "settings" ? "auto" : `${h}px`, maxHeight: id === "settings" ? `${vh - 40}px` : "", left: `${Math.round((vw - w) / 2)}px`, top: `${Math.max(34, Math.round((vh - h) / 2.4))}px` });
    el.classList.remove("hidden");
    if (id === "settings") pickTab(ui.setTab);
    else owner.toolsPage.shown();
    el.focus({ preventScroll: true });
    paint();
  };
  const pickTab = (tab: string) => {
    ui.setTab = tab;
    for (const b of win?.el.querySelectorAll<HTMLElement>("[data-tab]") ?? []) b.classList.toggle("on", b.dataset.tab === tab);
  };
  document.addEventListener("click", (e) => {
    const el = e.target as Element;
    if (!win?.el.contains(el)) return;
    const tab = el.closest<HTMLElement>(".tabs button");
    if (tab) pickTab(tab.dataset.tab!);
    if (el.closest("#d-settings-x, #d-tools-x")) {
      closeWin();
      paint();
    }
  });
  // 拖标题移动
  document.addEventListener("pointerdown", (e) => {
    const bar = (e.target as Element).closest?.(".win-t");
    if (!win || !bar || e.button || (e.target as Element).closest("button")) return;
    e.preventDefault();
    const { el } = win;
    const k = zoomOf();
    const r = el.getBoundingClientRect();
    const [dx, dy] = [e.clientX - r.left, e.clientY - r.top];
    const move = (m: PointerEvent) => {
      el.style.left = `${Math.max(60 - r.width, Math.min(viewW() - 60, m.clientX - dx)) / k}px`;
      el.style.top = `${Math.max(30, Math.min(viewH() - 50, m.clientY - dy)) / k}px`;
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", up);
  });

  // ── 平铺 ──
  const retile = () => {
    clearTiles();
    if (ui.tiled) {
      ui.tileType = host.tiles().type;
      buildTiles(host, () => tile(false));
      const { type, layout: how } = host.tiles();
      for (const b of byId("d-tilerow").querySelectorAll<HTMLElement>("[data-tile]")) b.classList.toggle("on", b.dataset.tile === type);
      byId<HTMLSelectElement>("d-tilelayout").value = how;
    }
    for (const s of host.sessions.values()) s.desk?.showPages();
    paint();
    for (const s of host.sessions.values()) if (ui.tiled || s === host.active()) s.onActivated(); // 换了容器，尺寸和滚动位置重来
  };
  const tile = (on: boolean) => {
    if (on === ui.tiled) return;
    ui.tiled = on;
    retile();
  };

  // ── 按钮 ──
  const on = (id: string, fn: () => void) => byId(id).addEventListener("click", fn);
  on("d-left", () => {
    ui.left = !ui.left;
    paint();
  });
  on("d-params", () => {
    const v = host.active()!.desk!.view;
    setRight(v, !rightOpen(v));
    paint();
  });
  on("d-popout", () => {
    const s = host.active()!;
    s.popout(s.desk!.view === "terminal" ? "terminal" : "logview");
  });
  on("d-more-sess", () => menuAt(byId("d-more-sess"), host.sessMenu(host.active()!.id)));
  on("d-tile", () => tile(!ui.tiled));
  on("d-untile", () => tile(false));
  for (const b of byId("d-tilerow").querySelectorAll<HTMLElement>("[data-tile]"))
    b.addEventListener("click", () => {
      host.setTiles({ type: b.dataset.tile as "logview" | "terminal" });
    });
  byId("d-tilelayout").addEventListener("change", (e) => {
    host.setTiles({ layout: (e.target as HTMLSelectElement).value as ExplodeLayout });
  });
  dragBar(byId("d-vbar"), "x", () => ui.leftW, (v) => {
    ui.leftW = Math.round(Math.max(LEFT_W[0], Math.min(LEFT_W[1], v)));
    layout();
  }, saveUi);

  // 窄窗口里两侧栏浮在数据上，点别处就收回；波形的快捷键只在最后点的是波形时有效
  document.addEventListener("pointerdown", (e) => {
    const el = e.target as Element;
    if (el.closest?.("#page-logview, .d-strip, #send-panel")) ui.pane = "log";
    else if (el.closest?.("#page-plot, .d-tm")) ui.pane = "plot";
    if (ui.size !== "slim" || !(ui.left || ui.slimRight)) return;
    if (el.closest?.(".d-conn, #d-tree, .d-foot, .d-right, .d-tl, #d-left, #d-params, .ctx-menu, .dd-popup, .win, #theme-pop, .tips, .hids")) return;
    ui.left = ui.slimRight = false;
    paint();
  }, true);

  return {
    openWin,
    pageChanged() {
      if (host.active()?.desk?.view === "plot") ui.pane = "plot"; // 刚换到波形，快捷键就归它
      if (ui.size === "slim") ui.left = false;
      if (ui.tiled) tile(false); // 点了某个画面，就是要单独看它
      paint();
    },
    tabsChanged() {
      if (win && !host.sessions.has(win.owner.id)) closeWin();
      if (ui.tiled && tiledIds() !== [...host.sessions.keys()].join()) retile();
      else soon();
    },
    tilesChanged: () => {
      if (ui.tiled) retile();
    },
    tile,
    escape(at) {
      if (win) {
        closeWin();
        paint();
        return true;
      }
      if (!ui.tiled || at?.closest("input, textarea, select")) return false;
      tile(false);
      return true;
    },
  };
}
