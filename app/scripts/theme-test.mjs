// 主题回归：原有配色不变、每套主题色值与译名齐全、文字对比度，以及切换流程（真实浏览器）。
import { DIST, OLD } from "./ui.mjs";
import { createServer } from "node:http";
import { readFileSync, existsSync, statSync } from "node:fs";
import { join, extname } from "node:path";
import { chromium } from "playwright-core";

let pass = 0, fail = 0;
const check = (name, cond, extra) => {
  console.log((cond ? "✓ " : "✗ ") + name + (cond || extra === undefined ? "" : `  ← ${JSON.stringify(extra)}`));
  cond ? pass++ : fail++;
};

// ── 静态：配色表 ──
const VARS = ["bg", "bg2", "bg3", "fg", "fg-dim", "accent", "ok", "err", "border"];
/** 最初 13 套主题的原始色值（顺序同 VARS）。用户认得的就是这些颜色，调整观感请另加主题 */
const ORIGINAL = {
  "dark": "#14161a #1b1e24 #23272f #dce0e8 #8b919c #4da3ff #33cc70 #ff5544 #2c313a",
  "light": "#eef1f6 #ffffff #e1e7f0 #12161d #455060 #6aa8ff #12813f #c22b2b #b7c1cf",
  "midnight": "#0b1020 #111830 #1a2440 #d5e2ff #7f8db0 #6aa9ff #3cd687 #ff6b6b #263455",
  "solar": "#002b36 #073642 #0e4a5a #eee8d5 #93a1a1 #268bd2 #859900 #dc322f #19505e",
  "oled": "#000000 #0b0b0d #17181c #e8e8ea #8a8d95 #4da3ff #33cc70 #ff5544 #26282e",
  "nord": "#2e3440 #3b4252 #434c5e #eceff4 #a3adc2 #88c0d0 #a3be8c #bf616a #4c566a",
  "dracula": "#282a36 #343746 #3d4053 #f8f8f2 #a9a9c0 #bd93f9 #50fa7b #ff5555 #4b4e6a",
  "solar-light": "#fdf6e3 #eee8d5 #e6dfc7 #586e75 #93a1a1 #268bd2 #859900 #dc322f #d3c9a8",
  "orange": "#1a1206 #241a0c #33250f #ffe8c7 #c9a06a #ff9838 #7ac86b #ff6b5e #4a3518",
  "red": "#1c0a0d #2a1016 #3a1a20 #ffdfe1 #c78b93 #ff5b6a #4fbf6e #ff4d5e #54252d",
  "green": "#0a160d #102216 #18321f #dff5e4 #8fb89a #39d97c #39d97c #ff6b6b #265435",
  "pink": "#1b0e18 #291724 #3a2133 #ffe1f2 #d298bb #ff6fb3 #4fd08a #ff5c72 #53324a",
  "purple": "#120a1e #1c1230 #2a1c44 #eee4ff #b3a0d9 #a678ff #59d68e #ff6b7a #3d2a5e",
};
const css = readFileSync("src/colors.css", "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
const theme = {};
for (const [, sel, body] of css.matchAll(/([^{}]*)\{([^{}]*)\}/g)) {
  if (!/^\s*(:root,\s*)?(\[data-theme="[\w-]+"\],?\s*)+$/.test(sel)) continue;
  const vars = Object.fromEntries([...body.matchAll(/--([\w-]+)\s*:\s*([^;]+);/g)].map((m) => [m[1], m[2].trim().toLowerCase()]));
  for (const [, id] of sel.matchAll(/data-theme="([\w-]+)"/g)) theme[id] = { ...theme[id], ...vars };
}
const src = readFileSync("src/theme.ts", "utf8");
const defs = [...src.matchAll(/\{ id: "([\w-]+)", group: "(\w+)", name: "([\w.]+)" \}/g)].map((m) => ({ id: m[1], group: m[2], name: m[3] }));
const i18n = readFileSync("src/i18n.ts", "utf8");

for (const [id, want] of Object.entries(ORIGINAL)) {
  const got = VARS.map((v) => theme[id]?.[v]).join(" ");
  check(`原主题 ${id} 配色不变`, got === want && defs.some((d) => d.id === id), { got, want });
}
check("清单与样式表一一对应", JSON.stringify(defs.map((d) => d.id).sort()) === JSON.stringify(Object.keys(theme).sort()));

const lum = (h) => {
  const c = [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16) / 255).map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
};
const ratio = (a, b) => (Math.max(lum(a), lum(b)) + 0.05) / (Math.min(lum(a), lum(b)) + 0.05);
for (const d of defs) {
  const v = theme[d.id] ?? {};
  check(`${d.id} 色值与中英译名齐全`, VARS.every((k) => /^#[0-9a-f]{6}$/.test(v[k] ?? "")) && i18n.split(`"${d.name}":`).length === 3);
  if (d.id in ORIGINAL) continue;
  const low = ["fg", "fg-dim", "accent", "ok", "err"].flatMap((k) => ["bg", "bg2", "bg3"].map((b) => [k, b, ratio(v[`${k}-text`] ?? v[k], v[b])])).filter((x) => x[2] < 4.5);
  if (ratio(v["on-accent"] ?? "#10131a", v.accent) < 4.5) low.push(["on-accent"]);
  check(`${d.id} 文字对比度 ≥ 4.5`, !low.length, low);
}

// ── 真实浏览器：切换 ──
const ROOT = join(process.cwd(), DIST);
const MIME = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".woff2": "font/woff2" };
const server = createServer((req, res) => {
  let p = decodeURIComponent((req.url || "/").split("?")[0]);
  if (p === "/") p = "/index.html";
  const f = join(ROOT, p);
  if (!f.startsWith(ROOT) || !existsSync(f) || !statSync(f).isFile()) {
    res.writeHead(404); return res.end("not found");
  }
  res.writeHead(200, { "content-type": MIME[extname(f)] || "application/octet-stream" });
  res.end(readFileSync(f));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const url = `http://127.0.0.1:${server.address().port}`;
const done = (code) => {
  console.log(`\n结果: ${pass} 过, ${fail} 挂`);
  process.exit(code ?? (fail ? 1 : 0));
};
let browser;
try {
  browser = await chromium.launch({ channel: "chrome", headless: true });
} catch {
  try {
    browser = await chromium.launch({ headless: true });
  } catch (e) {
    console.warn("⚠ 未找到可用浏览器，跳过主题切换回归：" + (e?.message || e));
    done();
  }
}
const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: "light" });
const page = await ctx.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(e.message));
const load = async () => {
  await page.goto(url, { waitUntil: "load" });
  await page.waitForFunction(() => window.__MAXCOM_READY__ === true, null, { timeout: 20000 });
  await page.waitForFunction(() => !document.getElementById("splash"));
};
const cur = (p = page) => p.evaluate(() => document.documentElement.dataset.theme);
const termBg = (p = page) => p.evaluate(() => {
  // 新界面的终端是透明的，底色来自外层
  for (let el = document.querySelector(".xterm-scrollable-element"); el; el = el.parentElement) {
    const c = getComputedStyle(el).backgroundColor;
    if (c !== "rgba(0, 0, 0, 0)") return c;
  }
});
/** 数据区底色：旧界面用 --bg，新界面整块数据区用 --bg2 */
const dataBg = (id) => `rgb(${[1, 3, 5].map((i) => parseInt(theme[id][OLD ? "bg" : "bg2"].slice(i, i + 2), 16)).join(", ")})`;
const pick = (id) => page.click(`#theme-pop [data-theme-value="${id}"]`);
await load();
check("首次启动仍是默认深色", (await cur()) === "dark");
await page.click("#theme-btn");
check("弹层列出全部主题与「跟随系统」", (await page.locator("#theme-pop .theme-card").count()) === defs.length + 1);
check("当前主题已标出", (await page.locator("#theme-pop .theme-card.on").getAttribute("data-theme-value")) === "dark");
const pop = await page.locator("#theme-pop").boundingBox();
check("弹层在窗口内", pop.x >= 0 && pop.y >= 0 && pop.x + pop.width <= 1280 && pop.y + pop.height <= 800, pop);
const wrong = [];
for (const d of defs) {
  await pick(d.id);
  const card = await page.evaluate((id) => getComputedStyle(document.querySelector(`#theme-pop [data-theme="${id}"]`)).backgroundColor, d.id);
  const body = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
  if ((await cur()) !== d.id || card !== body || body !== `rgb(${[1, 3, 5].map((i) => parseInt(theme[d.id].bg.slice(i, i + 2), 16)).join(", ")})`) wrong.push([d.id, card, body]);
}
check("逐个点选即时生效，色卡预览与实际底色一致，弹层不关", !wrong.length, wrong);
await pick("gruvbox-light");
check("终端配色跟着换", (await termBg()) === dataBg("gruvbox-light"), await termBg());
await page.keyboard.press("Escape");
check("Esc 关闭弹层", (await page.locator("#theme-pop").count()) === 0);
await page.click("#theme-btn");
await page.mouse.click(300, 700);
check("点外面关闭弹层", (await page.locator("#theme-pop").count()) === 0);
await load();
check("重启后保持所选主题", (await cur()) === "gruvbox-light");

await page.click("[data-page='settings']");
if (!OLD) await page.click(".tabs [data-tab=look]");
check("设置页标出同一主题", (await page.locator("#set-theme .theme-card.on").getAttribute("data-theme-value")) === "gruvbox-light");
const popup = await ctx.newPage();
await popup.goto(`${url}/popup.html?session=x&type=terminal`);
await popup.waitForFunction(() => window.__MAXCOM_POPUP_READY__ === true);
check("置顶弹窗用同一主题", (await cur(popup)) === "gruvbox-light" && (await termBg(popup)) === dataBg("gruvbox-light"));
await page.click('#set-theme [data-theme-value="system"]');
check("跟随系统：浅色系统用浅色", (await cur()) === "light");
await popup.waitForFunction(() => document.documentElement.dataset.theme === "light", null, { timeout: 3000 }).catch(() => {});
check("主窗口换主题，已打开的弹窗跟着换", (await cur(popup)) === "light" && (await termBg(popup)) === dataBg("light"));
await page.bringToFront(); // 后台标签不派发 matchMedia 变化
await page.emulateMedia({ colorScheme: "dark" });
await page.waitForTimeout(100);
check("系统切到深色时界面与终端一起换", (await cur()) === "dark" && (await termBg()) === dataBg("dark"), await termBg());

// 纯黑 / 纯白底：构建后的 CSS 会写成 #000 / #fff，取色处要认得
if (!OLD) await page.click("#d-settings-x");
await page.click("[data-page='terminal']");
await page.evaluate(() => window.__MAXCOM_TERM_PROBE__("write", "error one\r\nerror two\r\nerror three\r\n"));
await page.fill("#term-find-input", "error");
await page.waitForTimeout(300);
const hits = () => page.evaluate(() => {
  const bg = [...document.querySelectorAll(".xterm-rows span, .xterm-decoration-container *")].map((e) => getComputedStyle(e).backgroundColor);
  return [...new Set(bg)].filter((c) => !/, 0\)$/.test(c));
});
await page.click("#theme-btn");
await pick("contrast-light");
await page.waitForTimeout(300);
const lit = await hits();
check("换主题后查找命中换成新主题的淡底", lit.includes("rgb(179, 198, 236)") && !lit.includes("rgb(37, 64, 95)"), lit);
await page.keyboard.press("Escape");
const sel = await page.evaluate(() => [...document.querySelectorAll(".xterm-selection div")].map((e) => getComputedStyle(e).backgroundColor));
check("浅底上的选区看得见", sel.length > 0 && sel.every((c) => c !== "rgb(255, 255, 255)"), sel);

// 论文风格导出：任何主题下都是浅灰网格 + 深色刻度
await page.evaluate(() => {
  const st = JSON.parse(localStorage.getItem("maxcom.settings"));
  localStorage.setItem("maxcom.settings", JSON.stringify({ ...st, theme: "contrast-dark", chartStyle: "paper" }));
});
await load();
await page.click("[data-page='plot']");
await page.evaluate(() => { window.__MAXCOM_PLOT_PROBE__.feed(0); window.__MAXCOM_PLOT_PROBE__.feed(1500); });
await page.waitForTimeout(300);
const grid = () => page.evaluate(() => {
  const c = document.querySelector("#plot-holder canvas");
  const d = c.getContext("2d").getImageData(0, 0, c.width, c.height).data;
  const n = {};
  for (let i = 0; i < d.length; i += 4) if (d[i + 3] === 255) { const k = `${d[i]},${d[i + 1]},${d[i + 2]}`; n[k] = (n[k] ?? 0) + 1; }
  return n;
});
const before = await grid();
await page.evaluate(() => {
  navigator.clipboard.write = async (items) => { window.__png = await items[0].getType("image/png"); };
});
await page.click("#plot-holder .u-over", { button: "right", position: { x: 200, y: 60 } });
await page.locator(".ctx-item", { hasText: /PNG|复制图片/ }).first().click();
await page.waitForFunction(() => window.__png);
const png = await page.evaluate(async () => {
  const b = await createImageBitmap(window.__png);
  const c = document.createElement("canvas");
  [c.width, c.height] = [b.width, b.height];
  const g = c.getContext("2d");
  g.drawImage(b, 0, 0);
  const d = g.getImageData(0, 0, c.width, c.height).data;
  let light = 0, dark = 0, theme = 0;
  for (let i = 0; i < d.length; i += 4) {
    const k = `${d[i]},${d[i + 1]},${d[i + 2]}`;
    if (k === "217,217,217") light++;
    if (d[i] < 90 && d[i + 1] < 90 && d[i + 2] < 90) dark++;
    if (k === "58,58,58" || k === "208,208,208") theme++;
  }
  return { light, dark, theme };
});
check("论文风格导出：浅灰网格、刻度清晰、不带主题色", png.light > 500 && png.dark > 100 && png.theme < 20, png);
await page.waitForTimeout(100);
const after = await grid();
check("导出后屏幕上的图恢复主题色", (after["58,58,58"] ?? 0) > 500 && Math.abs((after["58,58,58"] ?? 0) - (before["58,58,58"] ?? 0)) < 200, [before["58,58,58"], after["58,58,58"]]);

for (const z of [150, 80]) {
  await page.evaluate((uiScale) => {
    const st = JSON.parse(localStorage.getItem("maxcom.settings"));
    localStorage.setItem("maxcom.settings", JSON.stringify({ ...st, uiScale }));
  }, z);
  await load();
  await page.click("#theme-btn");
  const b = await page.locator("#theme-pop").boundingBox();
  check(`界面缩放 ${z}%：弹层不出屏`, b.x >= 0 && b.y >= 0 && b.x + b.width <= 1280.5 && b.y + b.height <= 800.5, b);
}
await page.evaluate(() => localStorage.clear());
await load();
await page.setViewportSize({ width: 720, height: 420 });
await page.click("#theme-btn");
const small = await page.locator("#theme-pop").boundingBox();
check("小窗口弹层不出屏且可滚动", small.x >= 0 && small.x + small.width <= 720 && small.y + small.height <= 420
  && (await page.evaluate(() => { const e = document.getElementById("theme-pop"); return e.scrollHeight <= e.clientHeight + 1 || /auto|scroll/.test(getComputedStyle(e).overflowY); })), small);
check("无脚本错误", !errors.length, errors);
await browser.close();
server.close();
done();
