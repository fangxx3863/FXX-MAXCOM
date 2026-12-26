// 测哪一种界面：UI=old 用旧界面，缺省新版。两种界面是同一份构建，只差 <html data-ui>，
// 即「没存过设置时用哪一种」（src/skin.ts）。run-tests.mjs 会把两种都跑一遍。
import { cpSync, readFileSync, rmSync, writeFileSync } from "node:fs";

export const OLD = process.env.UI === "old";
export const DIST = OLD ? "dist-old" : "dist";
/** 源码里的页面，按正在测的界面标好 */
export const pageHtml = (html) => (OLD ? html.replace("<html ", '<html data-ui="old" ') : html);

/** 新界面：右栏的某一组没展开就展开（必要时先打开右栏） */
export async function openSec(page, id) {
  const sec = page.locator(`.session-ui:not(.hidden-session) .sec[data-sec="${id}"]`);
  if (!(await sec.isVisible())) await page.click("#d-params");
  if (!(await sec.locator(".sec-b").isVisible())) await sec.locator(".sec-h").click();
}

/** 由 dist 复制出旧界面那一份 */
export function makeOldDist() {
  rmSync("dist-old", { recursive: true, force: true });
  cpSync("dist", "dist-old", { recursive: true });
  for (const f of ["index.html", "popup.html"]) {
    const p = `dist-old/${f}`;
    writeFileSync(p, readFileSync(p, "utf8").replace("<html ", '<html data-ui="old" '));
  }
}
