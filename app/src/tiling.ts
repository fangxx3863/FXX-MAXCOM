// 平铺时窗口怎么分：三种排法各自的切分树，以及把树画成可拖动的分格。两种界面共用。
import { DESK } from "./skin";

export type ExplodeLayout = "master" | "grid" | "dwindle";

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
export function buildSplitTree(n: number, layout: ExplodeLayout, leaves: HTMLDivElement[]): SplitTree {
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
export function renderSplitTree(node: SplitTree, parent: HTMLElement, gutterColl: HTMLDivElement[]) {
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
    const least = DESK && node.dir === "row" ? Math.min(0.5, Math.max(0.12, 240 / rect.width)) : 0.12; // 再窄发送按钮就放不下了
    const main = (ev: PointerEvent) => {
      // 增量换算：row 用水平位移，col 用垂直位移；两边各留一个最小份额，防相邻块过度压缩
      const delta = node.dir === "row"
        ? (ev.clientX - startX) / rect.width
        : (ev.clientY - startY) / rect.height;
      const nr = Math.max(least, Math.min(1 - least, startRatio + delta));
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
