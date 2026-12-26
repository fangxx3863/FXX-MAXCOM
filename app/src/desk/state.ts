// 新界面自己的状态：两侧栏开没开、多宽，右栏各组折没折叠，回车键做什么。整个窗口共用一份，记在本机。

/** 中间的五种画面；设置和计算工具是浮窗，不算画面 */
export type View = "logview" | "terminal" | "plot" | "protocol" | "flash";
export const VIEWS: readonly View[] = ["logview", "terminal", "plot", "protocol", "flash"];
export type Size = "wide" | "mid" | "slim";

interface Saved {
  leftW: number;
  rightW: number;
  /** 波形下面日志的高度；0 = 没拖过，按窗口高度给 */
  logH: number;
  /** 每种画面各自记住右栏开没开；没动过的不在里面 */
  right: Partial<Record<View, boolean>>;
  /** 「画面.组名」→ 展开没有；没动过的不在里面 */
  sec: Record<string, boolean>;
  /** 回车直接发送（Shift+回车换行）；关掉则回车换行、Ctrl+回车发送 */
  enterSends: boolean;
}

const KEY = "maxcom.desk";
const DEFAULTS: Saved = { leftW: 206, rightW: 276, logH: 0, right: {}, sec: {}, enterSends: true };

function load(): Saved {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<Saved>;
    const px = (n: unknown, lo: number, hi: number, d: number) => (typeof n === "number" && Number.isFinite(n) ? Math.min(hi, Math.max(lo, n)) : d);
    const map = <T extends object>(o: unknown): T => (o && typeof o === "object" ? (o as T) : ({} as T));
    return {
      leftW: px(v.leftW, LEFT_W[0], LEFT_W[1], DEFAULTS.leftW),
      rightW: px(v.rightW, RIGHT_W[0], RIGHT_W[1], DEFAULTS.rightW),
      logH: px(v.logH, 0, 4000, 0),
      right: map(v.right),
      sec: map(v.sec),
      enterSends: v.enterSends !== false,
    };
  } catch {
    return { ...DEFAULTS, right: {}, sec: {} };
  }
}

/** 两侧栏能拖到多宽 */
export const LEFT_W = [200, 300] as const;
export const RIGHT_W = [260, 440] as const;

export const ui = {
  ...load(),
  left: true,
  size: "wide" as Size,
  /** 窗口宽高，按界面缩放折算过 */
  w: 1280,
  h: 820,
  /** 窄窗口里点开了查找框 */
  finding: false,
  /** 正在平铺所有会话，以及每格里看什么 */
  tiled: false,
  tileType: "logview" as "logview" | "terminal",
  /** 窄窗口里右栏浮在数据上，用完就收，不影响宽窗口记住的开关 */
  slimRight: false,
  /** 最后点的是波形还是日志：空格、F、M 只在点过波形后有效 */
  pane: "plot" as "plot" | "log",
  /** 开着的浮窗 */
  win: null as "settings" | "tools" | null,
  setTab: "general",
};

export function saveUi(): void {
  const { leftW, rightW, logH, right, sec, enterSends } = ui;
  try {
    localStorage.setItem(KEY, JSON.stringify({ leftW, rightW, logH, right, sec, enterSends } satisfies Saved));
  } catch {
    /* 存储满等极端情况忽略 */
  }
}

/** 没动过右栏时，窗口够宽才默认打开；绘图要看通道读数，门槛低一些；终端不打开 */
export function rightOpen(v: View): boolean {
  if (ui.size === "slim") return ui.slimRight;
  return ui.right[v] ?? (v === "plot" ? ui.w >= 1180 : v !== "terminal" && ui.w >= 1440);
}
export function setRight(v: View, on: boolean): void {
  if (ui.size === "slim") ui.slimRight = on;
  else ui.right[v] = on;
  saveUi();
}

/** 由外壳填：重新排版、下一帧刷新、波形下面日志的高度。会话那一层只管叫，不必知道外壳 */
export const hooks = {
  layout: () => {},
  paint: () => {},
  logH: () => 170,
  fitLog: (v: number) => v,
};
