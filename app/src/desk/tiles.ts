// 平铺：每个会话一格，同时看。格子里就是那个会话自己的日志（或终端）和发送条，搬过来、退出时搬回去。
// 左栏、顶条、右栏照旧，都作用于点中的那一格。
import { t } from "../i18n";
import { iconEl } from "../icons";
import type { SessionApp } from "../main";
import { buildSplitTree, renderSplitTree } from "../tiling";
import { setText, setTitle, show } from "./kit";
import type { ShellHost } from "./shell";

interface Tile {
  s: SessionApp;
  el: HTMLDivElement;
  /** 搬过来的东西和它原来的位置 */
  moved: [HTMLElement, Comment][];
}
let tiles: Tile[] = [];

export const tiledIds = () => tiles.map((x) => x.s.id).join();

function button(cls: string, title: string, fn: () => void): HTMLButtonElement {
  const b = document.createElement("button");
  b.type = "button";
  b.className = cls;
  b.title = title;
  b.addEventListener("click", fn);
  return b;
}

export function buildTiles(host: ShellHost, leave: () => void): void {
  const { type, layout } = host.tiles();
  const grid = document.getElementById("explode-grid")!;
  tiles = [...host.sessions.values()].map((s) => {
    const el = document.createElement("div");
    el.className = "tile";
    el.dataset.sid = s.id;
    const head = document.createElement("div");
    head.className = "tile-h";
    const [dot, name, to, sp, marks] = ["i", "b", "span", "span", "span"].map((n) => document.createElement(n));
    to.className = "tile-to";
    sp.className = "sp";
    marks.className = "marks";
    const link = button("link", "", () => void s.toggleConnect());
    const only = button("only-i flat", t("desk.only"), () => {
      host.activate(s.id);
      leave();
      s.switchPage(type);
    });
    only.append(iconEl("window"));
    head.append(dot, name, to, sp, link, only);
    head.addEventListener("pointerdown", (e) => swapDrag(e, s.id, host));
    const body = document.createElement("div");
    body.className = "tile-b";
    const parts = [s.q(".tips.at-top"), s.q(`#page-${type}`), s.q(".tips.at-bottom"), s.q("#send-panel")];
    const moved = parts.map((p): [HTMLElement, Comment] => {
      const c = document.createComment("");
      p.replaceWith(c);
      return [p, c];
    });
    body.append(...parts);
    el.append(head, body);
    // 点到或切到哪一格，上面和两侧就管哪一格
    const pick = () => host.active() === s || host.activate(s.id);
    el.addEventListener("pointerdown", pick, true);
    el.addEventListener("focusin", pick);
    return { s, el, moved };
  });
  const root = document.createDocumentFragment();
  const leaves = tiles.map((x) => x.el);
  renderSplitTree(buildSplitTree(leaves.length, layout, leaves), root as unknown as HTMLElement, []);
  grid.replaceChildren(root);
  document.getElementById("explode-overlay")!.classList.remove("hidden");
}

export function clearTiles(): void {
  for (const { moved } of tiles) for (const [el, home] of moved) home.replaceWith(el);
  tiles = [];
  document.getElementById("explode-grid")!.replaceChildren();
  document.getElementById("explode-overlay")!.classList.add("hidden");
}

export function paintTiles(host: ShellHost): void {
  for (const { s, el } of tiles) {
    el.classList.toggle("cur", s === host.active());
    const [dot, name, to, , link] = el.firstElementChild!.children as unknown as HTMLElement[];
    const cls = `dot ${host.dot(s)}`;
    if (dot.className !== cls) dot.className = cls;
    setText(name, s.title);
    const bad = !s.connected && s.lastError !== null;
    const where = s.desk!.target();
    const text = s.connected ? (where === s.title ? "" : where) : s.desk!.statusText();
    setText(to, text);
    setTitle(to, text);
    to.classList.toggle("bad", bad);
    show(link, !s.connected);
    setText(link, s.q("#connect-btn").textContent ?? "");
  }
}

/** 按住标题拖到别的格子上就换位 */
function swapDrag(e: PointerEvent, id: string, host: ShellHost) {
  if (e.button || (e.target as Element).closest("button")) return;
  const stop = () => {
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", stop);
    window.removeEventListener("pointercancel", stop);
    document.body.classList.remove("tabs-reordering");
  };
  const move = (m: PointerEvent) => {
    if (Math.hypot(m.clientX - e.clientX, m.clientY - e.clientY) < 6) return;
    document.body.classList.add("tabs-reordering");
    const over = tiles.find(({ s, el }) => {
      const r = el.getBoundingClientRect();
      return s.id !== id && m.clientX > r.left && m.clientX < r.right && m.clientY > r.top && m.clientY < r.bottom;
    });
    if (!over) return;
    stop();
    host.swap(id, over.s.id);
  };
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", stop);
  window.addEventListener("pointercancel", stop);
}
