// 分屏树和交互。打开时临时搬运现有页面，关闭时按会话归还。
import { t, applyStaticI18n } from "../i18n";
import { closeDropdown } from "../dropdown";
import { openContextMenu } from "../contextmenu";
import type { SessionApp } from "./session-controller";
import type { ExplodeLayout, SettingsStore } from "./settings-store";

// ── 爆炸视图：顶栏右键打开；hyprland 风格平铺所有已连接会话的收发/终端 ──
interface ExplodeTile {
  sid: string;
  pageEl: HTMLElement;
  tileEl: HTMLDivElement;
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

export function createExplode(
  sessions: ReadonlyMap<string, SessionApp>,
  tabTitle: (session: SessionApp) => string,
  settings: SettingsStore,
) {
  let explodeOpen = false;
  let explodeTiles: ExplodeTile[] = [];
  let explodeGrid: HTMLElement | null = null;
  let gutterColl: HTMLDivElement[] = [];
  /** #win-controls 在标题栏的原始下一位兄弟节点；爆炸视图把窗口控制搬进顶栏，关闭时按此还原 */
  let winCtlAnchor: Node | null = null;

  /** 收集已连接会话的目标收发/终端 page section（未连接/缺失跳过） */
  function collectExplodeTiles(): ExplodeTile[] {
    const type = settings.current.explodeType;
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
    const tree = buildSplitTree(leaves.length, settings.current.explodeLayout, leaves);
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
      const st = s.dotState;
      live.className = `explode-tile-live ${st}`;
      live.title = t(st === "listening" ? "tcp.wait" : st === "on" ? "explode.live" : st === "busy" ? "conn.connecting" : "state.disconnected");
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

  function wire() {
    document.getElementById("explode-close")?.addEventListener("click", () => closeExplode());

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
  }

  settings.onSave(() => {
    if (explodeOpen) {
      closeExplode();
      openExplode();
    }
  });

  return {
    wire,
    get isOpen() { return explodeOpen; },
    showsLog(id: string) { return explodeTiles.some((et) => et.sid === id && et.pageEl.id === "page-logview"); },
    close: closeExplode,
    syncDots: syncExplodeDots,
  };
}
