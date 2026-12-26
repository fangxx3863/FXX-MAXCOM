// 回归（真实浏览器）：关闭标签页后，它的 DOM、终端与监听器全部释放；反复增删规则不留下旧控件。
import { OLD, openSec } from "./ui.mjs";
import { startApp, check, sleep, cur } from "./app-harness.mjs";

const app = await startApp("标签页释放回归");
const page = await app.open({ tauri: true });
const cdp = await page.context().newCDPSession(page);
const count = async () => {
  await sleep(300);
  for (let i = 0; i < 3; i++) await cdp.send("HeapProfiler.collectGarbage");
  const { nodes, jsEventListeners } = await cdp.send("Memory.getDOMCounters");
  return { nodes, jsEventListeners };
};
const cycle = async (n) => {
  for (let i = 0; i < n; i++) {
    await page.click("#tab-new");
    // 各页都打开过一遍，灌点数据，再关
    for (const id of ["terminal", "plot", "tools", "flash", "logview"].filter((x) => OLD || x !== "tools")) await page.click(cur(`[data-page=${id}]`));
    await page.evaluate(() => {
      const session = window.__ENG.calls.findLast(([c]) => c === "set_active_session")[1].session;
      window.__ENG.emit("conn://raw", { session, b64: btoa("hello\r\n".repeat(50)) });
      window.__ENG.emit("conn://entries", { session, epoch_anchor_ms: 0, items: Array.from({ length: 200 }, (_, k) => ({ ts_ms: k, text: `line ${k}`, segments: [{ text: `line ${k}` }], raw_hex: "00", dir: "rx" })) });
    });
    await sleep(50);
    await page.hover("#tabstrip .tab.active"); // 新界面指着才有关闭按钮
    await page.click("#tabstrip .tab.active .tab-close");
  }
};
await cycle(2); // 预热：一次性的缓存、按需加载的分包
const a = await count();
await cycle(8);
const b = await count();
const per = { nodes: (b.nodes - a.nodes) / 8, listeners: (b.jsEventListeners - a.jsEventListeners) / 8 };
check("开关 8 张标签页后不残留 DOM（每张 < 50 个节点）", per.nodes < 50, per);
check("也不残留监听器", per.listeners < 1, per);
check("烧录进度的全局订阅已退订", (await page.evaluate(() => window.__ENG.listening("flash://progress"))) === 1);

// ── 规则：每次重画都换一批下拉，旧的要能回收 ──
if (OLD) await page.click(cur("#toggle-rules"));
else for (const id of ["flt", "color"]) await openSec(page, id);
await page.click(cur("#flt-add"));
const r0 = await count();
await page.evaluate((s) => {
  for (let i = 0; i < 40; i++) {
    document.querySelector(s + "#flt-add").click();
    document.querySelector(s + "#color-add").click();
    document.querySelector(s + "#flt-clear").click();
    document.querySelector(s + "#color-clear").click();
  }
  document.querySelector(s + "#flt-add").click();
}, cur(""));
if (!OLD) await sleep(9000); // 新界面清空后留 8 秒可撤销
const r1 = await count();
check("增删规则 40 轮不残留控件", r1.nodes - r0.nodes < 100 && r1.jsEventListeners - r0.jsEventListeners < 20, [r0, r1]);

await app.finish();
