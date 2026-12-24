// 回归（真实浏览器 + 假后端）：爆炸视图开着时，规则面板可用、圆点跟着连接状态走、标签页快捷键不起作用。
import { startApp, check, sleep, cur } from "./app-harness.mjs";

const app = await startApp("爆炸视图回归");
const page = await app.open({ tauri: true });
await sleep(80);
await page.click(cur("#connect-btn"));
await page.click("#tab-new");
await sleep(80);
await page.click(cur("#connect-btn"));
await sleep(80);
const explode = async () => {
  await page.click(".tb-drag", { button: "right" });
  await page.click(".ctx-menu .ctx-item");
  await sleep(100);
};
const isOpen = () => page.isVisible("#explode-overlay");
const dots = () => page.locator(".explode-tile-live").evaluateAll((n) => n.map((e) => [...e.classList].at(-1)));
const tabs = () => page.locator("#tabstrip .tab").count();
await explode();
check("两个已连接的标签各占一格，圆点都亮", (await dots()).join() === "on,on", await dots());
const TILE = ".explode-tile >> nth=0 >> ";

// ── 规则面板（收发页此时不在会话根节点里）──
await page.locator(`${TILE}#toggle-rules`).evaluate((b) => b.click());
check("规则面板能打开", await page.isVisible(`${TILE}#rules-panel`));
await page.locator(`${TILE}#flt-add`).evaluate((b) => b.click());
await page.locator(`${TILE}#color-add`).evaluate((b) => b.click());
check("能新增过滤与染色规则", (await page.locator(`${TILE}.flt-row`).count()) === 1 && (await page.locator(`${TILE}.color-row`).count()) === 1);

// ── Esc 一次只收一层 ──
await page.click(`${TILE}.flt-row .dd-face >> nth=0`);
check("格子里的列表能打开", (await page.locator(".dd-popup:not(.hidden)").count()) === 1);
await page.keyboard.press("Escape");
check("Esc 先收列表，视图还在", (await page.locator(".dd-popup:not(.hidden)").count()) === 0 && (await isOpen()));

// ── 圆点 ──
const id = await page.evaluate(() => Object.keys(window.__ENG.sess)[0]);
const state = (s) => page.evaluate(([session, st]) => window.__ENG.emit("conn://state", { session, state: st }), [id, s]);
await state({ connected: false, label: "COM3", error: "拔掉了", phase: "reconnecting", attempt: 1 });
check("掉线重连中：圆点变忙", (await dots()).join() === "busy,on", await dots());
await state({ connected: false, label: "COM3", error: "拔掉了", phase: "failed", attempt: 0 });
check("连接失败：圆点变红", (await dots()).join() === "err,on", await dots());
await state({ connected: true, label: "COM3", error: null, phase: "connected", attempt: 0, kind: "serial" });
check("恢复后圆点再亮", (await dots()).join() === "on,on", await dots());

// ── 标签页快捷键 ──
const n = await tabs(), title = await page.title();
for (const k of ["Control+t", "Control+w", "Control+Tab", "Control+Shift+Tab"]) await page.keyboard.press(k);
await sleep(80);
check("Ctrl+T / W / Tab 不起作用", (await tabs()) === n && (await page.title()) === title && (await isOpen()));
await page.keyboard.press("Escape");
check("Esc 退出视图", !(await isOpen()));
await page.keyboard.press("Control+t");
check("退出后快捷键恢复", (await tabs()) === n + 1);
await app.finish();
