// 回归（真实浏览器 + 假后端）：断开还没做完就又点连接时，界面最终与引擎一致；填错的波特率不拿别的值代替。
import { startApp, check, sleep, cur } from "./app-harness.mjs";
import { testSshSettings } from "./ssh-settings-test.mjs";
import { testTcpServer } from "./tcp-server-test.mjs";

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
// 在同一个浏览器任务中设置后台连接并点击，避免 1 秒轮询在两步之间把「连接」改成「断开」。
await page.evaluate((selector) => {
  const e = window.__ENG;
  e.sess[Object.keys(e.sess)[0]].active = { type: "serial", port: "COM9" };
  e.delay.disconnect = 0;
  document.querySelector(selector).click();
}, cur("#connect-btn"));
await sleep(200);
s = await state();
check("引擎里已有别的连接：先断开再连，界面显示已连接", s.ui && s.eng, s);

// ── 波特率 ──
const typeBaud = async (v) => {
  await page.fill(cur("#topbar .tb-params input.dd-input"), v);
  await page.keyboard.press("Tab");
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

// 清空和重新连接可以发生在旧连接释放期间。模拟后台最后一批日志晚于清空到达。
const log = await app.open({ tauri: { delay: { connect: 0, disconnect: 250, open: 10 } } });
const waitFor = (p, fn, arg) => p.waitForFunction(fn, arg, { timeout: 3500 }).then(() => true, () => false);
const isUp = () => document.querySelector("#conn-state").classList.contains("on");
await log.click(cur("[data-page=logview]"));
await log.click(cur("#connect-btn"));
await log.waitForFunction(isUp);
await log.evaluate(() => {
  const e = window.__ENG, session = Object.keys(e.sess)[0];
  e.line = (text) => e.emit("conn://entries", {
    session, epoch_anchor_ms: Date.now(),
    items: [{ ts_ms: 0, text, segments: [{ text }], raw_hex: "", partial: false, dir: "rx" }],
  });
  e.line("old");
  document.querySelector("#connect-btn").click();
  document.querySelector("#clear-log").click();
  e.emit("conn://state", { session, state: { connected: true, label: "stale", phase: "connected" } });
  e.line("late old tail");
  document.querySelector("#connect-btn").click();
});
await log.waitForFunction(isUp);
await log.evaluate(() => window.__ENG.line("new first line"));
await log.waitForFunction(() => document.querySelector("#log-view").textContent.includes("new first line"));
const rows = await log.locator("#log-view .log-content").allTextContents();
check("断开后清空再重连：丢弃旧连接尾批，保留新连接首行", rows.join() === "new first line", rows);
await log.evaluate(() => {
  document.querySelector("#clear-log").click();
  window.__ENG.line("still connected");
});
check("连接中清空不拦截新日志", await waitFor(log, () => document.querySelector("#log-view").textContent.includes("still connected")));

// 后端已经排空旧队列并开始新连接，若 connected 事件丢失，首行也不能被清屏保护吞掉。
await log.evaluate(() => {
  const e = window.__ENG, session = Object.keys(e.sess)[0];
  const phase = (phase) => e.emit("conn://state", { session, state: { phase, connected: false, label: "" } });
  phase("disconnected");
  document.querySelector("#clear-log").click();
  e.line("stale");
  phase("connecting");
  e.line("welcome");
});
check("后端开始新连接后，收到已连接事件之前也保留首行", await waitFor(log, () =>
  document.querySelector("#log-view").textContent.trim() === "welcome" ||
  (document.querySelector("#log-view .log-content")?.textContent === "welcome" &&
   document.querySelectorAll("#log-view .log-content").length === 1)));

// 事件丢失时仅修改假后端，等界面主动核对。标签和连接按钮应一起恢复。
const setBackend = (state) => log.evaluate((st) => {
  const e = window.__ENG;
  if (!e.original) {
    e.original = window.__TAURI_INTERNALS__.invoke;
    window.__TAURI_INTERNALS__.invoke = (cmd, args) =>
      cmd === "conn_state" ? Promise.resolve(e.snapshot) : e.original(cmd, args);
  }
  e.snapshot = { connected: false, label: "COM3", error: null, attempt: 0, ...st };
}, state);
await setBackend({ phase: "disconnected" });
check("漏掉断开事件后，顶栏和标签自行转灰", await waitFor(log, () =>
  document.querySelector("#conn-state.off") && document.querySelector(".tab.active .tab-dot.off") &&
  document.querySelector("#connect-btn").textContent === "连接"));
await log.evaluate(() => {
  const e = window.__ENG;
  e.emit("conn://state", { session: Object.keys(e.sess)[0], state: { connected: false, label: "", phase: "connecting" } });
});
await setBackend({ phase: "reconnecting", attempt: 3 });
check("同为忙碌也校准连接阶段和重试次数", await waitFor(log, () =>
  document.querySelector("#conn-label").textContent.includes("3") && document.querySelector("#conn-state.busy")));
await setBackend({ phase: "reconnecting", attempt: 4 });
check("重试次数单独变化也更新", await waitFor(log, () => document.querySelector("#conn-label").textContent.includes("4")));
await setBackend({ connected: true, phase: "connected", label: "COM9", kind: "serial" });
check("漏掉恢复事件后重新亮绿灯", await waitFor(log, isUp));
await setBackend({ connected: true, phase: "connected", label: "COM12", kind: "serial" });
check("连接目标变更也能校准", await waitFor(log, () => document.querySelector("#conn-label").textContent.includes("COM12")));
// 暂扣一次正在进行的核对，先送达新事件，再返回旧快照。
await log.evaluate(() => {
  const e = window.__ENG;
  const invoke = window.__TAURI_INTERNALS__.invoke;
  window.__TAURI_INTERNALS__.invoke = (cmd, args) => {
    if (cmd !== "conn_state" || e.returnOld) return invoke(cmd, args);
    return new Promise((resolve) => { e.returnOld = () => resolve({ connected: false, label: "", phase: "disconnected" }); });
  };
});
await log.waitForFunction(() => !!window.__ENG.returnOld, null, { timeout: 3500 });
await log.evaluate(() => {
  const e = window.__ENG;
  e.snapshot = { connected: true, label: "COM21", kind: "serial", phase: "connected" };
  e.emit("conn://state", { session: Object.keys(e.sess)[0], state: e.snapshot });
  e.returnOld();
});
check("晚到的旧查询不能覆盖更新的状态事件", await log.evaluate(isUp) && (await log.textContent("#conn-label")).includes("COM21"));
await log.context().close();

await testSshSettings(app);
await testTcpServer(app);
await app.finish();
