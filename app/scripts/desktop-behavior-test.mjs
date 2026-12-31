// 回归：主窗口在桌面环境下的行为。把 Tauri 的 invoke / 事件换成桩，因此引擎拒绝、事件到达
// 的先后、弹出窗口的关闭都能精确控制，不依赖时钟快慢与真实设备。
// 覆盖：直通回车、非收发页的提示、绘图页焦点、多字符串发送、标签改名与拖拽、远端终端尺寸、
// 剪贴板读写失败、数字框范围、规则正则检查、捕获 / 保存失败、英文界面的引擎错误。
import { readFileSync } from "node:fs";
import { buildSync } from "esbuild";
import { JSDOM, VirtualConsole } from "jsdom";

let pass = 0, fail = 0;
const check = (name, cond, info) => {
  console.log((cond ? "✓ " : "✗ ") + name + (cond ? "" : `  ${JSON.stringify(info)}`));
  cond ? pass++ : fail++;
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const until = async (f, ms = 3000) => {
  for (const end = Date.now() + ms; Date.now() < end; await sleep(10)) if (await f()) return true;
  return !!(await f());
};

// 直接打成单个 IIFE：桌面分支会动态 import @tauri-apps 的窗口 / 对话框模块，jsdom 里没法按分块加载
const html = readFileSync("index.html", "utf8").replace(/<script[^>]*><\/script>/g, "");
const bundle = buildSync({
  entryPoints: ["src/main.ts"], bundle: true, format: "iife", write: false, logLevel: "error",
  define: { "import.meta.env.DEV": "false" },
  loader: Object.fromEntries([".svg", ".png", ".jpg", ".woff", ".woff2", ".ttf"].map((x) => [x, "dataurl"]).concat([[".css", "empty"]])),
}).outputFiles[0].text;

function boot(storage = {}) {
  const errors = [];
  const vc = new VirtualConsole();
  vc.on("jsdomError", (e) => errors.push(e.detail?.stack || e.message));
  const dom = new JSDOM(html, { url: "http://localhost:1420/", runScripts: "outside-only", pretendToBeVisual: true, virtualConsole: vc });
  const w = dom.window;
  for (const [k, v] of Object.entries(storage)) w.localStorage.setItem(k, v);
  w.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  w.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} });
  w.HTMLCanvasElement.prototype.getContext = () => new Proxy({}, { get: (_, k) => (k === "canvas" ? { width: 300, height: 150 } : () => {}) });

  // ── Tauri 桩 ──
  const calls = []; // [命令, 参数]
  const windows = ["main"];
  const cbs = new Map();
  const listeners = []; // { event, label, id }
  let cbId = 0;
  // 主动查询与事件看到的是同一份状态，按标签隔离。
  const states = new Map();
  const on = {
    list_ports: () => [{ device: "/dev/ttyS0", description: "" }],
    list_probes: () => [], list_chips: () => [], list_usb_devices: () => [], list_hid_devices: () => [],
    conn_state: ({ session }) => states.get(session) ?? { connected: false, label: "" },
    capture_state: () => [false, 0, 0],
    check_patterns: ({ patterns }) => patterns.map((p) => !p.includes("(?=") && !/\($/.test(p)),
    get_stats: () => ({ rx_bytes: 0, tx_bytes: 0, rx_rate_kbs: 0, tx_rate_kbs: 0 }),
    mcp_status: () => { throw "无此命令"; },
    "plugin:event|listen": ({ event, target, handler }) => (listeners.push({ event, label: target?.label, id: handler }), handler),
    "plugin:webview|create_webview_window": ({ options }) => void windows.push(options.label),
    "plugin:window|get_all_windows": () => [...windows],
  };
  w.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback: (fn) => (cbs.set(++cbId, fn), cbId),
    unregisterCallback: () => {},
    invoke: async (cmd, args = {}) => {
      calls.push([cmd, args]);
      return on[cmd]?.(args) ?? null;
    },
  };
  w.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
  const emit = (event, payload, label) => {
    for (const l of [...listeners]) if (l.event === event && (!label || l.label === label)) cbs.get(l.id)?.({ event, payload });
  };
  try { w.eval(bundle); } catch (e) { errors.push(e.stack || String(e)); }

  // 每个标签页各有一份同 id 的 DOM，jsdom 对「#id 后代」会找错份：逐级往下查
  const $ = (sel) => sel.split(/ (?![^[]*\])/).reduce((el, part) => el?.querySelector(part), w.document.querySelector(".session-ui:not(.hidden-session)"));
  const fire = (el, type, Ctor = "Event", init = {}) => el.dispatchEvent(new w[Ctor](type, { bubbles: true, cancelable: true, ...init }));
  return {
    w, errors, calls, on, emit, windows, listeners, $, fire,
    tabs: () => [...w.document.querySelectorAll(".tab")],
    sid: () => w.document.querySelector(".tab.active").dataset.sessionId,
    page: (id) => $(`#sidebar button[data-page="${id}"]`).click(),
    /** 真实鼠标点击（detail = 1），并像浏览器那样先把焦点给按钮 */
    point: (el) => { el.focus(); fire(el, "click", "MouseEvent", { detail: 1 }); },
    set: (sel, v) => { const el = $(sel); el.value = v; fire(el, "change"); return el; },
    state: (s, session) => {
      const state = { connected: false, label: "", error: null, ...s };
      states.set(session, state);
      emit("conn://state", { session, state });
    },
    sent: () => calls.filter(([c]) => c === "send").map(([, a]) => a.payload),
    menu: (text) => [...w.document.querySelectorAll(".ctx-menu .ctx-item")].find((i) => i.textContent.includes(text)),
  };
}
const ZH = { "maxcom.lang": "zh" };

const a = boot(ZH);
await sleep(50);
check("初始化完成", a.w.__MAXCOM_READY__ === true, a.errors);
const up = (extra = {}) => a.state({ connected: true, phase: "connected", label: "TCP 127.0.0.1:1", kind: "tcp_client", ...extra }, a.sid());
const hint = () => a.$("#send-hint").textContent;
const bar = () => a.$("#sb-state").textContent;

// ── 直通：换行选「无换行」时回车仍发 \r\n ──
up();
a.$("#direct-input").checked = true;
a.fire(a.$("#log-view"), "keydown", "KeyboardEvent", { key: "Enter" });
await sleep(20);
check("直通回车发出 CR LF 而不是文字 none", a.sent().at(-1)?.text === "\r\n", a.sent());
a.$("#direct-input").checked = false;

// ── 提示：不在收发页时显示在状态栏 ──
a.on.send = () => { throw "未连接"; };
const sendNow = () => { a.$("#send-input").value = "x"; a.$("#send-btn").click(); return sleep(20); };
await sendNow();
check("收发页：提示在发送区，状态栏仍是连接状态", hint().includes("未连接") && bar().startsWith("已连接"), [hint(), bar()]);
a.page("plot");
check("切到其他页面时未收起的提示跟到状态栏", bar().startsWith("发送失败"), bar());
up();
check("提示期间的状态事件不会立刻盖掉它", bar().startsWith("发送失败"), bar());
a.state({ connected: false, error: "对端已关闭连接" }, a.sid());
await until(() => !bar().startsWith("发送失败"), 5000);
check("提示收起后显示此刻的连接状态", bar() === "错误: 对端已关闭连接", bar());

// ── 绘图页：鼠标点过页外按钮后焦点不留在按钮上 ──
up();
const dirBtn = a.$("#connect-btn");
a.point(dirBtn);
check("绘图页点「连接」后焦点离开按钮", a.w.document.activeElement !== dirBtn);
dirBtn.focus();
a.fire(dirBtn, "click", "MouseEvent", { detail: 0 });
check("键盘触发的按钮保留焦点", a.w.document.activeElement === dirBtn);
a.page("logview");
a.point(a.$("#send-btn"));
check("其他页面不受影响", a.w.document.activeElement === a.$("#send-btn"));

// ── 多字符串：单发失败有提示；循环断线后自动恢复、错误只报一次、不会跑两条、关标签即停 ──
a.w.document.activeElement.blur();
const errs = [];
a.w.addEventListener("unhandledrejection", (e) => errs.push(String(e.reason)));
process.on("unhandledRejection", (e) => errs.push(String(e)));
a.$("#ms-clear").click();
for (let i = 0; i < 2; i++) a.$("#ms-add").click();
const rows = (cls) => [...a.$("#ms-rows").querySelectorAll(cls)];
rows(".ms-content").forEach((el, i) => { el.value = `row${i}`; a.fire(el, "change"); });
rows(".ms-delay").forEach((el) => { el.value = "1"; a.fire(el, "change"); });
check("行延时低于下限时收回到 10 并写回", rows(".ms-delay").every((el) => el.value === "10"));
a.$("#send-hint").textContent = "";
[...a.$("#ms-rows .ms-row").querySelectorAll("button")].find((b) => b.textContent === "发送").click();
await sleep(20);
check("单条发送失败有提示", hint() === "发送失败: 未连接", hint());
const loop = a.$("#ms-loop");
const toggle = (on) => { loop.checked = on; a.fire(loop, "change"); };
a.$("#send-hint").textContent = "";
let hints = 0;
new a.w.MutationObserver((l) => (hints += l.length)).observe(a.$("#send-hint"), { childList: true });
toggle(true);
await sleep(400);
check("循环断线期间每行只提示一次", hints === 2, hints);
a.on.send = () => 1;
let n = a.sent().length;
check("恢复后循环自己接着发", await until(() => a.sent().length > n + 3));
toggle(false); toggle(true); toggle(false); toggle(true);
await sleep(30); // 每次勾选都会立刻发第一行，从稳定后算起
n = a.sent().length;
await sleep(300);
const order = a.sent().slice(n).map((p) => p.text);
check("反复勾选也只有一条循环（两行严格交替）", order.length > 3 && order.every((t, i) => !i || t !== order[i - 1]), order);

// ── 标签：改名期间的状态事件不打断输入；清空名字也落盘；序号连续 ──
const store = () => JSON.parse(a.w.localStorage.getItem("maxcom.tabs") ?? a.w.localStorage.getItem(Object.keys(a.w.localStorage).find((k) => /tabs/.test(k))));
const first = a.sid();
a.w.document.getElementById("tab-new").click();
await sleep(30);
check("新标签的序号接着上一个", a.tabs()[1].textContent.includes("2"), a.tabs().map((t) => t.textContent));
const dbl = (i) => { a.fire(a.tabs()[i].querySelector(".tab-label"), "dblclick", "MouseEvent"); return sleep(20); };
await dbl(0);
let input = a.tabs()[0].querySelector("input");
input.value = "电";
a.state({ connected: false, phase: "reconnecting", attempt: 2 }, a.sid());
a.state({ connected: true, label: "TCP 127.0.0.1:2" }, first);
check("改名途中来状态事件：输入框、内容、焦点都在", a.tabs()[0].querySelector("input") === input && input.value === "电" && a.w.document.activeElement === input);
check("同时其他标签的指示灯照常更新", /connecting|busy|pulse|reconn/.test(a.tabs()[1].querySelector(".tab-dot").className), a.tabs()[1].querySelector(".tab-dot").className);
input.value = "电机";
input.blur();
check("改名生效并保存", a.tabs()[0].textContent.includes("电机") && store().tabs[0].name === "电机");
await dbl(0);
input = a.tabs()[0].querySelector("input");
input.value = "";
input.blur();
check("清空名字恢复自动标题并保存", !a.tabs()[0].textContent.includes("电机") && store().tabs[0].name === null, store().tabs[0].name);

// 拖拽结束后浏览器没派发 click 时，拦截器不能吃掉下一次点击
const t0 = a.tabs()[0];
const ptr = (el, type, x) => el.dispatchEvent(Object.assign(new a.w.MouseEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: 5, button: 0 }), {}));
ptr(t0, "pointerdown", 10);
ptr(a.w, "pointermove", 60);
ptr(a.w, "pointerup", 60);
await sleep(80);
a.fire(a.tabs().find((t) => t.dataset.sessionId === first), "click", "MouseEvent", { detail: 1 });
check("拖拽后的第一次点击有效", a.sid() === first, a.sid());

// 关闭正在循环发送的标签
n = a.sent().length;
check("（循环仍在跑）", await until(() => a.sent().length > n));
a.fire(a.tabs().find((t) => t.dataset.sessionId === first).querySelector(".tab-close"), "click", "MouseEvent");
await sleep(60);
n = a.sent().length;
await sleep(200);
check("关闭标签后循环停止", a.sent().length === n);
check("没有未处理的异步错误", errs.length === 0, errs);

// ── 标签上限：复制标签页同样要说明 ──
while (a.tabs().length < 12) a.w.document.getElementById("tab-new").click();
await sleep(50);
a.$("#send-hint").textContent = "";
a.fire(a.tabs()[0], "contextmenu", "MouseEvent");
a.menu("复制标签页").click();
check("到上限时复制标签页有提示", a.tabs().length === 12 && hint() === "最多 12 个标签页", [a.tabs().length, hint()]);

// ── 远端终端尺寸：弹出小窗关闭后还给主窗口 ──
const ssh = (label = "u@h:22") => a.state({ connected: true, phase: "connected", label, kind: "ssh" }, a.sid());
ssh();
a.page("terminal");
await sleep(30);
const sizes = () => a.calls.filter(([c, x]) => c === "resize_pty" && x.session === a.sid()).length;
const openPopup = async () => {
  a.fire(a.$(".term-host"), "contextmenu", "MouseEvent");
  a.menu("弹出").click();
  await until(() => a.windows.length > 1);
  await sleep(20);
  return a.windows.at(-1);
};
let label = await openPopup();
check("弹出终端小窗", label.startsWith(`popup-${a.sid()}-terminal-`), label);
n = sizes();
const focusTerm = async () => { a.fire(a.$(".xterm-helper-textarea"), "focusin", "FocusEvent"); await sleep(30); };
await focusTerm();
check("小窗开着时主终端得到焦点不抢尺寸", sizes() === n);
a.windows.pop();
a.emit("tauri://destroyed", null, label);
check("小窗关闭后主窗口重发自己的尺寸", await until(() => sizes() === n + 1), sizes() - n);
await focusTerm();
check("没有小窗时聚焦主终端会再核对一次", sizes() === n + 2, sizes() - n);
a.on["plugin:webview|create_webview_window"] = () => { throw "no window"; };
a.fire(a.$(".term-host"), "contextmenu", "MouseEvent");
a.menu("弹出").click();
check("弹不出窗口时说明原因", await until(() => bar().includes("弹出窗口失败")), bar());

// ── 剪贴板 ──
let clip = "abc";
Object.defineProperty(a.w.navigator, "clipboard", {
  configurable: true,
  value: { readText: async () => { if (clip === null) throw new Error("denied"); return clip; }, writeText: async (s) => { if (clip === null) throw new Error("denied"); clip = s; } },
});
clip = null;
a.fire(a.$(".term-host"), "contextmenu", "MouseEvent");
a.menu("粘贴").click();
check("终端：读不到剪贴板时提示快捷键", await until(() => bar().includes("Ctrl+Shift+V")), bar());
a.page("logview");
const box = a.$("#send-input");
const paste = async () => { a.fire(box, "contextmenu", "MouseEvent"); a.menu("粘贴").click(); await sleep(20); };
await paste();
check("输入框：读不到剪贴板时提示快捷键", hint().includes("Ctrl+V"), hint());
a.page("tools");
a.$("#page-tools").querySelector('[data-tool="checksum"]').click();
await sleep(20);
const ck = a.$("#page-tools").querySelector("#ck-copy");
const ckInput = a.$("#page-tools").querySelector("#ck-input");
ckInput.value = "31 32";
a.fire(ckInput, "input");
ck.click();
check("校验计算器：写不进剪贴板时按钮上说明", await until(() => ck.textContent === "复制失败"), ck.textContent);
a.page("logview");
clip = "XY";
box.value = "ab";
box.setSelectionRange(1, 1);
await paste();
check("输入框：粘贴到光标处", box.value === "aXYb", box.value);
const num = a.$("#timer-ms");
let cmd = null;
a.w.document.execCommand = (...x) => (cmd = x, true);
a.fire(num, "contextmenu", "MouseEvent");
clip = "250";
a.menu("粘贴").click();
await sleep(20);
check("数字框：没有选区接口，改走编辑命令而不是抛错", cmd?.[0] === "insertText" && cmd[2] === "250", cmd);

// ── 数字框：越界值收回并写回 ──
a.on.set_log_options = () => null;
for (const [sel, v, want] of [["#idle-timeout", "2000", "2000"], ["#idle-timeout", "99999", "60000"], ["#idle-timeout", "0", "1"], ["#timer-ms", "3", "10"], ["#set-log-size", "99", "28"], ["#set-log-size", "5", "9"], ["#set-log-size", "13.5", "13.5"], ["#set-term-size", "99", "32"], ["#set-log-page-rows", "1", "50"], ["#plot-channels", "99", "32"]])
  check(`${sel} 填 ${v} → ${want}`, a.set(sel, v).value === want, a.$(sel).value);
check("越界字号不落库", JSON.parse(a.w.localStorage.getItem("maxcom.settings")).termSize === 32);

// ── 规则：引擎编译不过的表达式要标出来 ──
a.$("#flt-add").click();
a.$("#color-add").click();
const flt = a.$("#flt-rows .ms-content");
const type = async (el, v) => { el.value = v; a.fire(el, "change"); await sleep(20); };
await type(flt, "a(?=b)");
check("JS 能用而引擎不支持的正则标红", flt.classList.contains("bad") && flt.title !== "");
check("未填的染色规则不标", !a.$("#color-rows .ms-content").classList.contains("bad"));
await type(flt, "ab");
check("改对后取消标记", !flt.classList.contains("bad") && flt.title === "");

// ── 捕获 / 保存失败 ──
up();
const click = async (sel) => { a.$("#send-hint").textContent = ""; a.$(sel).click(); await sleep(60); };
a.on["start_capture"] = () => { throw "创建捕获临时文件失败: No space"; };
await click("#capture-bin-btn");
check("引擎没能开始捕获：有提示，按钮不进入录制态", hint().startsWith("二进制捕获出错：创建捕获") && !a.$("#capture-bin-btn").classList.contains("recording"), hint());
const logBtn = a.$("#capture-log-btn"), binBtn = a.$("#capture-bin-btn");
const recording = (b) => b.classList.contains("recording");
const called = (cmd) => a.calls.filter(([c]) => c === cmd).map(([, x]) => x);
let lines = 0;
a.on.log_capture_state = () => [recording(logBtn), lines, 0];
a.on.capture_state = () => [recording(binBtn), 2048, 0];
a.on.start_capture = () => null;
a.on.save_log_capture = () => { throw "写入失败: Permission denied"; };
a.on["plugin:dialog|save"] = () => "/proc/x.log";
await click("#capture-log-btn");
check("日志捕获由引擎进行", recording(logBtn) && called("start_log_capture").length === 1 && called("start_log_capture")[0].hex === false, called("start_log_capture"));
a.$("#hex-display").click();
a.$("#hex-display").click();
check("捕获内容跟随 HEX 显示", JSON.stringify(called("set_log_capture_hex").map((x) => x.hex)) === "[true,false]", called("set_log_capture_hex"));
lines = 7;
check("按钮上的行数", await until(() => logBtn.textContent.includes("7")), logBtn.textContent);
await click("#capture-log-btn");
check("日志写盘失败：有提示且捕获保留，可换位置重存", hint() === "保存失败: 写入失败: Permission denied" && recording(logBtn), hint());

// 保存对话框里点了取消：两种捕获都继续，不丢数据
await click("#capture-bin-btn");
a.on["plugin:dialog|save"] = () => null;
for (const [sel, btn] of [["#capture-log-btn", logBtn], ["#capture-bin-btn", binBtn]]) {
  await click(sel);
  check(`${sel} 取消保存：捕获继续并说明怎么放弃`, recording(btn) && hint().includes("仍在继续") && hint().includes("右键"), hint());
}
check("取消保存没有丢弃数据", !called("cancel_capture").length && !called("cancel_log_capture").length);
let discard = false;
a.on["plugin:dialog|message"] = a.on["plugin:dialog|confirm"] = a.on["plugin:dialog|ask"] = () => discard;
const tabCount = a.tabs().length;
a.fire(a.w.document.querySelector(".tab.active"), "auxclick", "MouseEvent", { button: 1 });
await sleep(60);
check("捕获中关标签页要先确认", a.tabs().length === tabCount && a.calls.some(([c]) => c.startsWith("plugin:dialog|") && !c.endsWith("save")), a.calls.slice(-3));

// 放弃要明确选择：右键菜单
const discardBy = async (btn, item) => {
  a.fire(btn.querySelector(".btn-label"), "contextmenu", "MouseEvent");
  const found = a.menu(item);
  found?.click();
  await sleep(60);
  return !!found;
};
check("右键放弃二进制捕获", (await discardBy(binBtn, "放弃二进制捕获")) && !recording(binBtn) && called("cancel_capture").length === 1, hint());
check("右键放弃日志捕获", (await discardBy(logBtn, "放弃日志捕获")) && !recording(logBtn) && called("cancel_log_capture").length === 1, hint());
check("没在捕获时没有放弃这一项", !(await discardBy(logBtn, "放弃")));
a.fire(a.w.document, "pointerdown");

let choose;
a.on["plugin:dialog|save"] = () => new Promise((r) => (choose = r));
a.on.save_log_capture = () => 5;
await click("#capture-log-btn");
await click("#capture-log-btn");
await click("#capture-log-btn"); // 对话框还开着
choose("/proc/x.log");
await sleep(60);
check("重存成功后结束捕获", hint().includes("/proc/x.log") && !recording(logBtn) && called("save_log_capture").length === 2, hint());

// ── 收到的数据：处理完才确认；跳过的行要注明 ──
{
  const acks = (kind) => called("ack_events").filter((x) => x.kind === kind).length;
  const items = (...ts) => ts.map((ts_ms) => ({ ts_ms, text: `row ${ts_ms}`, segments: [{ text: `row ${ts_ms}` }], raw_hex: "" }));
  check("告诉引擎开始接收", ["raw", "entries"].every((k) => called("attach_events").some((x) => x.kind === k)), called("attach_events"));
  check("只收发给本窗口的数据", a.listeners.filter((l) => /raw|entries/.test(l.event)).every((l) => l.label === "main"), a.listeners);
  const n = acks("entries");
  a.emit("conn://entries", { session: a.sid(), skipped: 0, epoch_anchor_ms: 0, items: items(1) });
  a.emit("conn://entries", { session: a.sid(), skipped: 12345, epoch_anchor_ms: 0, items: items(2) });
  a.emit("conn://entries", { session: "已关闭", skipped: 0, epoch_anchor_ms: 0, items: items(3) });
  check("每批确认一次，会话不在了也确认", await until(() => acks("entries") === n + 3), acks("entries") - n);
  const texts = () => [...a.$("#log-view").querySelectorAll(".log-line")].slice(-3).map((e) => e.dataset.raw);
  await until(() => texts().length === 3);
  check("跳过的行数写在原位", texts()[0] === "row 1" && texts()[1].includes("12,345") && texts()[2] === "row 2", texts());
  const gap = { ts_ms: 4, text: "[SKIPPED 98765 BYTES]", segments: [], raw_hex: "", partial: false, dir: "rx", skipped: 98765 };
  a.emit("conn://entries", { session: a.sid(), skipped: 0, epoch_anchor_ms: 0, items: [{ ...items(4)[0], partial: true }, gap, ...items(5)] });
  await until(() => acks("entries") === n + 4 && texts()[2] === "row 5");
  check("引擎没能处理的字节写在原位，半行不越过缺口", texts()[0] === "row 4" && texts()[1].includes("98,765 字节"), texts());
  // IPC 解包和延后的布局开销不在 append 的计时内。即使回调很快，大批也要让出主线程。
  const beforeBurst = n + 4;
  a.emit("conn://entries", { session: a.sid(), epoch_anchor_ms: 0, items: items(...Array.from({ length: 1000 }, (_, i) => i)) });
  await Promise.resolve();
  await Promise.resolve();
  const immediate = acks("entries");
  const confirmed = await until(() => acks("entries") === beforeBurst + 1);
  check("大批预览先让出事件循环再确认", immediate === beforeBurst && confirmed, { beforeBurst, immediate, final: acks("entries") });
  const r = acks("raw");
  a.emit("conn://raw", { session: a.sid(), skipped: 0, b64: "aGk=" });
  check("终端解析完才确认", acks("raw") === r && (await until(() => acks("raw") === r + 1)), acks("raw") - r);
}
for (const e of a.errors) check("无未捕获异常", false, e);

// ── 英文界面 ──
{
  const b = boot({ "maxcom.lang": "en" });
  await sleep(50);
  b.state({ connected: true, phase: "connected", label: "串口 /dev/ttyS0 @ 115200", kind: "serial" }, b.sid());
  const shown = [b.$("#conn-label").textContent, b.$("#sb-state").textContent, b.tabs()[0].textContent];
  check("连接标签翻译", shown[0].startsWith("Serial ") && shown.every((s) => !/[\u4e00-\u9fff]/.test(s)), shown);
  b.on["capture_state"] = () => [true, 10, 0];
  b.on["plugin:dialog|save"] = ({ options }) => (b.saveName = options.defaultPath, null);
  b.$("#capture-bin-btn").click();
  await sleep(60);
  check("文件名仍取自原始标签", b.saveName?.includes("ttyS0") && !b.saveName.includes("Serial"), b.saveName);
  b.state({ connected: false, error: "未找到调试探针（请检查 USB 连接/驱动）" }, b.sid());
  check("引擎错误翻译", b.$("#conn-label").textContent === "Error: No debug probe found (check the USB cable and driver)", b.$("#conn-label").textContent);
  // 整个静态界面（含爆炸视图覆盖层）不剩中文；「中文」是语言名，本来就这样写
  const left = [];
  const walk = b.w.document.createTreeWalker(b.w.document.body, 4);
  while (walk.nextNode()) if (/[\u4e00-\u9fff]/.test(walk.currentNode.data) && !walk.currentNode.parentElement.closest("style, script")) left.push(walk.currentNode.data.trim());
  for (const el of b.w.document.querySelectorAll("[title], [placeholder]")) for (const k of ["title", "placeholder"]) if (/[\u4e00-\u9fff]/.test(el.getAttribute(k) ?? "")) left.push(`${k}=${el.getAttribute(k)}`);
  check("静态界面没有残留中文", left.every((s) => s === "中文"), [...new Set(left)]);
}

// ── 恢复的页面与后端选项一致：AI 改动选项后，界面不能反过来丢掉用户的设置 ──
{
  const first = boot(ZH);
  await sleep(50);
  const auto = first.$("#auto-reconnect");
  auto.checked = false;
  first.fire(auto, "change");
  first.w.dispatchEvent(new first.w.Event("beforeunload"));
  const key = "maxcom.tabs.v2";
  await until(() => first.w.localStorage.getItem(key)?.includes('"conn.autoreconn":""'), 4000);
  const c = boot({ ...ZH, [key]: first.w.localStorage.getItem(key) });
  await sleep(50);
  check("取消的自动重连随页面恢复", !c.$("#auto-reconnect").checked);
  check("并在启动时告诉后端", c.calls.some(([n, x]) => n === "set_auto_reconnect" && x.on === false), c.calls.map(([n]) => n));

  const row = (s, ts_ms) => c.emit("conn://entries", { session: c.sid(), epoch_anchor_ms: 0, items: [{ ts_ms, text: s, segments: [], raw_hex: "" }] });
  const stamps = () => [...c.$("#log-view").querySelectorAll(".log-ts")].map((e) => e.textContent.trim());
  const log = { idle_timeout_ms: 10, encoding: "auto", split_mode: "timeout" };
  const options = (timestamp_mode) => c.emit("conn://options", { session: c.sid(), options: { auto_reconnect: false, capturing: false, log: { ...log, timestamp_mode } } });
  row("a", 1000);
  row("b", 2000);
  await until(() => stamps().length >= 2);
  const before = stamps();
  options("relative");
  await sleep(80);
  const after = stamps();
  check("AI 改时间戳格式后，已有的行一并改", before.length >= 2 && after.length === before.length && after.every((x) => x.startsWith("+")), [before, after]);
  options("none");
  await sleep(20);
  const label = [...c.w.document.querySelectorAll(".session-ui:not(.hidden-session) .dd-label")].map((e) => e.textContent.trim());
  check("时间戳「无」原样显示", label.includes("无"), label);
  for (const e of c.errors) check("无未捕获异常", false, e);
}

// ── 关标签页 / 关程序：会丢东西的先问一次 ──
{
  const d = boot(ZH);
  await sleep(50);
  const dialogs = () => d.calls.filter(([c]) => c.startsWith("plugin:dialog|")).map(([, x]) => x.message);
  const asked = () => dialogs().length;
  const closed = () => d.calls.filter(([c]) => c === "close_session").map(([, x]) => x.session);
  const key = (k) => d.fire(d.w, "keydown", "KeyboardEvent", { key: k, ctrlKey: true });
  const item = (tab, text) => (d.fire(tab, "contextmenu", "MouseEvent"), d.menu(text).click());
  let answer = [];
  const reply = (ok) => (answer.splice(0).forEach((r) => r(ok ? "关闭" : "取消")), sleep(30));
  d.on["plugin:dialog|message"] = d.on["plugin:dialog|confirm"] = d.on["plugin:dialog|ask"] = () => new Promise((r) => answer.push(r));
  let capturing = [], transferring = [];
  d.on.capture_state = ({ session }) => [capturing.includes(session), 0, 0];
  d.on.log_capture_state = () => [false, 0, 0];
  d.on.transfer_running = ({ session }) => (session ? transferring.includes(session) : transferring.length > 0);
  for (let i = 0; i < 4; i++) key("t");
  await sleep(30);
  const ids = d.tabs().map((x) => x.dataset.sessionId);
  check("开了五个标签页", ids.length === 5, ids);

  key("w");
  await sleep(30);
  check("没有东西可丢：直接关", asked() === 0 && closed().join() === ids[4], [asked(), closed()]);

  // AI 发起、或页面重新加载之前开始的捕获：按钮上看不出来，引擎知道
  capturing = [ids[3]];
  key("w");
  key("w");
  await sleep(30);
  d.fire(d.tabs()[3], "auxclick", "MouseEvent", { button: 1 });
  await sleep(30);
  check("捕获中：问一次，框还开着时不再叠一个", asked() === 1 && closed().length === 1, [asked(), closed()]);
  await reply(false);
  check("取消则不关", d.tabs().length === 4);
  key("w");
  await sleep(30);
  await reply(true);
  check("确认后才关", closed().includes(ids[3]), closed());

  capturing = [ids[1], ids[2]];
  let before = asked();
  item(d.tabs()[0], "关闭其他标签页");
  await sleep(30);
  check("关闭其他：一起只问一次", asked() === before + 1, asked() - before);
  await reply(false);
  check("取消则一个都不关", d.tabs().length === 3);
  item(d.tabs()[1], "关闭右侧标签页");
  await sleep(30);
  await reply(true);
  check("关闭右侧", d.tabs().map((x) => x.dataset.sessionId).join() === ids.slice(0, 2).join());

  capturing = [];
  transferring = [ids[1]];
  before = asked();
  d.fire(d.tabs()[1].querySelector(".tab-close"), "click", "MouseEvent");
  await sleep(30);
  check("传输文件的标签页也要问", asked() === before + 1 && dialogs().at(-1).includes("传输文件"), dialogs());
  await reply(false);

  const gone = () => d.calls.filter(([c]) => c === "plugin:window|destroy").length;
  const quit = async () => (d.emit("tauri://close-requested", null), await sleep(50));
  before = asked();
  await quit();
  await quit();
  check("传输途中关程序：问一次，先不关", asked() === before + 1 && gone() === 0 && dialogs().at(-1).includes("固件不完整"), dialogs());
  await reply(false);
  check("取消则继续运行", gone() === 0);
  await quit();
  await reply(true);
  check("确认后退出", gone() === 1, gone());
  transferring = [];
  await quit();
  check("没有东西可丢：直接退出", gone() === 2 && asked() === before + 2);

  // 「烧录并运行」：烧完之前标签页已关，不能再去连
  d.page("flash");
  const btn = [...d.$("#page-flash").querySelectorAll("button")].find((b) => b.textContent.includes("RTT"));
  d.$("#flash-file-path").value = "/tmp/a.elf";
  let done;
  d.on.flash_firmware = () => new Promise((r) => (done = r));
  btn.click();
  await sleep(30);
  const flashing = d.sid();
  check("烧录已开始", !!done, btn?.textContent);
  key("w");
  await sleep(30);
  const n = d.calls.length;
  done?.("烧录完成");
  await sleep(100);
  const late = d.calls.slice(n).filter(([, x]) => x?.session === flashing).map(([c]) => c);
  check("烧录期间关了标签页：不再连接", !late.length, late);

  // HEX 显示期间 AI 改了选项：分包仍是强制的「超时」，关掉 HEX 后才用 AI 选的
  const log = { idle_timeout_ms: 10, encoding: "gbk", timestamp_mode: "none" };
  const options = (split_mode) => d.emit("conn://options", { session: d.sid(), options: { auto_reconnect: true, capturing: false, log: { ...log, split_mode } } });
  const last = () => d.calls.filter(([c]) => c === "set_log_options").at(-1)?.[1].o.split_mode;
  d.page("logview");
  d.$("#hex-display").click();
  options("timeout"); // 只改了编码，分包是眼下强制的值
  d.$("#hex-display").click();
  check("AI 只改编码：关掉 HEX 仍回到换行分包", last() === "line", last());
  options("timeout");
  d.$("#hex-display").click();
  options("line");
  check("HEX 期间 AI 选了换行分包：引擎仍按超时分包", last() === "timeout", last());
  d.$("#hex-display").click();
  check("关掉 HEX 后生效", last() === "line", last());
  for (const e of d.errors) check("无未捕获异常", false, e);
}

console.log(`\n${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);
