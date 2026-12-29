// 国际化：中 / 英 双语。静态标签（index.html）用 data-i18n / data-i18n-title /
// data-i18n-placeholder 属性 + applyStaticI18n() 一次性翻译；动态字符串（下拉选项、
// 状态提示、右键菜单等）统一走 t()。语言切换通过 setLang() 持久化并整页重载
// （标签页/设置已持久化，重载即完整恢复，无需就地重渲染）。
import { engineText } from "./enginetext";
import { zh } from "./locales/zh";
import { en } from "./locales/en";

export type Lang = "zh" | "en";

const LANG_KEY = "maxcom.lang";
type Dict = Record<string, string>;

const dicts: Record<Lang, Dict> = { zh, en };

/** 当前语言（默认中文；持久化于 localStorage） */
export function getLang(): Lang {
  try {
    const v = localStorage.getItem(LANG_KEY);
    return v === "en" ? "en" : "zh";
  } catch {
    return "zh";
  }
}

/** 持久化语言选择（不重载） */
export function persistLang(l: Lang): void {
  try {
    localStorage.setItem(LANG_KEY, l);
  } catch {
    /* ignore */
  }
}

/** 切换语言并整页重载（标签页/设置已持久化，重载即恢复） */
export function setLang(l: Lang): void {
  persistLang(l);
  window.location.reload();
}

/** 翻译：key 查字典，缺失时回退 zh，再缺失返回 key 本身 */
export function t(key: string, params?: Record<string, unknown>): string {
  let s = dicts[getLang()][key] ?? dicts.zh[key] ?? key;
  // 约定 {e} 放的都是错误原文，多半来自引擎：在这里统一转成界面语言
  // 替换值用函数给出：文件名里的 $& 之类不能当成替换模式
  if (params)
    for (const [k, v] of Object.entries(params)) {
      const text = k === "e" ? engineText(v) : String(v);
      s = s.replaceAll(`{${k}}`, () => text);
    }
  return s;
}

/** 同步 <html lang>，便于 CSS/无障碍 */
function syncHtmlLang() {
  document.documentElement.lang = getLang() === "en" ? "en" : "zh_CN";
}

/**
 * 把 index.html 里的静态标签翻译到位：
 *  - data-i18n="key"         → 元素文本（options 也适用）
 *  - data-i18n-title="key"   → title 属性
 *  - data-i18n-placeholder   → placeholder 属性
 *  - data-i18n-label="key"   → optgroup 的 label 属性
 *  - data-i18n-empty="key"   → data-empty 属性（容器为空时由 CSS 显示的空状态文案）
 *  - data-i18n-tip="key"     → 「?」悬停提示的 data-tip 与 aria-label
 * 只改 textContent，因此要求带 data-i18n 的元素只能包含纯文本（不得混有控件）。
 */
export function applyStaticI18n(root: ParentNode = document): void {
  syncHtmlLang();
  root.querySelectorAll<HTMLElement>("[data-i18n]").forEach((el) => {
    el.textContent = t(el.dataset.i18n!);
  });
  root.querySelectorAll<HTMLElement>("[data-i18n-title]").forEach((el) => {
    el.title = t(el.dataset.i18nTitle!);
  });
  root.querySelectorAll<HTMLElement>("[data-i18n-placeholder]").forEach((el) => {
    el.setAttribute("placeholder", t(el.dataset.i18nPlaceholder!));
  });
  root.querySelectorAll<HTMLElement>("[data-i18n-label]").forEach((el) => {
    el.setAttribute("label", t(el.dataset.i18nLabel!));
  });
  root.querySelectorAll<HTMLElement>("[data-i18n-empty]").forEach((el) => {
    el.dataset.empty = t(el.dataset.i18nEmpty!);
  });
  root.querySelectorAll<HTMLElement>("[data-i18n-tip]").forEach((el) => {
    const tip = t(el.dataset.i18nTip!);
    el.dataset.tip = tip;
    el.setAttribute("aria-label", tip);
  });
}
