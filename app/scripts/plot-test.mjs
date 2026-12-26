// PlotPage 功能回归：esbuild 打包 src/pages/plot.ts（stub uplot/css），jsdom 中驱动状态机。
// 场景：子图/叠加/柱状/同屏、通道显隐、增益偏移变换、Y 轴预设、ASCII 自动通道结构重建。
import { pageHtml } from "./ui.mjs";
import { readFileSync, writeFileSync, mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { JSDOM } from "jsdom";

// 直接用真实 index.html 的绘图页骨架，元素改名时这里会一起失败
const html = pageHtml(readFileSync("index.html", "utf8"));
const section = html.slice(html.indexOf('<section id="page-plot"'), html.indexOf('<section id="page-stats"'));
const dom = new JSDOM(`<!doctype html><html><body>${section}</body></html>`, { url: "http://localhost/", pretendToBeVisual: true });
const w = dom.window;
w.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
global.document = w.document;
global.window = w;
global.HTMLElement = w.HTMLElement;
global.HTMLInputElement = w.HTMLInputElement;
global.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
global.requestAnimationFrame = (cb) => setTimeout(cb, 0);
global.MutationObserver = class { observe() {} };
global.getComputedStyle = w.getComputedStyle.bind(w);
global.localStorage = w.localStorage;

const dir = mkdtempSync(join(tmpdir(), "plot-test-"));
writeFileSync(join(dir, "uplot-stub.js"), `
class FakeUPlot {
  constructor(opts, data, target) {
    opts.__target = null;
    globalThis.__lastOpts = opts;
    if (!globalThis.__plots) globalThis.__plots = [];
    globalThis.__plots.push(this);
    this.opts = opts;
    this.series = [{}, ...opts.series.slice(1)];
    this.width = opts.width; this.height = opts.height;
    this.setDataCalls = [];
    this.root = document.createElement("div");
    this.over = document.createElement("div");
    this.root.appendChild(this.over);
    this.cursor = { left: -10 };
    this.scales = { x: {}, y: {} };
    if (target) target.appendChild(this.root);
  }
  static sync(key) { return { key, unsub() {} }; }
  batch(fn) { fn(); }
  setScale(k, r) { this.scales[k] = r; }
  setSeries(i, o) { Object.assign(this.series[i], o); }
  setData(d) { this.setDataCalls.push(d); globalThis.__lastSetData = d; }
  setSize(s) { globalThis.__lastSetSize = s; this.width = s.width; }
  redraw() { globalThis.__redraws = (globalThis.__redraws ?? 0) + 1; }
  destroy() {}
}
module.exports = FakeUPlot;
`);
writeFileSync(join(dir, "css-stub.js"), `module.exports = {};`);
writeFileSync(join(dir, "entry.ts"), `
export * from "${join(process.cwd(), "src/plotview.ts").replace(/\\/g, "/")}";
import { MockPlot } from "${join(process.cwd(), "src/mockplot.ts").replace(/\\/g, "/")}";
import { PlotControls } from "${join(process.cwd(), "src/plotcontrols.ts").replace(/\\/g, "/")}";
import * as pv from "${join(process.cwd(), "src/plotview.ts").replace(/\\/g, "/")}";
globalThis.pv = pv;
globalThis.MockPlot = MockPlot;
globalThis.PlotControls = PlotControls;
import { PlotPage, Y_PRESETS } from "${join(process.cwd(), "src/pages/plot.ts").replace(/\\/g, "/")}";
import { LogViewPage } from "${join(process.cwd(), "src/pages/logview.ts").replace(/\\/g, "/")}";
globalThis.PlotPage = PlotPage;
globalThis.Y_PRESETS = Y_PRESETS;
globalThis.LogViewPage = LogViewPage;
`);
// esbuild JS API：跨平台（Windows 下 node_modules/.bin/esbuild 是 sh 脚本，spawnSync 会 ENOENT）
const { buildSync } = await import("esbuild");
buildSync({
  entryPoints: [join(dir, "entry.ts")],
  bundle: true,
  format: "cjs",
  platform: "node",
  alias: {
    uplot: join(dir, "uplot-stub.js"),
    "uplot/dist/uPlot.min.css": join(dir, "css-stub.js"),
  },
  loader: { ".css": "empty" },
  outfile: join(dir, "bundle.cjs"),
  logLevel: "silent",
});

await import("file://" + join(dir, "bundle.cjs"));
const { PlotPage, Y_PRESETS } = globalThis;

// ── 断言工具 ──
let pass = 0, fail = 0;
function check(name, cond) {
  if (cond) { pass++; console.log("✓", name); }
  else { fail++; console.error("✗", name); }
}
const { pv, MockPlot, PlotControls } = globalThis;
const near = (a, b, tol = 1e-9) => Math.abs(a - b) <= tol;

// ── 视口数学（无 DOM）──
{
  const v = new pv.Viewport();
  v.span = 100;
  v.setExtent({ first: 0, head: 1000 });
  check("跟随：贴住最新 100 点", v.x.lo === 899 && v.x.hi === 999);
  v.setExtent({ first: 0, head: 40 });
  check("数据不满一屏：从左往右填", v.x.lo === 0 && v.x.hi === 100);
  v.setExtent({ first: 0, head: 1000 });
  v.zoom(2, 0.3);
  check("跟随时缩小：仍跟随", v.follow && v.span === 200);
  v.zoom(0.5, 0.25);
  check("放大：不动点不变并停住", !v.follow && near(v.x.lo + (v.x.hi - v.x.lo) * 0.25, 799 + 200 * 0.25));
  const x = v.x;
  v.setExtent({ first: 500, head: 2000 });
  check("停住后新数据不影响视口", v.x.lo === x.lo && v.x.hi === x.hi);
  v.pan(-100);
  check("平移到头被挡住且跨度不变", v.x.lo === 500 && near(v.x.hi - v.x.lo, x.hi - x.lo));
  v.resume();
  check("恢复跟随沿用当前疏密", v.follow && v.span === Math.round(x.hi - x.lo) && v.x.hi === 1999);
  v.showAll();
  check("铺满全部", v.x.lo === 500 && v.x.hi === 1999 && !v.follow);
  v.box(0.8, 0.2);
  check("反向框选等价于正向", near(v.x.lo, 500 + 1499 * 0.2, 1e-6) && near(v.x.hi, 500 + 1499 * 0.8, 1e-6));
  for (let i = 0; i < 200; i++) v.zoom(0.8, 0.5);
  check("放大有下限", near(v.x.hi - v.x.lo, pv.MIN_SPAN, 1e-6));
}
{
  const v = new pv.Viewport();
  v.package = true;
  v.setExtent({ first: 0, head: 512 });
  v.box(0.1, 0.2);
  const x = v.x;
  v.setExtent({ first: 0, head: 512 });
  check("分包刷新：缩放范围保持", v.x.lo === x.lo && v.x.hi === x.hi);
  v.setExtent({ first: 0, head: 32 });
  check("分包组长骤减、视口落空：回到整组", v.follow && v.x.hi === 31);
}
{
  // 数据还没填满窗口（慢速设备要好几分钟才填满）
  const v = new pv.Viewport();
  v.span = 2000;
  v.setExtent({ first: 0, head: 500 });
  v.hold();
  check("未填满时冻结：画面不动", v.x.lo === 0 && v.x.hi === 2000);
  v.resume();
  check("未填满时冻结再恢复：窗口设置不变", v.follow && v.span === 2000);
  v.zoom(0.8, 0.125);
  check("未填满时放大：光标下的点不动", near(v.x.lo + (v.x.hi - v.x.lo) * 0.125, 250, 1e-6));
  v.resume();
  v.setExtent({ first: 0, head: 5500 });
  check("放大后恢复：沿用新疏密而不是变成全部", v.span === 1600 && v.x.hi === 5499);
}
{
  const v = new pv.Viewport();
  v.capacity = 1500;
  v.span = 2000;
  v.setExtent({ first: 0, head: 500 });
  const w0 = v.x.hi - v.x.lo;
  v.zoom(1.2, 0.5);
  check("未填满时缩小：不会反而放大", v.x.hi - v.x.lo >= w0 - 1);
}
{
  const v = new pv.Viewport();
  v.span = 2000;
  v.setExtent({ first: 0, head: 500 });
  v.hold();
  v.showAll();
  v.resume();
  check("未填满时冻结 → 铺满 → 恢复：窗口设置不变", v.span === 2000);
}
{
  const v = new pv.Viewport();
  v.capacity = 1000;
  v.span = 5000;
  v.setExtent({ first: 4000, head: 5000 });
  check("窗口大于缓冲容量：按容量铺满", v.x.lo === 4000 && v.x.hi === 4999);
}
{
  const v = new pv.Viewport();
  v.package = true;
  v.setExtent({ first: 0, head: 512 });
  v.jump("end");
  v.setExtent({ first: 0, head: 1024 });
  check("分包看整组时按 End：组变长仍看整组", v.follow && v.x.hi === 1023);
}
{
  const m = new pv.RateMeter();
  for (let i = 0; i <= 10; i++) m.push(i * 100, i * 10);
  check("速率：平均值", near(m.perSec(1000), 100, 1e-6));
  check("速率：停收后归零，不报旧值", m.perSec(9000) === 0);
}
check("量程：小幅抖动不跟着跳", pv.autoRange([0, 10], [1, 9], true).join() === "0,10");
check("量程：越界立即放大", pv.autoRange([0, 10], [1, 12], true)[1] > 12);
check("量程：静止时贴合小纹波", pv.autoRange([0, 10], [5, 5.1], false)[1] < 5.2);
check("量程：恒定信号不贴边", (([a, b]) => a < 3 && b > 3)(pv.autoRange(null, [3, 3], true)));
check("步进支持除式", pv.parseStep("10000/1024") === 10000 / 1024 && pv.parseStep("0.5") === 0.5);
check("步进拒绝非法输入", ["", "abc", "1/0", "0", "1/2/3", "1/", "-1"].every((x) => Number.isNaN(pv.parseStep(x))));
check("刻度位数一致", pv.fmtTicks([0, 0.05, 0.1]).join() === "0,0.05,0.10");
check("刻度位数足够区分", pv.fmtTicks([0, 0.25, 0.5, 0.75]).join() === "0,0.25,0.50,0.75" && pv.fmtTicks([0, 2.5, 5]).join() === "0,2.5,5.0");
check("大数小波动：刻度互不相同", new Set(pv.fmtTicks([8388590, 8388595, 8388600, 8388605])).size === 4);
{
  const hz = { start: 24e9, step: 1e5, unit: "Hz" };
  check("科学计数的指数不能被去尾零", pv.fmtX(pv.toX(51, hz), hz) === "24005100000 Hz" || Number(pv.fmtX(pv.toX(51, hz), hz).split(" ")[0]) === 24005100000);
  check("极小横坐标读数正确", Number(pv.fmtX(1e-10, { start: 0, step: 1e-10, unit: "s" }).split(" ")[0]) === 1e-10);
  // 扫一遍量级：读数必须能还原到半个步长以内
  let bad = 0;
  for (let e = -11; e <= 11; e++) for (const m of [1, 2.5, 7]) for (const i of [0, 1, 9, 10, 51, 1000, 123456]) for (const s of [0, 24e9, -3.3]) {
    const c = { start: s, step: m * 10 ** e, unit: "u" };
    const v = pv.toX(i, c);
    if (Math.abs(Number(pv.fmtX(v, c).split(" ")[0]) - v) > Math.max(c.step * 0.51, Math.abs(v) * 1e-14)) bad++;
  }
  check("各量级读数误差不超过半步", bad === 0);
}
check("大整数读数逐位显示", pv.fmtVal(1234570889) === "1234570889");
{
  const x = { start: 0, step: 0.001, unit: "s" };
  check("相邻样本的时间读得出差别", pv.fmtX(pv.toX(2023690, x), x) === "2023.69 s" && pv.fmtX(pv.toX(2023693, x), x) === "2023.693 s");
  check("只填步进不填单位也换算", pv.fmtX(pv.toX(3, { start: 0, step: 0.5, unit: "" }), { start: 0, step: 0.5, unit: "" }) === "1.5");
}
check("大数刻度用科学计数", pv.fmtTicks([0, 2e9]).join() === "0,2e9");
check("读数去掉尾零", pv.fmtVal(1500) === "1500" && pv.fmtVal(0.5) === "0.5" && pv.fmtVal(null) === "—");

// ── 页面 ──
const mock = new MockPlot();
mock.manual = true;
const calls = [];
const api = {
  plotView: async (q) => mock.view(q),
  plotHold: async (on) => { calls.push(["hold", on]); mock.hold(on); },
  plotClear: async () => mock.clear(),
  plotExportCsv: async (_p, q) => mock.csv(q),
  setPlotFormat: async (f) => { calls.push(["fmt", f]); mock.setFormat(f); },
  setPlotBuffer: async (n) => { calls.push(["buf", n]); mock.setCapacity(n); },
};
Object.defineProperty(HTMLElement.prototype, "clientWidth", { get() { return 800; }, configurable: true });
Object.defineProperty(HTMLElement.prototype, "clientHeight", { get() { return 200; }, configurable: true });
const root = document.querySelector("#page-plot");
root.classList.remove("hidden");
const page = new PlotPage(root, api);
check("打开页面先解除上个页面留下的冻结", JSON.stringify(calls) === '[["hold",false]]');
const controls = new PlotControls(root, page, api);
const idle = () => new Promise((r) => setTimeout(r, 15));
const settle = async () => { await idle(); await page.tick(); await idle(); };
const fire = (el, type) => el.dispatchEvent(new w.Event(type, { bubbles: true }));
const holder = root.querySelector("#plot-holder");
const barsEl = root.querySelector("#plot-bars");
const chbar = root.querySelector("#plot-chbar");
const chip = (i, sel) => chbar.querySelector(`.ch-chip[data-ch="${i}"] ${sel}`);
const live = () => globalThis.__plots.filter((p) => p.root.isConnected);
const lastData = (i) => live()[i].setDataCalls.at(-1);

await settle();
check("无数据时说明原因", !root.querySelector("#plot-empty").classList.contains("hidden"));
mock.feed(100);
await settle();
check("子图模式建 3 格", holder.querySelectorAll(".plot-cell").length === 3);
check("通道面板 3 项", chbar.querySelectorAll(".ch-chip").length === 3);
check("总点数", root.querySelector("#plot-info .n").textContent.includes("100"));
check("柱状区隐藏", barsEl.classList.contains("hidden"));

const raw = lastData(1)[1][5];
chip(1, ".ch-gain").value = "2"; fire(chip(1, ".ch-gain"), "input");
chip(1, ".ch-off").value = "10"; fire(chip(1, ".ch-off"), "input");
check("增益×2+偏移10 生效", near(lastData(1)[1][5], raw * 2 + 10, 1e-9));
mock.view = ((orig) => (q) => { const v = orig(q); if (v.series[1]) v.series[1][3] = null; return v; })(mock.view.bind(mock));
mock.feed(1);
await settle();
check("缺测点经增益后仍是断点，不变成 0", lastData(1)[1][3] === null);

chip(0, ".ch-vis").checked = false; fire(chip(0, ".ch-vis"), "change");
check("隐藏通道后子图减少", holder.querySelectorAll(".plot-cell").length === 2);
page.setLayout("overlay");
check("叠加模式仅 1 图", holder.querySelectorAll(".plot-cell").length === 1 && live().at(-1).series.length === 4);
check("叠加继承显隐", live().at(-1).series[1].show === false);

page.setViewMode("bars");
check("纯柱状：波形隐藏 + 3 表", holder.classList.contains("hidden") && barsEl.querySelectorAll(".bar-meter").length === 3);
page.setLayout("subplots");
page.setViewMode("both");
check("同屏子图：柱状表在波形右侧", holder.querySelectorAll(".plot-cell.side-bars .bar-side .bar-meter").length === 2);
page.setViewMode("waveform");

page.setYRange("s16");
check("Y 预设 int16", live()[0].opts.scales.y.range().join() === "-32768,32767");
check("Y_PRESETS.auto 为 null", Y_PRESETS.auto === null);
page.setYRange("auto");
const count = globalThis.__plots.length;
chip(1, ".ch-color").value = "#ff0000"; fire(chip(1, ".ch-color"), "input");
check("换色不重建图且取色函数更新", globalThis.__plots.length === count && live()[0].opts.series[1].stroke() === "#ff0000");
chip(1, ".ch-name").value = "<b>x</b>"; fire(chip(1, ".ch-name"), "input");
check("通道名不当 HTML", !holder.querySelector("b") && holder.querySelector(".plot-tag").textContent.startsWith("<b>x</b>"));

// 冻结顺序：连点两次必须按顺序到达后端
calls.length = 0;
page.toggleHold(); page.toggleHold(); page.toggleHold();
await settle();
check("冻结命令按点击顺序送达", calls.filter((c) => c[0] === "hold").map((c) => c[1]).join() === "true,false,true" && page.isHeld);
page.resume();
await settle();

// 设置保存 / 恢复 / 旧配置迁移
controls.restore({ "plot.fmt": "ascii_delimited", "plot.delimiter": ",", "plot.buffer": "10000" });
check("旧默认逗号迁移为自动", controls.buildFormat().delimiter === "auto");
check("旧默认缓冲迁移为 100000", controls.snapshot()["plot.buffer"] === "100000");
controls.restore({ "plot.v": "2", "plot.fmt": "ascii_delimited", "plot.delimiter": ",", "plot.asplit": "package", "plot.channels": "2" });
check("新配置里的逗号原样保留", JSON.stringify(controls.buildFormat()) === JSON.stringify({ type: "ascii_delimited", delimiter: ",", split: "package", channel_count: 2 }));
const saved = controls.snapshot();
controls.restore(saved);
check("保存→恢复不变", JSON.stringify(controls.snapshot()) === JSON.stringify(saved));
check("通道设置随标签页保存", JSON.parse(saved["plot.ch"]).speed.color === "#ff0000" && JSON.parse(saved["plot.ch"]).speed.gain === 2);
mock.feed(1);
await settle();
check("切到分包：单通道整组", holder.querySelectorAll(".plot-cell").length === 1 && lastData(0)[1].length === 512);
{
  const peak = root.querySelector(".ch-peak");
  check("分包：给出峰值位置", root.querySelector("#plot-main").classList.contains("package") && /^\d+$/.test(peak?.textContent.match(/\d+/)?.[0] ?? ""));
}

// ── 用固定返回驱动页面：认不出的行、无名单通道、特殊名字 ──
{
  const real = api.plotView;
  let dto = null;
  api.plotView = async () => structuredClone(dto);
  const mk = (names, data, over = {}) => ({
    package: false, epoch: 100, rev: 1, first: 0, head: data[0]?.length ?? 0, capacity: 1000, held: false, unchanged: false,
    bucket: 1, x0: 0, dx: 1, pending: 0, errors: 0, truncated: 0, relayout: 0, config_error: null, preview: null,
    channels: names.map((name, i) => ({ name, unit: "", last: data[i].at(-1) ?? null, len: data[i].length, seq: 0 })),
    series: data, metrics: data.map(() => null), ...over,
  });
  dto = mk([], []);
  await settle();
  const empty = root.querySelector("#plot-empty");
  const before = empty.textContent;
  dto = { ...mk([], []), unchanged: true, errors: 2, preview: { raw: "system ready", fields: [], accepted: false, reason: "no_number" } };
  await settle();
  check("收到但认不出：说明原因而不是「没有数据」", !empty.classList.contains("hidden") && empty.textContent !== before);

  dto = mk([""], [[1, 2, 3]], { epoch: 101 });
  await settle();
  dto = mk([""], [[]], { epoch: 102 });
  await settle();
  check("清空后旧波形不残留", lastData(0)[0].length === 0);
  dto = mk([""], [[1, 9, 3]], { epoch: 103, package: true });
  await settle();
  check("无名单通道切到分包：版式跟着换", root.querySelector("#plot-main").classList.contains("package"));
  const stat = { count: 8192, last: 0, mean: 0, std: 0, variance: 0, min: 0, max: 9, peak_to_peak: 9, rms: 0, min_at: 5, max_at: 1003 };
  dto = mk([""], [[0, 9, 0, 0]], { epoch: 103, rev: 2, package: true, bucket: 16, dx: 8, head: 8192, metrics: [stat] });
  await settle();
  check("分包抽稀后峰值位置仍是真实序号", root.querySelector(".ch-peak").textContent.includes("1003"));

  dto = mk(["constructor", "__proto__", "ok"], [[1], [2], [3]], { epoch: 104 });
  await settle();
  check("特殊名字也是普通通道", holder.querySelectorAll(".plot-cell").length === 3 && ({}).color === undefined);

  dto = mk(["temp"], [[1]], { epoch: 105 });
  await settle();
  dto = mk(["pres", "temp"], [[1], [2]], { epoch: 106 });
  await settle();
  check("新通道避开在用的颜色", chip(0, ".ch-color").value !== chip(1, ".ch-color").value);

  const nameBox = chip(1, ".ch-name");
  nameBox.focus(); nameBox.value = "wat";
  dto = mk(["pres", "temp", "hum"], [[1], [2], [3]], { epoch: 106, rev: 2 });
  await settle();
  check("改名途中冒出新通道：焦点与文字保留", document.activeElement === chip(1, ".ch-name") && chip(1, ".ch-name").value === "wat");
  document.activeElement.blur();
  api.plotView = real;

  const notices = [];
  page.onNotice = (m, err) => notices.push([m, err]);
  const save = api.plotExportCsv;
  api.plotExportCsv = async () => { throw "disk full"; };
  await page.exportCsv();
  api.plotExportCsv = save;
  check("导出失败要告诉用户", notices.length === 1 && notices[0][1] && notices[0][0].includes("disk full"));
}
await settle();
page.restoreChannels('{"fft":{"color":"red;}","gain":"x"}}');
check("坏的通道配置被纠正", (() => { const c = JSON.parse(page.channelSnapshot()).fft; return /^#/.test(c.color) && c.gain === 1; })());

// 10) 收发页快捷过滤：命中才显示，新旧数据即时生效
// （虚拟化后行挂在 .log-chunk 分页容器里，用辅助函数按序取行 DOM）
const lvView = document.createElement("div");
const lv = new globalThis.LogViewPage(lvView, { autoscroll: { checked: false }, getTsMode: () => "none" });
const lvRows = () => Array.from(lvView.querySelectorAll(".log-line"));
// 被过滤的行不产生 DOM（也容许以 .hidden 隐藏），故按「看得见的行」逐条核对内容与顺序
const lvShown = () => lvRows().filter((r) => !r.classList.contains("hidden")).map((r) => r.dataset.raw).join("|");
/** 渲染可能被限流推迟（机器忙时），等它补上 */
const lvDrawn = async () => { while (lv.renderPending) await new Promise((r) => setTimeout(r, 10)); };
const mkItem = (text) => ({ ts_ms: 1, text, segments: [], raw_hex: "" });
lv.append({ epoch_anchor_ms: 0, items: [mkItem("ERROR: boom"), mkItem("INFO: ok")] });
{
  const rows = lvRows();
  check("无过滤两行可见", rows.length === 2 && !rows[0].classList.contains("hidden"));
  lv.setQuickFilter("ERROR");
  check("正则过滤仅匹配行可见", lvShown() === "ERROR: boom");
  lv.append({ epoch_anchor_ms: 0, items: [mkItem("ERROR: again"), mkItem("WARN: x")] });
  await lvDrawn();
  check("新行同样受过滤约束", lvShown() === "ERROR: boom|ERROR: again" && lv.lineCount === 4);
  lv.setQuickFilter("");
  check("清空过滤全部恢复", lvShown() === "ERROR: boom|INFO: ok|ERROR: again|WARN: x");
  lv.setQuickFilter("["); // 非法正则 → 子串匹配
  check("非法正则回退子串", lvShown() === "");
  lv.setQuickFilter("boom");
  check("子串匹配生效", lvShown() === "ERROR: boom");
  lv.setQuickFilter("");
}

// 11) 虚拟化：大数据量不丢行、窗口恒定（Bug1 治本验证）
{
  const N = 2000;
  const items = [];
  for (let i = 0; i < N; i++) items.push(mkItem("line-" + i));
  lv.append({ epoch_anchor_ms: 0, items });
  await lvDrawn();
  check("虚拟化: 2000 行全部保留(不丢行)", lv.lineCount === N + 4);
  const rendered = lvRows().length;
  // 视口在顶部 → 挂第 0~2 页（视口页 + 2 页预渲染），且每页一行不缺
  check(`虚拟化: DOM 只有视口附近 3 整页(${rendered} 行)`, rendered === 1500 && lvRows()[499].dataset.raw === "line-495");
  // 每页行数 setter 生效（50 下限保护）
  lv.setRowsPerPage(200);
  check("虚拟化: rowsPerPage setter 生效", lv.getRowsPerPage() === 200);
  lv.setRowsPerPage(500);
}

console.log(`\n结果: ${pass} 过, ${fail} 挂`);
process.exit(fail ? 1 : 0);
