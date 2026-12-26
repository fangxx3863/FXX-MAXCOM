// 收发页真实浏览器测试的公用台架：把 LogViewPage 单独装进一页（配真实 styles.css，不依赖 dist），
// 并提供灌数据 / 量视口的页内工具。供 logview-truth-test 与 logview-fuzz-test 使用。
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { build } from "esbuild";
import { chromium } from "playwright-core";

export async function launch(what) {
  try {
    return await chromium.launch({ channel: "chrome", headless: true });
  } catch {
    try {
      return await chromium.launch({ headless: true });
    } catch (e) {
      // 浏览器缺失时跳过而非失败（同 find-jump）
      console.warn(`⚠ 未找到可用浏览器，跳过${what}：` + (e?.message || e));
      process.exit(0);
    }
  }
}

export const bundleLogView = async () =>
  (
    await build({
      entryPoints: [join(process.cwd(), "src/pages/logview.ts")],
      bundle: true, format: "iife", globalName: "LV", write: false, target: "es2020", logLevel: "silent",
    })
  ).outputFiles[0].text;

/** 页内工具（自包含，可整段搬进别的浏览器跑）：建视图、灌数据、量视口 */
export function installKit() {
  const mk = (tag, attrs, parent) => {
    const e = Object.assign(document.createElement(tag), attrs);
    parent?.appendChild(e);
    return e;
  };
  const kit = (window.kit = {});
  kit.fresh = (opts = {}) => {
    document.getElementById("kit-root")?.remove();
    const root = mk("div", { id: "kit-root" }, document.body);
    root.style.cssText = "position:fixed;left:0;top:0;z-index:99999;background:#111";
    // 两个可放置视图的容器：换容器 = 进出爆炸视图
    kit.home = mk("div", {}, root);
    kit.tile = mk("div", {}, root);
    kit.tile.style.cssText = "width:430px;height:330px;display:flex;flex-direction:column";
    const host = mk("div", {}, kit.home);
    host.style.cssText = `width:${opts.w ?? 860}px;height:${opts.h ?? 560}px;display:flex;flex-direction:column`;
    const wrap = mk("div", { id: "log-view-wrap" }, host);
    const view = mk("div", { id: "log-view" }, wrap);
    const auto = mk("input", { type: "checkbox", checked: true }, root);
    Object.assign(kit, { root, host, wrap, view, auto, ts: "none", n: 0 });
    kit.page?.dispose();
    kit.page = new LV.LogViewPage(view, { autoscroll: auto, getTsMode: () => kit.ts, maxRows: opts.maxRows, maxChars: opts.maxChars });
  };
  kit.item = (text, partial = false) => ({
    ts_ms: kit.n, text, segments: text ? [{ text }] : [], raw_hex: kit.hex(text), dir: "rx", partial,
  });
  kit.hex = (text) => Array.from(text, (c) => c.charCodeAt(0).toString(16).toUpperCase().padStart(2, "0")).join(" ");
  kit.append = (items) => kit.page.append({ epoch_anchor_ms: 0, items });
  /** 一批 k 行；f(n) 给第 n 行正文 */
  kit.feed = (k, f = (n) => `line ${n}`) => {
    const items = [];
    for (let i = 0; i < k; i++) items.push(kit.item(f(kit.n++)));
    kit.append(items);
  };
  /** 等两帧，并等到限流中的数据都渲染出来 */
  kit.frames = async () => {
    do await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r, 0))));
    while (kit.page?.renderPending);
  };
  kit.lines = () => [...kit.view.querySelectorAll(".log-line")];
  /** 视口内的行（从上到下）：行号、正文、相对视口上缘的位置 */
  kit.seen = () => {
    const r = kit.view.getBoundingClientRect();
    const out = [];
    for (const e of kit.lines()) {
      const q = e.getBoundingClientRect();
      if (q.height > 0 && q.bottom > r.top + 1 && q.top < r.bottom - 1) {
        out.push({ row: +e.dataset.row, text: e.querySelector(".log-content").textContent, top: q.top - r.top, bottom: q.bottom - r.top });
      }
    }
    return out;
  };
  kit.texts = () => kit.seen().map((x) => x.text);
  kit.gap = () => kit.view.scrollHeight - kit.view.clientHeight - kit.view.scrollTop;
  /** 从头滚到尾，返回依次看到的行号（每行一次） */
  kit.sweep = async () => {
    const rows = [];
    kit.view.scrollTop = 0;
    for (let guard = 0; guard < 5000; guard++) {
      await kit.frames();
      const seen = kit.seen();
      for (const s of seen) if (!rows.length || s.row > rows[rows.length - 1]) rows.push(s.row);
      if (kit.gap() <= 1.5) break;
      // 留一行重叠，跨步不会漏行
      kit.view.scrollTop += Math.max(20, kit.view.clientHeight - 60);
    }
    return rows;
  };
  kit.follow = (on) => {
    kit.auto.checked = on;
    kit.auto.dispatchEvent(new Event("change", { bubbles: true }));
  };
  kit.wheel = (dy) => {
    kit.view.dispatchEvent(new WheelEvent("wheel", { deltaY: dy }));
    kit.view.scrollTop += dy;
  };
}

/** 打开装好台架的页面 */
export async function openKit(browser, viewport = { width: 1000, height: 760 }) {
  const page = await browser.newPage({ viewport });
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.stack || e.message));
  await page.setContent("<!DOCTYPE html><html data-theme='dark'><body></body></html>");
  for (const f of ["colors", "styles"]) await page.addStyleTag({ content: readFileSync(join(process.cwd(), `src/${f}.css`), "utf8") });
  await page.addScriptTag({ content: await bundleLogView() });
  await page.evaluate(installKit);
  return { page, errors };
}
