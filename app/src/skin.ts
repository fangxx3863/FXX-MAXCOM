// 用哪一种界面：新版（desk/）或旧界面。启动时只装入正在用的那一份布局样式，另一份的规则完全不存在，
// 所以两边可以各写各的，互不迁就。配色在 colors.css，两边共用。
// 切换要重新载入：页面结构不同，控件是启动时一次接好的（main.ts switchLayout）。
import "./colors.css";
import classicCss from "./styles.css?inline";
import classicPlotCss from "./plot.css?inline";
import deskCss from "./desk/desk.css?inline";
import { IS_MOBILE } from "./api";

export type LayoutId = "new" | "old";

/** 没存过设置时用哪种，写在 <html data-ui>；测试靠它让同一份构建以旧界面启动 */
const fallback: LayoutId = document.documentElement.dataset.ui === "old" ? "old" : "new";

export function savedLayout(): LayoutId {
  try {
    const { layout } = JSON.parse(localStorage.getItem("maxcom.settings") ?? "{}");
    return layout === "old" || layout === "new" ? layout : fallback;
  } catch {
    return fallback;
  }
}

/** 正在用新版。手机、平板没有新版，一直用旧界面的手机排法 */
export const DESK = !IS_MOBILE && savedLayout() === "new";

function addStyle(css: string, first = false) {
  const el = document.createElement("style");
  el.textContent = css;
  if (first) document.head.prepend(el);
  else document.head.append(el);
}
document.documentElement.dataset.layout = DESK ? "new" : "old";
if (DESK) addStyle(deskCss);
else {
  // 与打包进一份样式表时的先后一致：布局在组件库之前，波形的样式在它们之后
  addStyle(classicCss, true);
  addStyle(classicPlotCss);
}
