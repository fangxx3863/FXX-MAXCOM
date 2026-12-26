// 绘图页交互回归（真实浏览器）：缩放、平移、框选、冻结、分包刷新保持视口、通道面板、导出。
//
// 为什么用真实浏览器：缺陷本体在 uPlot 的坐标与指针事件上（旧版 setData 每 50ms 重置坐标，
// 拖选完立刻弹回），jsdom 没有布局也没有画布，只能桩掉，测不出来。
// 演示数据由探针手动推进（停表），断言不依赖时钟。
import { DIST, OLD, openSec } from "./ui.mjs";
import { createServer } from "node:http";
import { readFileSync, existsSync, statSync } from "node:fs";
import { join, extname } from "node:path";
import { chromium } from "playwright-core";

let pass = 0, fail = 0;
const check = (name, cond, extra) => {
  console.log((cond ? "✓ " : "✗ ") + name + (cond || extra === undefined ? "" : `  ← ${JSON.stringify(extra)}`));
  cond ? pass++ : fail++;
};
const near = (a, b, tol) => Math.abs(a - b) <= tol;

const ROOT = join(process.cwd(), DIST);
const MIME = {
  ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css",
  ".png": "image/png", ".svg": "image/svg+xml", ".json": "application/json",
  ".woff2": "font/woff2", ".woff": "font/woff", ".ttf": "font/ttf", ".map": "application/json",
};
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
const port = server.address().port;

// 浏览器缺失时跳过而非失败（同其它浏览器用例）
let browser;
try {
  browser = await chromium.launch({ channel: "chrome", headless: true });
} catch {
  try {
    browser = await chromium.launch({ headless: true });
  } catch (e) {
    console.warn("⚠ 未找到可用浏览器，跳过绘图交互回归：" + (e?.message || e));
    server.close();
    process.exit(0);
  }
}
const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
const errors = [];
page.on("pageerror", (e) => errors.push(e.message));
page.on("dialog", (d) => { errors.push("dialog: " + d.message()); void d.dismiss(); });
const open = async () => {
  await page.goto(`http://127.0.0.1:${port}/`, { waitUntil: "load" });
  await page.waitForFunction(() => window.__MAXCOM_READY__ === true, null, { timeout: 20000 });
  await page.evaluate(() => window.__MAXCOM_PLOT_PROBE__.feed(0)); // 停表
  await page.click("#sidebar button[data-page='plot']");
  await page.click("#plot-clear");
  await settle();
};
const st = () => page.evaluate(() => window.__MAXCOM_PLOT_PROBE__.state());
/** 等一次完整取数落到图上 */
const settle = async () => {
  await page.waitForTimeout(130);
  return st();
};
const feed = async (n) => {
  await page.evaluate((k) => window.__MAXCOM_PLOT_PROBE__.feed(k), n);
  return settle();
};
const over = async (i = 0) => (await page.locator("#plot-holder .u-over").nth(i).boundingBox());
const at = (b, fx, fy = 0.5) => [b.x + b.width * fx, b.y + b.height * fy];
const span = (s) => s.x.hi - s.x.lo;

await open();
let s = await feed(6000);
check("逐点：默认跟随最近 2000 点", s.follow && !s.held && s.x.hi === 5999 && span(s) === 2000, s);
check("逐点：三通道三子图", s.charts === 3, s.charts);

// ── 滚轮缩放 ──
let b = await over();
await page.mouse.move(...at(b, 0.25));
const before = await st();
const anchor = before.x.lo + span(before) * 0.25;
for (let i = 0; i < 6; i++) await page.mouse.wheel(0, -100);
s = await settle();
check("滚轮放大", span(s) < span(before) * 0.5, s.x);
check("以光标为不动点", near(s.x.lo + span(s) * 0.25, anchor, span(s) * 0.02), [s.x, anchor]);
check("放大到历史段自动冻结", s.held && !s.follow, s);
check("uPlot 坐标与视口一致", near(s.scaleX[0], s.x.lo, 1) && near(s.scaleX[1], s.x.hi, 1), [s.scaleX, s.x]);
const frozen = s.x;
s = await feed(3000);
check("新数据到达后视口不动、不弹回", s.x.lo === frozen.lo && s.x.hi === frozen.hi, [s.x, frozen]);
const live = await page.locator("#plot-live").innerText();
check("角标提示新增点数", live.includes("3000"), live);

// ── 拖动平移 ──
await page.mouse.move(...at(b, 0.5));
await page.mouse.down();
await page.mouse.move(...at(b, 0.7), { steps: 6 });
await page.mouse.up();
s = await settle();
check("左键右拖 = 看更早的数据", near(s.x.lo, frozen.lo - (frozen.hi - frozen.lo) * 0.2, span(s) * 0.03), [s.x, frozen]);
check("平移不改变跨度", near(span(s), frozen.hi - frozen.lo, 0.01));

// ── 单击不算拖动 ──
await page.click("#plot-live");
s = await settle();
check("回到实时：贴住最新且沿用疏密", s.follow && !s.held && s.x.hi === 8999 && near(span(s), frozen.hi - frozen.lo, 1), s);
await page.mouse.click(...at(b, 0.5));
s = await settle();
check("单击波形不会冻结", !s.held);

// ── Shift 框选 ──
const b0 = await st();
await page.keyboard.down("Shift");
await page.mouse.move(...at(b, 0.2, 0.2));
await page.mouse.down();
await page.mouse.move(...at(b, 0.4, 0.6), { steps: 5 });
await page.mouse.up();
await page.keyboard.up("Shift");
s = await settle();
check("Shift 拖动 = 框选横轴", near(s.x.lo, b0.x.lo + span(b0) * 0.2, 3) && near(s.x.hi, b0.x.lo + span(b0) * 0.4, 3), [b0.x, s.x]);
const [y0, y1] = b0.scaleY[0];
check("框选同时限定该图量程", near(s.scaleY[0][0], y0 + (y1 - y0) * 0.4, (y1 - y0) * 0.02) && near(s.scaleY[0][1], y0 + (y1 - y0) * 0.8, (y1 - y0) * 0.02), [b0.scaleY[0], s.scaleY[0]]);

// ── 双击复位 / Ctrl 滚轮 / 键盘 ──
await page.mouse.dblclick(...at(b, 0.5));
s = await settle();
check("冻结时双击 = 看冻结的全部数据", s.held && s.x.lo === 0 && s.x.hi === 8999, s.x);
const yb = s.scaleY[0];
await page.keyboard.down("Control");
await page.mouse.wheel(0, -100);
await page.keyboard.up("Control");
s = await settle();
check("Ctrl+滚轮只缩放 Y", s.scaleY[0][1] - s.scaleY[0][0] < (yb[1] - yb[0]) * 0.9 && s.x.hi === 8999, s.scaleY[0]);
await page.keyboard.press("f");
s = await settle();
check("F 恢复自动量程", near(s.scaleY[0][1], yb[1], 1), [yb, s.scaleY[0]]);
await page.keyboard.press("Space");
s = await settle();
check("空格回到实时", !s.held && s.follow);
await page.keyboard.press("Space");
s = await settle();
check("空格冻结", s.held);
const h0 = s.x;
await page.keyboard.press("+");
await page.keyboard.press("+");
await page.keyboard.press("ArrowLeft");
s = await settle();
check("键盘缩放与平移", span(s) < h0.hi - h0.lo && s.x.hi < h0.hi, s.x);
await page.keyboard.press("End");
s = await settle();
check("End 回到实时", !s.held && s.follow);

// ── 坐标轴 ──
const ax = await page.locator("#plot-holder .plot-axis-y").first().boundingBox();
await page.mouse.move(ax.x + ax.width / 2, ax.y + ax.height / 2);
const ya = (await st()).scaleY;
await page.mouse.wheel(0, -100);
s = await settle();
check("Y 轴上滚轮只影响该子图", s.scaleY[0][1] - s.scaleY[0][0] < ya[0][1] - ya[0][0] && near(s.scaleY[1][1], ya[1][1], 1e-6), [ya, s.scaleY]);
await page.mouse.dblclick(ax.x + ax.width / 2, ax.y + ax.height / 2);
s = await settle();
check("Y 轴双击复位", near(s.scaleY[0][1], ya[0][1], 1), [ya[0], s.scaleY[0]]);

// ── 放大到单点：原始样本、画出采样点 ──
await page.mouse.move(...at(b, 0.5));
for (let i = 0; i < 60; i++) await page.mouse.wheel(0, -100);
s = await settle();
check("放大到底停在 4 个样本", near(span(s), 4, 0.01) && s.bucket === 1, s);
await page.keyboard.press("f");
await page.keyboard.press("End");

// ── 通道面板 ──
const chip = (i) => page.locator(`#plot-chbar .ch-chip[data-ch="${i}"]`);
check("面板显示设备给的名字与单位", (await chip(1).locator(".ch-name").getAttribute("placeholder")) === "speed" && (await chip(1).locator(".ch-unit").innerText()) === "rpm");
const canvases = await page.locator("#plot-holder canvas").count();
await page.evaluate(() => { window.__c = document.querySelector("#plot-holder canvas"); });
await chip(0).locator(".ch-color").evaluate((el) => { el.value = "#ff0000"; el.dispatchEvent(new Event("input", { bubbles: true })); });
await settle();
const red = await page.evaluate(() => {
  const c = document.querySelector("#plot-holder canvas");
  const d = c.getContext("2d").getImageData(0, 0, c.width, c.height).data;
  let n = 0;
  for (let i = 0; i < d.length; i += 4) if (d[i] > 200 && d[i + 1] < 60 && d[i + 2] < 60 && d[i + 3] > 200) n++;
  return { n, same: window.__c === c };
});
check("换色即时生效且不重建图", red.n > 50 && red.same, red);
await chip(1).locator(".ch-eye").click();
s = await settle();
check("隐藏通道后剩两张子图", s.charts === 2, s.charts);
await chip(1).locator(".ch-eye").click();
await chip(1).locator(".ch-name").fill('<img src=x onerror=alert(1)>');
await chip(1).locator(".ch-name").press("Tab");
s = await settle();
check("改名只当文字显示", s.charts === 3 && (await page.locator("#plot-holder img").count()) === 0 && (await page.locator(".plot-tag").nth(1).innerText()).includes("<img"));
await chip(1).locator(".ch-more").click();
await chip(1).locator(".ch-gain").fill("0.001");
s = await settle();
check("增益改变量程", s.scaleY[1][1] < 5, s.scaleY[1]);
await chip(1).locator(".ch-gain").fill("1");
await chip(1).locator(".ch-name").fill("");

// ── 手动量程跟着图走，不随别的通道显隐而丢 ──
{
  const y1 = await page.locator("#plot-holder .plot-axis-y").nth(1).boundingBox();
  await page.mouse.move(y1.x + y1.width / 2, y1.y + y1.height / 2);
  for (let i = 0; i < 4; i++) await page.mouse.wheel(0, 100);
  const kept = (await settle()).scaleY[1];
  await chip(0).locator(".ch-eye").click();
  s = await settle();
  check("隐藏别的通道不丢手动量程", s.charts === 2 && near(s.scaleY[0][1], kept[1], 1e-6), [kept, s.scaleY]);
  await chip(0).locator(".ch-eye").click();
  await page.mouse.move(5, 5);
  await page.keyboard.press("f");
  await settle();
}

// ── 键盘切换显隐后焦点还在原处 ──
{
  await chip(0).locator(".ch-vis").focus();
  await page.keyboard.press("Space");
  s = await settle();
  const still = await page.evaluate(() => document.activeElement?.className);
  await page.keyboard.press("Space");
  s = await settle();
  check("键盘连按两次空格 = 隐藏再显示", still === "ch-vis" && s.charts === 3 && !s.held, [still, s.charts, s.held]);
  await page.evaluate(() => document.activeElement.blur());
}

// ── Shift+单击手抖 1px：不冻结 ──
{
  await page.keyboard.down("Shift");
  const [px, py] = at(b, 0.3);
  await page.mouse.move(px, py);
  await page.mouse.down();
  await page.mouse.move(px + 1, py);
  await page.mouse.up();
  await page.keyboard.up("Shift");
  s = await settle();
  check("Shift+单击手抖不冻结", !s.held && s.follow, s);
}

// ── 实时滚动中框选：框住哪段就放大哪段 ──
{
  await page.mouse.move(...at(b, 0.2));
  const x0 = (await st()).x;
  await page.keyboard.down("Shift");
  await page.mouse.down();
  await page.mouse.move(...at(b, 0.3));
  await feed(1500);
  await page.mouse.move(...at(b, 0.4));
  await page.mouse.up();
  await page.keyboard.up("Shift");
  s = await settle();
  const w = x0.hi - x0.lo;
  check("实时滚动中框选不跑偏", near(s.x.lo, x0.lo + w * 0.2, 3) && near(s.x.hi, x0.lo + w * 0.4, 3), [x0, s.x]);
  await page.keyboard.press("End");
  await settle();
}

// ── 叠加 + 右轴 ──
const pick = async (dd, text) => {
  await page.click(`#${dd} .dd-face`);
  await page.locator(".dd-popup:not(.hidden) .dd-item", { hasText: text }).first().click();
};
await pick("plot-layout-dd", "单图叠加");
await chip(2).locator(".ch-more").click();
await chip(2).locator(".ch-axis").click();
s = await settle();
check("叠加：一张图、电流走右轴", s.charts === 1 && (await page.locator("#plot-holder .plot-axis-y").count()) === 2);

// ── 测量光标 ──
await page.click("#plot-measure-btn");
await page.locator("#plot-fs").evaluate((el) => { el.value = "1000"; el.dispatchEvent(new Event("change", { bubbles: true })); });
s = await settle();
const m = await page.locator("#plot-measure").innerText();
check("测量栏给出时间差与频率", s.measuring && /Δ/.test(m) && /Hz/.test(m) && / s/.test(m), m);
{
  // 实时滚动时拖光标：落点以松手时的画面为准
  let x = s.x;
  const fa = (s.marks.a - x.lo) / (x.hi - x.lo);
  b = await over();
  await page.mouse.move(...at(b, fa));
  await page.mouse.down();
  await feed(200);
  await page.mouse.move(...at(b, 0.5), { steps: 3 });
  await page.mouse.up();
  s = await settle();
  x = s.x;
  check("实时滚动中拖光标落在指针处", near(s.marks.a, x.lo + (x.hi - x.lo) * 0.5, 6), [s.marks, x]);
  // 放大到只剩 B：A 已在画面外，读数仍在且是原始样本
  const read = () => page.locator("#plot-measure").innerText();
  await page.keyboard.press("Space");
  await settle();
  const full = await read();
  await page.mouse.move(...at(b, (s.marks.b - x.lo) / (x.hi - x.lo)));
  for (let i = 0; i < 18; i++) await page.mouse.wheel(0, -100);
  s = await settle();
  await settle();
  const far = await read();
  check("光标在画面外读数不变", s.marks.a < s.x.lo && far === full && !far.includes("—"), [s, x, full, far]);
  await page.keyboard.press("End");
  await settle();
}
await chip(1).locator(".ch-more").click();
await page.keyboard.press("m");
s = await settle();
check("点过面板按钮后快捷键仍有效：M 关闭测量", !s.measuring);

// ── 分包：整组刷新时保持缩放 ──
await pick("plot-layout-dd", "分开子图");
await page.click("#plot-mode [data-split='package']");
s = await feed(1);
check("分包：整组可见", s.package && s.follow && s.x.lo === 0 && s.x.hi === 511 && s.charts === 1, s);
if (OLD) await page.click("#plot-settings-btn");
else await openSec(page, "xaxis");
await page.fill("#plot-xstep", "10000/512");
await page.fill("#plot-xunit", "Hz");
await page.locator("#plot-xunit").press("Tab");
s = await settle();
check("分包：步进除式换算成频率轴", near(s.scaleX[1], (511 * 10000) / 512, 1), s.scaleX);
b = await over();
await page.mouse.move(...at(b, 51 / 511));
for (let i = 0; i < 8; i++) await page.mouse.wheel(0, -100);
s = await settle();
const zoomed = s.x;
check("分包：放大不会冻结", !s.held && span(s) < 200, s);
for (let i = 0; i < 5; i++) s = await feed(1);
check("分包：连续刷新 5 组，缩放范围不变", s.x.lo === zoomed.lo && s.x.hi === zoomed.hi && !s.held, [s.x, zoomed]);
check("分包：组计数", (await page.locator("#plot-info .n").innerText()).includes("6"), await page.locator("#plot-info .n").innerText());
const canvasHash = () => page.evaluate(() => document.querySelector("#plot-holder canvas").toDataURL().length + document.querySelector("#plot-holder canvas").toDataURL());
const g1 = await canvasHash();
await feed(1);
check("分包：新组确实重画", (await canvasHash()) !== g1);
await page.mouse.move(5, 5);
await page.keyboard.press("Escape");
await page.click("#plot-hold");
await settle();
const f1 = await canvasHash();
await feed(3);
check("分包：冻结后画面不变", (await canvasHash()) === f1);
check("分包：角标计组", (await page.locator("#plot-live").innerText()).includes("3"));
await page.click("#plot-live");
s = await settle();
check("分包：解冻后缩放仍在", s.x.lo === zoomed.lo && !s.held, s.x);
await page.mouse.dblclick(...at(b, 0.5));
s = await settle();
check("分包：双击回到整组", s.follow && s.x.hi === 511);

// ── 二进制格式：错开字节按钮、定长跟随通道数 × 类型 ──
const choose = async (dd, label) => {
  await page.click(`#${dd}`);
  await page.locator(".dd-popup:not(.hidden) .dd-item").getByText(label, { exact: true }).click();
};
const setNum = async (id, v) => {
  await page.fill(id, v);
  await page.locator(id).dispatchEvent("change");
};
if (!OLD) await openSec(page, "parse");
else if (!(await page.locator("#plot-settings").isVisible())) await page.click("#plot-settings-btn");
const skip = page.locator("#plot-skip");
check("文本格式不显示「错开 1 字节」", !(await skip.isVisible()));
await choose("plot-fmt-dd", "Simple Binary");
check("Simple Binary 显示「错开 1 字节」", await skip.isVisible());
await choose("plot-fmt-dd", "自定义帧");
check("自定义帧不显示「错开 1 字节」", !(await skip.isVisible()));
await setNum("#plot-channels", "3");
check("定长跟随 3 × int16", (await page.inputValue("#plot-frame-size")) === "6");
await setNum("#plot-frame-size", "12");
await setNum("#plot-channels", "2");
check("用户填过的定长不再改", (await page.inputValue("#plot-frame-size")) === "12");
await setNum("#plot-frame-size", "");
check("清空后恢复跟随", (await page.inputValue("#plot-frame-size")) === "4");
await setNum("#plot-channels", "1");
await choose("plot-fmt-dd", "文本日志");

// ── 清空、导出 ──
await page.click("#plot-mode [data-split='channel']");
await feed(500);
const dl = page.waitForEvent("download");
await page.locator("#plot-holder .plot-cell").first().click({ button: "right" });
await page.locator(".ctx-menu, #ctx-menu").first().waitFor();
await page.getByText("导出 CSV").first().click();
const file = readFileSync(await (await dl).path(), "utf8");
const rows = file.trim().split("\r\n");
check("CSV：全量 500 行、单通道、带时间列", rows.length === 501 && file.startsWith("\ufeff") && rows[0] === "index,x(s),target(rpm)", rows[0]);
await page.click("#plot-clear");
s = await settle();
check("清空", s.head === 0 && (await page.locator("#plot-empty").isVisible()), s);

// ── 设置随标签页恢复；旧配置迁移 ──
await feed(100);
await page.waitForTimeout(1200);
await open();
check("重开后恢复：采样率与通道颜色", (await page.inputValue("#plot-fs")) === "1000");
await feed(100);
check("重开后恢复通道颜色", (await chip(0).locator(".ch-color").inputValue()) === "#ff0000");

check("全程无脚本错误", errors.length === 0, errors);
console.log(`\n结果: ${pass} 过, ${fail} 挂`);
await browser.close();
server.close();
process.exit(fail ? 1 : 0);
