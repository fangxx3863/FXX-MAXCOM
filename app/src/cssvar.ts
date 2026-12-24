/**
 * 读根元素上的 CSS 变量（主题色等）；没有 DOM 的环境返回空串，由调用方给默认值。
 * 颜色统一成 #rrggbb：构建时的 CSS 压缩会把 #ffffff 缩成 #fff，而画布 / 终端侧要拆分量、拼透明度。
 */
export function cssVar(name: string): string {
  if (typeof getComputedStyle !== "function") return "";
  let v = "";
  try {
    v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  } catch {
    return "";
  }
  return /^#[0-9a-f]{3}$/i.test(v) ? "#" + [...v.slice(1)].map((c) => c + c).join("") : v;
}
