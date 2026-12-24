// 波形的鼠标 / 触屏手势。只负责把事件翻译成「缩放 / 平移 / 框选」，不关心数据与坐标换算：
// 回调参数一律是绘图区内 0..1 的比例（纵向 0 = 底部，与数值增大方向一致）。

export interface GestureHost {
  zoomX(factor: number, frac: number): void;
  panX(frac: number): void;
  zoomY(factor: number, frac: number): void;
  panY(frac: number): void;
  /** 开始框选（首次移动时） */
  boxStart(): void;
  box(x0: number, x1: number, y0: number, y1: number): void;
  reset(): void;
  resetY(): void;
  /** 指针按下处若有可拖的测量光标，返回它的拖动函数（参数为 x 比例） */
  grab(frac: number, width: number): ((frac: number) => void) | null;
}

/** 滚轮一格约放大 / 缩小 1.2 倍；触控板的小步长按比例缩放，单次限幅防止飞出去 */
export function wheelFactor(e: { deltaY: number; deltaMode: number }): number {
  const px = e.deltaMode === 1 ? e.deltaY * 33 : e.deltaMode === 2 ? e.deltaY * 100 : e.deltaY;
  return Math.exp(Math.max(-1, Math.min(1, px / 100)) * 0.18);
}

const clamp01 = (v: number) => Math.max(0, Math.min(1, v));

/** 绑定绘图区手势；返回解绑函数 */
export function attachPlotGestures(over: HTMLElement, host: GestureHost): () => void {
  over.style.touchAction = "none"; // 触屏手势自行处理，否则浏览器会抢去滚动页面
  const sel = document.createElement("div");
  sel.className = "plot-box hidden";
  over.appendChild(sel);

  const fx = (e: { clientX: number }) => {
    const r = over.getBoundingClientRect();
    return (e.clientX - r.left) / (r.width || 1);
  };
  const fy = (e: { clientY: number }) => {
    const r = over.getBoundingClientRect();
    return 1 - (e.clientY - r.top) / (r.height || 1);
  };

  const pts = new Map<number, { x: number; y: number }>();
  let mode: "none" | "pan" | "box" | "grab" | "pinch" = "none";
  let start = { x: 0, y: 0 };
  let last = { x: 0, y: 0 };
  let moveCursor: ((f: number) => void) | null = null;
  let pinch = { d: 0, c: 0 };
  let lastTap = 0;

  const pinchState = () => {
    const [a, b] = [...pts.values()];
    return { d: Math.max(0.02, Math.abs(a.x - b.x)), c: (a.x + b.x) / 2 };
  };

  const down = (e: PointerEvent) => {
    if (e.button > 1) return; // 右键留给菜单
    const p = { x: fx(e), y: fy(e) };
    pts.set(e.pointerId, p);
    try {
      over.setPointerCapture(e.pointerId);
    } catch {
      /* 合成事件没有真实指针，捕获失败不影响窗口内拖动 */
    }
    if (pts.size === 2) {
      mode = "pinch";
      pinch = pinchState();
      sel.classList.add("hidden");
      return;
    }
    start = last = p;
    moveCursor = e.button === 0 ? host.grab(p.x, over.clientWidth) : null;
    mode = moveCursor ? "grab" : e.shiftKey && e.button === 0 ? "box" : "pan";
    over.classList.toggle("panning", mode === "pan");
    if (e.button === 1) e.preventDefault(); // 中键默认会进自动滚动
  };

  const move = (e: PointerEvent) => {
    if (!pts.has(e.pointerId)) return;
    const p = { x: fx(e), y: fy(e) };
    pts.set(e.pointerId, p);
    if (mode === "pinch" && pts.size === 2) {
      const n = pinchState();
      host.zoomX(pinch.d / n.d, clamp01(n.c));
      host.panX(pinch.c - n.c);
      pinch = n;
    } else if (mode === "grab") {
      moveCursor?.(clamp01(p.x));
    } else if (mode === "pan") {
      const r = over.getBoundingClientRect();
      // 手抖几像素不算拖动：否则单击就会让波形停止跟随
      if (last === start && Math.abs(p.x - start.x) * r.width < 3 && Math.abs(p.y - start.y) * r.height < 3) return;
      if (p.x !== last.x) host.panX(last.x - p.x);
      if (p.y !== last.y) host.panY(last.y - p.y);
      last = p;
    } else if (mode === "box") {
      const r = over.getBoundingClientRect();
      if (sel.classList.contains("hidden") && Math.abs(p.x - start.x) * r.width < 4 && Math.abs(p.y - start.y) * r.height < 4) return;
      const [x0, x1] = [clamp01(Math.min(start.x, p.x)), clamp01(Math.max(start.x, p.x))];
      const [y0, y1] = [clamp01(Math.min(start.y, p.y)), clamp01(Math.max(start.y, p.y))];
      if (sel.classList.contains("hidden")) host.boxStart();
      sel.classList.remove("hidden");
      sel.style.left = `${x0 * 100}%`;
      sel.style.width = `${(x1 - x0) * 100}%`;
      sel.style.bottom = `${y0 * 100}%`;
      sel.style.height = `${(y1 - y0) * 100}%`;
    }
  };

  const up = (e: PointerEvent) => {
    if (!pts.delete(e.pointerId)) return;
    if (mode === "box") {
      sel.classList.add("hidden");
      const p = { x: clamp01(fx(e)), y: clamp01(fy(e)) };
      const r = over.getBoundingClientRect();
      const w = Math.abs(p.x - start.x) * r.width;
      const h = Math.abs(p.y - start.y) * r.height;
      if (e.type === "pointerup" && w > 6) {
        // 压得很扁的框当作只选时间段，量程仍自动
        const flat = h < 12;
        host.box(start.x, p.x, flat ? 0 : Math.min(start.y, p.y), flat ? 1 : Math.max(start.y, p.y));
      }
    } else if (mode === "pan" && last === start && e.pointerType === "touch") {
      // 触屏没有可靠的 dblclick，自行识别双击
      if (e.timeStamp - lastTap < 320) host.reset();
      lastTap = e.timeStamp;
    }
    over.classList.remove("panning");
    if (pts.size === 1) {
      // 双指抬起一根：剩下那根继续平移，不跳变
      start = { x: 0, y: 0 };
      last = [...pts.values()][0];
      mode = "pan";
    } else {
      mode = "none";
    }
  };

  const wheel = (e: WheelEvent) => {
    e.preventDefault();
    // 触控板双指横扫 = 平移
    if (Math.abs(e.deltaX) > Math.abs(e.deltaY) && !e.ctrlKey) {
      host.panX(e.deltaX / (over.clientWidth || 1));
      return;
    }
    if (e.ctrlKey || e.metaKey) host.zoomY(wheelFactor(e), clamp01(fy(e)));
    else if (e.shiftKey) host.panX((e.deltaY || e.deltaX) / 1000);
    else host.zoomX(wheelFactor(e), clamp01(fx(e)));
  };
  const dbl = () => host.reset();

  over.addEventListener("pointerdown", down);
  over.addEventListener("pointermove", move);
  over.addEventListener("pointerup", up);
  over.addEventListener("pointercancel", up);
  over.addEventListener("wheel", wheel, { passive: false });
  over.addEventListener("dblclick", dbl);
  return () => {
    over.removeEventListener("pointerdown", down);
    over.removeEventListener("pointermove", move);
    over.removeEventListener("pointerup", up);
    over.removeEventListener("pointercancel", up);
    over.removeEventListener("wheel", wheel);
    over.removeEventListener("dblclick", dbl);
    sel.remove();
  };
}

/** 坐标轴区域：拖动拉伸、滚轮缩放、双击复位该轴 */
export function attachAxisGestures(
  axis: HTMLElement,
  dir: "x" | "y",
  host: { zoom(factor: number, frac: number): void; reset(): void },
): () => void {
  axis.style.touchAction = "none";
  axis.classList.add(dir === "x" ? "plot-axis-x" : "plot-axis-y");
  const at = (e: MouseEvent) => {
    const r = axis.getBoundingClientRect();
    return dir === "x"
      ? clamp01((e.clientX - r.left) / (r.width || 1))
      : clamp01(1 - (e.clientY - r.top) / (r.height || 1));
  };
  let prev: number | null = null;
  const down = (e: PointerEvent) => {
    if (e.button !== 0) return;
    prev = dir === "x" ? e.clientX : e.clientY;
    try {
      axis.setPointerCapture(e.pointerId);
    } catch {
      /* 同上 */
    }
  };
  const move = (e: PointerEvent) => {
    if (prev === null) return;
    const now = dir === "x" ? e.clientX : e.clientY;
    const d = dir === "x" ? prev - now : now - prev; // 向右 / 向上拖 = 放大
    if (d) host.zoom(Math.exp(d / 150), 0.5);
    prev = now;
  };
  const up = () => (prev = null);
  const wheel = (e: WheelEvent) => {
    e.preventDefault();
    host.zoom(wheelFactor(e), at(e));
  };
  const dbl = () => host.reset();
  axis.addEventListener("pointerdown", down);
  axis.addEventListener("pointermove", move);
  axis.addEventListener("pointerup", up);
  axis.addEventListener("pointercancel", up);
  axis.addEventListener("wheel", wheel, { passive: false });
  axis.addEventListener("dblclick", dbl);
  return () => {
    axis.removeEventListener("pointerdown", down);
    axis.removeEventListener("pointermove", move);
    axis.removeEventListener("pointerup", up);
    axis.removeEventListener("pointercancel", up);
    axis.removeEventListener("wheel", wheel);
    axis.removeEventListener("dblclick", dbl);
  };
}
