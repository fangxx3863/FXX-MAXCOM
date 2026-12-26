// 主题清单：主窗口、置顶弹窗、切换面板共用这一份。颜色只写在 colors.css 的 [data-theme] 块里，
// 这里不抄色值；加主题 = 这里加一行 + colors.css 加一块 + i18n 加名字。
import { t } from "./i18n";
import { iconEl } from "./icons";
import { cssVar } from "./cssvar";
import { viewH, viewW } from "./viewport";

export type ThemeGroup = "light" | "dark" | "color";

export interface ThemeDef {
  id: string;
  group: ThemeGroup;
  /** i18n 键 */
  name: string;
}

export const THEMES: readonly ThemeDef[] = [
  { id: "light", group: "light", name: "theme.light" },
  { id: "solar-light", group: "light", name: "theme.solarLight" },
  { id: "github-light", group: "light", name: "theme.githubLight" },
  { id: "latte", group: "light", name: "theme.latte" },
  { id: "gruvbox-light", group: "light", name: "theme.gruvboxLight" },
  { id: "contrast-light", group: "light", name: "theme.contrastLight" },
  { id: "dark", group: "dark", name: "theme.dark" },
  { id: "midnight", group: "dark", name: "theme.midnight" },
  { id: "solar", group: "dark", name: "theme.solar" },
  { id: "oled", group: "dark", name: "theme.oled" },
  { id: "nord", group: "dark", name: "theme.nord" },
  { id: "dracula", group: "dark", name: "theme.dracula" },
  { id: "one-dark", group: "dark", name: "theme.oneDark" },
  { id: "tokyo-night", group: "dark", name: "theme.tokyoNight" },
  { id: "mocha", group: "dark", name: "theme.mocha" },
  { id: "gruvbox", group: "dark", name: "theme.gruvbox" },
  { id: "monokai", group: "dark", name: "theme.monokai" },
  { id: "contrast-dark", group: "dark", name: "theme.contrastDark" },
  { id: "orange", group: "color", name: "theme.orange" },
  { id: "red", group: "color", name: "theme.red" },
  { id: "green", group: "color", name: "theme.green" },
  { id: "pink", group: "color", name: "theme.pink" },
  { id: "purple", group: "color", name: "theme.purple" },
];

const GROUPS: readonly { id: ThemeGroup; label: string }[] = [
  { id: "dark", label: "settings.groupDark" },
  { id: "light", label: "settings.groupLight" },
  { id: "color", label: "settings.groupColor" },
];

const LIGHT_QUERY = "(prefers-color-scheme: light)";

/** 设置里存的值 → 实际主题 id：「跟随系统」按系统深浅取默认两套，不认识的值回到深色 */
export function resolveTheme(setting: unknown): string {
  if (setting === "system") return window.matchMedia?.(LIGHT_QUERY).matches ? "light" : "dark";
  return THEMES.some((d) => d.id === setting) ? (setting as string) : "dark";
}

export function applyTheme(setting: unknown): void {
  const id = resolveTheme(setting);
  const root = document.documentElement;
  // 没变就不写，免得图表等监听者白白重画
  if (root.dataset.theme !== id) root.dataset.theme = id;
}

export function onSystemThemeChange(cb: () => void): void {
  window.matchMedia?.(LIGHT_QUERY).addEventListener?.("change", cb);
}

export interface TerminalTheme {
  background: string;
  foreground: string;
  cursor: string;
  selectionBackground: string;
  overviewRulerBorder: string;
}

/** 终端画在画布上吃不到 CSS，从当前主题的变量取色 */
export function terminalTheme(): TerminalTheme {
  const fg = cssVar("--fg") || "#dce0e8";
  return {
    background: cssVar("--bg") || "#14161a",
    foreground: fg,
    cursor: cssVar("--accent") || "#4da3ff",
    // xterm 默认用三成透明的白色，浅色主题下选中了也看不出来
    selectionBackground: fg + "40",
    overviewRulerBorder: "#00000000", // 不设会在滚动条旁画一条前景色的竖线
  };
}

// ── 切换面板 ──

/** 色卡：data-theme 直接挂在卡片上，颜色随该主题的 CSS 变量走，预览必然和实际一致 */
function themeCard(value: string, label: string, onPick: (value: string) => void): HTMLButtonElement {
  const card = document.createElement("button");
  card.type = "button";
  card.className = "theme-card";
  card.dataset.themeValue = value;
  card.title = label;
  const pic = document.createElement("span");
  pic.className = "theme-pic";
  // 「跟随系统」左右各半：深色 / 浅色
  for (const id of value === "system" ? ["dark", "light"] : [value]) {
    const half = document.createElement("span");
    half.className = "theme-half";
    half.dataset.theme = id;
    for (const cls of ["fg", "accent", "ok", "err"]) {
      const bar = document.createElement("i");
      bar.className = `theme-bar ${cls}`;
      half.append(bar);
    }
    pic.append(half);
  }
  const name = document.createElement("span");
  name.className = "theme-name";
  name.textContent = label;
  const tick = iconEl("check");
  tick.classList.add("theme-tick");
  card.append(pic, name, tick);
  card.addEventListener("click", () => onPick(value));
  return card;
}

export function buildThemeGrid(host: HTMLElement, current: string, onPick: (value: string) => void): void {
  host.classList.add("theme-grid");
  host.replaceChildren(themeCard("system", t("theme.system"), onPick));
  for (const g of GROUPS) {
    const head = document.createElement("div");
    head.className = "theme-group";
    head.textContent = t(g.label);
    host.append(head);
    for (const d of THEMES) if (d.group === g.id) host.append(themeCard(d.id, t(d.name), onPick));
  }
  markTheme(host, current);
}

/** 标出当前选中的卡片 */
export function markTheme(host: HTMLElement, current: string): void {
  const cur = current === "system" ? current : resolveTheme(current);
  for (const c of host.querySelectorAll<HTMLElement>(".theme-card")) {
    const on = c.dataset.themeValue === cur;
    c.classList.toggle("on", on);
    c.setAttribute("aria-pressed", String(on));
  }
}

/** 标题栏按钮的弹层：选了立即生效且不关，方便挨个比较；点外面、Esc 或再点按钮关闭 */
export function wireThemeButton(btn: HTMLElement, current: () => string, onPick: (value: string) => void): void {
  let pop: HTMLDivElement | null = null;
  const place = () => {
    if (!pop) return;
    // 浏览器版的界面缩放用 CSS zoom：量到的是视口像素，写回样式要除掉它（桌面版恒为 1）
    const z = Number(document.documentElement.style.getPropertyValue("zoom")) || 1;
    const [vw, vh] = [viewW() / z, viewH() / z];
    const b = btn.getBoundingClientRect();
    pop.style.maxWidth = `${vw - 16}px`;
    const w = pop.getBoundingClientRect().width / z;
    pop.style.left = `${Math.max(8, Math.min(b.right / z - w, vw - w - 8))}px`;
    pop.style.top = `${b.bottom / z + 4}px`;
    pop.style.maxHeight = `${Math.max(120, vh - b.bottom / z - 12)}px`;
  };
  const close = () => {
    if (!pop) return;
    pop.remove();
    pop = null;
    btn.setAttribute("aria-expanded", "false");
    window.removeEventListener("pointerdown", onDown, true);
    window.removeEventListener("keydown", onKey, true);
    window.removeEventListener("resize", place);
  };
  const onDown = (e: PointerEvent) => {
    const n = e.target as Node;
    if (!pop?.contains(n) && !btn.contains(n)) close();
  };
  const onKey = (e: KeyboardEvent) => {
    if (e.key !== "Escape") return;
    e.preventDefault();
    e.stopPropagation();
    close();
    btn.focus();
  };
  btn.setAttribute("aria-haspopup", "dialog");
  btn.setAttribute("aria-expanded", "false");
  btn.addEventListener("click", () => {
    if (pop) return close();
    const box = document.createElement("div");
    box.id = "theme-pop";
    box.setAttribute("role", "dialog");
    box.setAttribute("aria-label", btn.title);
    pop = box;
    const grid = document.createElement("div");
    buildThemeGrid(grid, current(), (v) => {
      onPick(v);
      markTheme(grid, current());
    });
    box.append(grid);
    document.body.append(box);
    place();
    btn.setAttribute("aria-expanded", "true");
    box.querySelector<HTMLElement>(".theme-card.on")?.focus({ preventScroll: true });
    box.querySelector(".theme-card.on")?.scrollIntoView({ block: "nearest" });
    window.addEventListener("pointerdown", onDown, true);
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("resize", place);
  });
}
