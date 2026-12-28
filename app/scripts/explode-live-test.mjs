// 回归（真实浏览器 + 假后端）：爆炸视图开着时，规则面板可用、圆点跟着连接状态走、标签页快捷键不起作用。
import { startApp, check, sleep, cur } from "./app-harness.mjs";

const app = await startApp("爆炸视图回归");
const page = await app.open({ tauri: true });
await sleep(80);
// 非客户区的鼠标由 Win32 处理，浏览器拿不到 :hover。模拟真实窗口事件，鼠标停在页面别处。
const caption = (id) => page.evaluate((id) => {
  window.__ENG.emit("window://caption-hover", id);
  return [...document.querySelectorAll("#win-controls .nc-hover")].map((e) => e.id).join();
}, id);
const tip = (id) => page.locator("#" + id).evaluate((b) => {
  const s = getComputedStyle(b, "::after");
  return s.visibility === "visible" && s.content === JSON.stringify(b.title) && s.pointerEvents === "none" ? b.title : "";
});
// 不注入任何非客户区消息：WebView 自己收到的鼠标也应显示相同的提示。
await page.locator("#win-min").hover();
await sleep(600);
check("仅 DOM 悬停也显示最小化提示", (await tip("win-min")) === "最小化");
await page.locator("#win-close").hover();
await sleep(600);
check("移动到关闭按钮后只显示关闭提示", (await tip("win-close")) === "关闭" && !(await tip("win-min")));
await page.mouse.move(300, 300);
check("指针移出后清理按钮提示", !(await tip("win-close")) && !(await page.locator("#win-controls .nc-hover").count()));

// WebView 把指针交给系统时会先后收到两路消息，任一路离开都不应清掉另一路的命中。
const close = page.locator("#win-close");
await close.hover();
await caption("win-close");
await page.mouse.move(300, 300);
await sleep(600);
check("转交给非客户区后 DOM 离开不清除原生命中", (await tip("win-close")) === "关闭" &&
  await close.evaluate((b) => getComputedStyle(b).backgroundColor !== "rgba(0, 0, 0, 0)"));
// Windows 的命中没有变化时不会补发事件。模拟键内微移，提示不应重新计时。
await close.dispatchEvent("pointerenter");
await close.dispatchEvent("pointerleave");
check("关闭键内微移时提示持续显示", (await tip("win-close")) === "关闭");
check("两路都离开才收起关闭提示", !(await caption(null)) && !(await tip("win-close")));
await caption("win-min");
await page.locator("#win-min").hover();
await caption(null);
await sleep(600);
check("转交给 DOM 后原生离开不清除网页命中", (await tip("win-min")) === "最小化");
await page.mouse.move(300, 300);
check("回到内容区后提示消失", !(await tip("win-min")) && !(await page.locator("#win-controls .nc-hover").count()));

// 桌面端调整显示比例时，更新原生窗口命中测试使用的物理像素比。
const ratios = await page.evaluate(() => {
  const changed = () => window.dispatchEvent(new Event("resize"));
  const saved = Object.getOwnPropertyDescriptor(window, "devicePixelRatio");
  Object.defineProperty(window, "devicePixelRatio", { value: 1.5, configurable: true });
  changed();
  changed();
  if (saved) Object.defineProperty(window, "devicePixelRatio", saved);
  else delete window.devicePixelRatio;
  changed();
  return window.__ENG.calls.filter(([cmd, a]) => cmd === "plugin:event|emit" && a.event === "window://caption-ratio")
    .map(([, a]) => a.payload);
});
check("缩放同步给宿主且相同比例不重复通知", ratios.join() === "1,1.5,1", ratios);

check("最小化非客户区立即高亮，提示稍后显示", (await caption("win-min")) === "win-min" && !(await tip("win-min")));
await sleep(600);
check("最小化悬浮提示", (await tip("win-min")) === "最小化");
check("切到最大化立即收起最小化提示", (await caption("win-max")) === "win-max" && !(await tip("win-min")));
await sleep(600);
check("最大化悬浮提示", (await tip("win-max")) === "最大化");
await page.evaluate(() => {
  const api = window.__TAURI_INTERNALS__, invoke = api.invoke;
  api.invoke = (cmd, args) => cmd === "plugin:window|is_maximized" ? Promise.resolve(true) : invoke(cmd, args);
  window.__ENG.emit("tauri://resize", { width: 1280, height: 820 });
});
check("最大化后提示与按钮图标一同变成还原", (await tip("win-max")) === "还原" && await page.isVisible("#win-max .icon-restore"));
await caption("win-close");
await caption(null);
await sleep(550);
check("提早离开不弹出关闭提示", !(await tip("win-close")) && !(await page.locator("#win-controls .nc-hover").count()));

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
check("爆炸视图里关闭键也有非客户区高亮", (await caption("win-close")) === "win-close");
await sleep(600);
check("关闭键提示与危险色背景", (await tip("win-close")) === "关闭" &&
  await page.locator("#win-close").evaluate((b) => getComputedStyle(b).backgroundColor !== "rgba(0, 0, 0, 0)"));
check("离开非客户区立即消除高亮与提示", !(await caption(null)) && !(await tip("win-close")));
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
// 主窗口会定期查询连接状态。模拟掉线时，查询也要和发送给页面的事件一致。
await page.evaluate((id) => {
  const api = window.__TAURI_INTERNALS__, invoke = api.invoke;
  api.invoke = (cmd, args) => cmd === "conn_state" && args.session === id && window.__ENG.currentState
    ? Promise.resolve(window.__ENG.currentState) : invoke(cmd, args);
}, id);
const state = (s) => page.evaluate(([session, st]) => {
  window.__ENG.currentState = st;
  window.__ENG.emit("conn://state", { session, state: st });
}, [id, s]);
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
