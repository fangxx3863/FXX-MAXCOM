// 回归（真实浏览器 + 假后端）：断开还没做完就又点连接时，界面最终与引擎一致；填错的波特率不拿别的值代替。
import { OLD } from "./ui.mjs";
import { startApp, check, sleep, cur } from "./app-harness.mjs";

const app = await startApp("连接先后回归");
const page = await app.open({ tauri: { delay: { connect: 3, disconnect: 60, open: 15 } } });
const click = () => page.evaluate((s) => document.querySelector(s).click(), cur("#connect-btn"));
const state = () =>
  page.evaluate((root) => {
    const q = (s) => document.querySelector(root + s);
    return { ui: q("#conn-state").classList.contains("on"), busy: q("#connect-btn").classList.contains("busy"), eng: Object.values(window.__ENG.sess).some((s) => s.active) };
  }, cur(""));

await sleep(100);
await click();
await sleep(150);
check("连接成功", (await state()).ui);

let bad = [];
for (const gap of [0, 5, 20, 40, 70, 100]) {
  await click(); // 断开
  await sleep(gap);
  await click(); // 马上又连
  await sleep(300);
  const s = await state();
  if (!s.ui || !s.eng || s.busy) bad.push([gap, s]);
}
check("断开未完成就重连：最终都已连接，且界面与引擎一致", bad.length === 0, bad);

// 断开途中点连接（排队），再点一下取消
await page.evaluate(() => { window.__ENG.delay.disconnect = 600; });
await click();
const before = await page.evaluate(() => window.__ENG.calls.filter(([c]) => c === "connect").length);
await click(); // 排队连接
await click(); // = 取消
await sleep(1500);
let s = await state();
check("排队期间再点是取消：最终未连接", !s.ui && !s.eng && !s.busy, s);
check("被取消的连接没有发出去", before === (await page.evaluate(() => window.__ENG.calls.filter(([c]) => c === "connect").length)));

// 连接被拒绝（MCP 已经连着）：界面跟上引擎的实际状态
await page.evaluate(() => { const id = Object.keys(window.__ENG.sess)[0]; window.__ENG.sess[id].active = { type: "serial", port: "COM9" }; });
await page.evaluate(() => { window.__ENG.delay.disconnect = 0; });
await click();
await sleep(200);
s = await state();
check("引擎里已有别的连接：先断开再连，界面显示已连接", s.ui && s.eng, s);

// ── 波特率 ──
const typeBaud = async (v) => {
  await page.fill(cur(OLD ? "#topbar .tb-params input.dd-input" : ".f-baud input"), v);
  await page.keyboard.press("Tab");
  await sleep(150);
  if (!OLD && (await page.isVisible(cur("#d-reconn")))) await page.click(cur("#d-reconn")); // 新界面改完要点「重连」
  await sleep(150);
};
const last = () => page.evaluate(() => window.__ENG.calls.filter(([c]) => c === "connect").at(-1)?.[1].config.baud);
const count = () => page.evaluate(() => window.__ENG.calls.filter(([c]) => c === "connect").length);
await typeBaud("57600");
check("连着时改波特率：用新值重连", (await last()) === 57600 && (await state()).ui);
for (const v of ["abc", "-1", "0", "", "9600.5"]) {
  const n = await count();
  await typeBaud(v);
  s = await state();
  check(`连着时填「${v}」：提示并保持原连接`, (await count()) === n && s.ui && (await page.textContent(cur("#send-hint"))).includes("波特率无效"), s);
}
await click(); // 断开
await sleep(100);
const n = await count();
await click();
await sleep(150);
check("填错时点连接：不连，也不换成 115200", (await count()) === n && !(await state()).ui);
await typeBaud("250000");
await click();
await sleep(150);
check("列表里没有的波特率照填的来", (await last()) === 250000);

await app.finish();
