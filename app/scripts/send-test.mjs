// 发送框的按键与定时发送，两种界面各跑一遍（真实浏览器 + 假后端，看真正发给后端的内容）。
import { check, cur, sleep, startApp } from "./app-harness.mjs";
import { OLD } from "./ui.mjs";

const app = await startApp("发送回归");
const page = await app.open({ tauri: true });
await page.click(cur("#connect-btn"));
await page.waitForFunction(() => Object.values(window.__ENG.sess).some((s) => s.active));
const box = page.locator(cur("#send-input"));
/** 到目前为止发出去的内容；取过就清空 */
const sent = () => page.evaluate(() => {
  const l = window.__ENG.calls.filter(([c]) => c === "send").map(([, a]) => a.payload.hex !== undefined ? `hex:${a.payload.hex}` : a.payload.text);
  window.__ENG.calls.length = 0;
  return l;
});
const uniq = (l) => [...new Set(l)];
const press = async (k) => { await box.press(k); await sleep(60); return sent(); };

// ── 按键 ──
await sent();
await box.fill("AT");
check("Ctrl+Enter 发送", String(await press("Control+Enter")) === "AT");
await box.fill("line1");
if (OLD) {
  check("旧界面：单按 Enter 是换行，不发送", !(await press("Enter")).length && (await box.inputValue()) === "line1\n");
} else {
  check("新界面：Shift+Enter 换行，不发送", !(await press("Shift+Enter")).length && (await box.inputValue()) === "line1\n");
  await box.pressSequentially("line2");
  check("新界面：Enter 把整个多行内容发出去", String(await press("Enter")) === "line1\nline2");
  check("发完全选，接着打字就换成下一条", await page.evaluate((s) => { const e = document.querySelector(s); return e.selectionStart === 0 && e.selectionEnd === e.value.length; }, cur("#send-input")));
  await box.evaluate((e) => e.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", isComposing: true, bubbles: true, cancelable: true })));
  await sleep(50);
  check("输入法选字时的回车不发送", !(await sent()).length);
  await page.click(cur("#d-how"));
  await page.locator(".ctx-menu .ctx-item").nth(1).click();
  await box.fill("x");
  check("菜单改成 Ctrl+回车发送后，Enter 是换行", !(await press("Enter")).length && (await box.inputValue()) === "x\n");
  check("改过以后 Ctrl+Enter 照样发送", String(await press("Control+Enter")) === "x\n");
  await page.reload();
  await page.waitForFunction(() => window.__MAXCOM_READY__ === true);
  await page.click(cur("#connect-btn"));
  await page.waitForFunction(() => Object.values(window.__ENG.sess).some((s) => s.active));
  await box.fill("y");
  check("重开后还记得回车是换行", !(await press("Enter")).length && (await box.inputValue()) === "y\n");
  await page.click(cur("#d-how"));
  await page.locator(".ctx-menu .ctx-item").nth(0).click();
  await box.fill("z");
  check("改回来以后 Enter 发送", String(await press("Enter")) === "z");
}

// ── 历史 ──
await box.fill("h1"); await press("Control+Enter");
await box.fill("h2"); await press("Control+Enter");
await box.fill("");
await box.press("ArrowUp");
const up1 = await box.inputValue();
await box.press("ArrowUp");
const up2 = await box.inputValue();
await box.press("ArrowDown");
check("↑↓ 翻发送历史", up1 === "h2" && up2 === "h1" && (await box.inputValue()) === "h2", [up1, up2, await box.inputValue()]);

// ── 定时发送 ──
const timer = page.locator(cur("#timer-send"));
await page.locator(cur("#timer-ms")).fill("40");
await page.locator(cur("#timer-ms")).press("Tab");
await box.fill("SPEED 100");
await sent();
await timer.setChecked(true);
await sleep(200);
const a = await sent();
check("勾上定时后按间隔发框里的内容", a.length >= 2 && uniq(a).join() === "SPEED 100", a);
await box.fill("");
await box.pressSequentially("SPEED 2", { delay: 30 });
await sleep(120);
const b = await sent();
check("内容改到一半，定时发的还是开始时那条", b.length >= 3 && uniq(b).join() === "SPEED 100", uniq(b));
if (!OLD) {
  check("改动过才出现“更新定时”", await page.isVisible(cur("#d-swap")));
  await box.pressSequentially("00");
  await page.click(cur("#d-swap"));
  await sent();
  await sleep(150);
  const c = await sent();
  check("点“更新定时”后换成新内容，按钮随即收起", c.length >= 2 && uniq(c).join() === "SPEED 200" && !(await page.isVisible(cur("#d-swap"))), c);
}
await box.fill("SPEED 300");
await press("Control+Enter");
await sleep(150);
const d = await sent();
check("自己发送一次，定时跟着换成这一条", d.length >= 2 && uniq(d).join() === "SPEED 300", d);
await page.locator(cur("#timer-ms")).fill("500");
await page.locator(cur("#timer-ms")).press("Tab");
await sent();
await sleep(200);
const slow = (await sent()).length;
await page.locator(cur("#timer-ms")).fill("40");
await page.locator(cur("#timer-ms")).press("Tab");
await sleep(200);
const e = await sent();
check("改间隔立即生效，内容不变", slow <= 1 && e.length >= 3 && uniq(e).join() === "SPEED 300", [slow, e]);
await timer.setChecked(false);
await sleep(80);
await sent();
await sleep(150);
check("取消勾选就停", !(await sent()).length);
await box.fill("");
await timer.click();
await sleep(100);
check("框里空着时定时勾不上", !(await timer.isChecked()) && !(await sent()).length);

await app.finish();
