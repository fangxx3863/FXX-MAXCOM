// 自定义右键菜单：原生菜单被屏蔽后的替代品（编辑四件套 + 各页面扩展项）。
// Shift+右键 不拦截，保留原生菜单用于调试。
import { t } from "./i18n";
import { iconEl, type IconName } from "./icons";
import { DESK } from "./skin";
import { viewH, viewW } from "./viewport";

export interface CtxItem {
  label?: string;
  /** 左侧图标；同一菜单里没有图标的项也留出图标位，文字左缘对齐 */
  icon?: IconName;
  /** 分隔线 */
  sep?: boolean;
  enabled?: boolean;
  hint?: string;
  /** 当前选中的一项（新界面用它代替下拉） */
  ticked?: boolean;
  /** 会丢东西的动作 */
  danger?: boolean;
  action?: () => void;
}

let el: HTMLDivElement | null = null;

function cleanup() {
  window.removeEventListener("pointerdown", onDocPointer, true);
  window.removeEventListener("keydown", onKey, true);
  window.removeEventListener("blur", close);
  window.removeEventListener("resize", close);
}

function close() {
  if (!el) return;
  cleanup();
  el.remove();
  el = null;
}

function onDocPointer(e: PointerEvent) {
  if (el && !el.contains(e.target as Node)) close();
}

function onKey(e: KeyboardEvent) {
  if (e.key !== "Escape") return;
  close();
  e.stopPropagation(); // 一次 Esc 只收菜单
}

export function openContextMenu(items: CtxItem[], x: number, y: number): void {
  close();
  const usable = items.filter((it) => it.sep || it.label);
  if (!usable.length) return;
  el = document.createElement("div");
  el.className = "ctx-menu";
  const withIcons = !DESK && usable.some((it) => it.icon); // 新界面的菜单只有文字，看着整齐
  for (const it of usable) {
    if (it.sep) {
      const s = document.createElement("div");
      s.className = "ctx-sep";
      el.appendChild(s);
      continue;
    }
    const b = document.createElement("div");
    b.className = "ctx-item" + (it.enabled === false ? " disabled" : "") + (it.ticked ? " ticked" : "") + (it.danger ? " red" : "");
    if (withIcons) {
      const slot = document.createElement("span");
      slot.className = "ctx-icon";
      if (it.icon) slot.append(iconEl(it.icon));
      b.append(slot);
    }
    const text = document.createElement("span");
    text.textContent = it.label!;
    b.append(text);
    if (it.hint) b.title = it.hint;
    const act = it.action;
    b.addEventListener("click", () => {
      close();
      if (it.enabled !== false && act) act();
    });
    el.appendChild(b);
  }
  document.body.appendChild(el);
  // 视口内收拢（先渲染再量尺寸）
  const r = el.getBoundingClientRect();
  const k = r.width / el.offsetWidth || 1; // 界面缩放（CSS zoom）下 rect 与鼠标坐标是放大后的尺寸
  el.style.left = `${Math.max(2, Math.min(x, viewW() - r.width - 4)) / k}px`;
  el.style.top = `${Math.max(2, Math.min(y, viewH() - r.height - 4)) / k}px`;
  window.addEventListener("keydown", onKey, true);
  window.addEventListener("resize", close);
  // 异步挂关闭监听：避免触发本菜单的 pointer 事件立即把它关掉
  window.setTimeout(() => {
    if (!el) return;
    window.addEventListener("pointerdown", onDocPointer, true);
    window.addEventListener("blur", close);
  });
}

// ── 编辑操作 ──

type Editable = HTMLInputElement | HTMLTextAreaElement;

/** 右键目标若可编辑则聚焦，返回聚焦后的可编辑元素（无则 null） */
export function focusEditable(target: EventTarget | null): Editable | null {
  const t = target as HTMLElement | null;
  if (t instanceof HTMLInputElement && !["checkbox", "radio", "file", "button"].includes(t.type)) {
    t.focus();
    return t;
  }
  if (t instanceof HTMLTextAreaElement) {
    t.focus();
    return t;
  }
  return null;
}

function selText(ed: Editable | null): string {
  if (ed && ed.selectionStart !== null && ed.selectionEnd !== null) {
    return ed.value.slice(ed.selectionStart, ed.selectionEnd);
  }
  return window.getSelection()?.toString() ?? "";
}

export async function writeClipboard(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

/** 用 text 替换选区。数字框不提供选区位置，setRangeText 会抛错，交给浏览器的编辑命令处理 */
function replaceSelection(target: Editable, text: string) {
  if (target.selectionStart === null) {
    target.focus();
    document.execCommand(text ? "insertText" : "delete", false, text);
  } else {
    target.setRangeText(text, target.selectionStart, target.selectionEnd ?? target.selectionStart, "end");
    target.dispatchEvent(new Event("input", { bubbles: true }));
  }
  target.dispatchEvent(new Event("change", { bubbles: true }));
}

/** 常用编辑项：剪切/复制/粘贴/全选（按当前焦点与选区计算可用性）；剪贴板不可用时经 onFail 说明 */
export function commonEditItems(onFail: (msg: string) => void): CtxItem[] {
  const ed = focusEditable(document.activeElement);
  const edNow = editableActive();
  const hasSel = selText(edNow ?? ed).length > 0;
  const items: CtxItem[] = [];
  const isEditable = !!(edNow ?? ed);
  const readOnly = (edNow ?? ed)?.readOnly ?? false;
  if (isEditable) {
    const target = (edNow ?? ed)!;
    items.push({
      icon: "cut",
      label: t("ctx.cut"),
      enabled: hasSel && !readOnly,
      action: () => {
        // 写进剪贴板之后才删，写不进去就什么都不动
        void writeClipboard(selText(target)).then((ok) => (ok ? replaceSelection(target, "") : onFail(t("ctx.copy.fail"))));
      },
    });
  }
  items.push({
    icon: "copy",
    label: t("ctx.copy"),
    enabled: hasSel,
    action: () => {
      const text = selText(edNow ?? ed);
      if (text) void writeClipboard(text).then((ok) => ok || onFail(t("ctx.copy.fail")));
    },
  });
  if (isEditable) {
    const target = (edNow ?? ed)!;
    items.push({
      icon: "paste",
      label: t("ctx.paste"),
      enabled: !readOnly,
      hint: t("ctx.paste.hint"),
      action: () => {
        navigator.clipboard
          .readText()
          .then((text) => replaceSelection(target, text))
          .catch(() => onFail(t("ctx.paste.fail")));
      },
    });
    items.push({
      icon: "select-all",
      label: t("ctx.selectAll"),
      action: () => {
        target.focus();
        target.select();
      },
    });
  }
  return items;
}

function editableActive(): Editable | null {
  const el0 = document.activeElement;
  if (el0 instanceof HTMLInputElement && !["checkbox", "radio", "file", "button"].includes(el0.type)) return el0;
  if (el0 instanceof HTMLTextAreaElement) return el0;
  return null;
}
