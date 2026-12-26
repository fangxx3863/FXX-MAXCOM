// 新界面用的几个小工具：只在内容变了时才改 DOM、贴着按钮开菜单、拖动分隔线。
import { openContextMenu, type CtxItem } from "../contextmenu";
import { viewH, viewW } from "../viewport";

export const setText = (el: Element, text: string) => {
  if (el.textContent !== text) el.textContent = text;
};
export const setTitle = (el: HTMLElement, text: string) => {
  if (el.title !== text) el.title = text;
};
export const show = (el: Element, on: boolean) => {
  if (el.classList.contains("hidden") === on) el.classList.toggle("hidden", !on);
};
/** 界面缩放（浏览器演示版用 CSS zoom）：量到的是放大后的尺寸，写回样式要除回来 */
export const zoomOf = () => Number(document.documentElement.style.getPropertyValue("zoom")) || 1;

/** 在按钮下面（或上面）开菜单，左边对齐；靠右放不下就往左挪 */
export function menuAt(at: HTMLElement, items: CtxItem[], up = false): void {
  const r = at.getBoundingClientRect();
  openContextMenu(items, r.left, r.bottom + 2);
  const m = document.querySelector<HTMLElement>("body > .ctx-menu");
  if (!m) return;
  const k = zoomOf();
  const h = m.getBoundingClientRect().height;
  const below = viewH() - r.bottom - 6;
  if (up || (h > below && r.top > below)) m.style.top = `${Math.max(2, r.top - h - 2) / k}px`;
  else m.style.top = `${(r.bottom + 2) / k}px`;
  const w = m.getBoundingClientRect().width;
  m.style.left = `${Math.max(2, Math.min(r.left, viewW() - w - 4)) / k}px`;
}

/** 拖动分隔线：get 取开始时的值，set 收新值；dir = -1 表示往左 / 往上拖是变大 */
export function dragBar(bar: HTMLElement, axis: "x" | "y", get: () => number, set: (v: number) => void, end: () => void, dir: 1 | -1 = 1): void {
  bar.addEventListener("pointerdown", (e) => {
    if (e.button || (e.target as Element).closest("button, input, label")) return;
    e.preventDefault();
    const from = axis === "x" ? e.clientX : e.clientY;
    const was = get();
    const move = (m: PointerEvent) => set(was + ((axis === "x" ? m.clientX : m.clientY) - from) * dir / zoomOf());
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", up);
      bar.classList.remove("dragging");
      end();
    };
    bar.classList.add("dragging");
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", up);
  });
}
