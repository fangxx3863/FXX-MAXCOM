// 回归：顶栏连接表单的取值（src/connform.ts）与写通道保序（src/callqueue.ts）。
//
//  - 部分A（纯函数）：RTT 地址、端口、默认端口规则、调用队列。
//    此前 RTT 地址走 `Number(raw) || 0`："20000000" 被当成十进制，填错则变成地址 0 照样去连。
//  - 部分B（真实表单）：jsdom 里 eval 构建产物，切换连接类型 / 点连接，断言端口框与提示。
//    只测纯函数会漏掉「规则没接到输入框上」这类断链。
import { DIST, OLD } from "./ui.mjs";
import { readFileSync, readdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { JSDOM, VirtualConsole } from "jsdom";

let pass = 0;
let fail = 0;
const eq = (name, got, want) => {
  if (JSON.stringify(got) === JSON.stringify(want)) pass++;
  else {
    fail++;
    console.error(`✗ ${name}\n    got:  ${JSON.stringify(got)}\n    want: ${JSON.stringify(want)}`);
  }
};

// ───────────────────────── 部分A：纯函数 ─────────────────────────
async function load(entry) {
  const out = join(tmpdir(), `${entry}-test-${process.pid}.mjs`);
  const { buildSync } = await import("esbuild");
  buildSync({ entryPoints: [`src/${entry}.ts`], bundle: true, format: "esm", platform: "node", outfile: out, logLevel: "silent" });
  return import(`file://${out}`);
}

async function partA() {
  const M = await load("connform");
  const bad = { ok: false };
  const ok = (value) => ({ ok: true, value });
  for (const [raw, want] of [
    ["", ok(null)],
    ["   ", ok(null)],
    ["0x20000000", ok(0x20000000)],
    ["20000000", ok(0x20000000)], // 核心缺陷：裸写也是十六进制
    [" 0X2000abCD ", ok(0x2000abcd)],
    ["2000_0400", ok(0x20000400)],
    ["0x8000001000", ok(0x8000001000)], // 64 位目标
    ["FF", ok(255)],
    ["0", ok(0)],
    ["536870912", bad], // 旧版本写回的十进制 0x20000000
    ["0x", bad],
    ["0x2000000g", bad],
    ["20 00", bad],
    ["_20", bad],
    ["-1", bad],
    ["1.5", bad],
    ["0xFFFFFFFFFFFFFFFF", bad], // 超出可精确表示的范围，不能悄悄取整
    ["地址", bad],
  ])
    eq(`RTT 地址 ${JSON.stringify(raw)}`, M.parseHexAddress(raw), want);
  for (const a of [0, 0x20000000, 0x8000001000]) eq(`地址往返 ${a}`, M.parseHexAddress(M.formatRttAddress(a)), ok(a));
  eq("空地址展示", M.formatRttAddress(null), "");

  // 设备键：复合设备的各部分要分得开，旧快照里的键仍能对上
  const part = (interface_number, usage_page, usage) => ({ vid: 0x1a2b, pid: 0x3c, serial: "a|1:b", interface_number, usage_page, usage });
  const devs = [part(0, 1, 6), part(1, 0xff00, 1), part(1, 0xff00, 2), { ...part(-1, 1, 2), serial: "" }];
  const keys = devs.map(M.hidDeviceKey);
  eq("HID 键互不相同", new Set(keys).size, devs.length);
  for (const [i, d] of devs.entries()) {
    const { vid, pid, usage_page, usage, serial } = d;
    eq(`HID 键往返 ${i}`, M.hidConfig(keys[i], 3, true), {
      type: "hid", vid, pid, serial: serial || null, interface: d.interface_number, usage_page, usage, report_id: 3, strip_report_id: true,
    });
  }
  eq("旧 HID 键：第一个相符的", M.matchDeviceKey("1a2b:003c:a|1:b", keys), keys[0]);
  eq("旧 HID 键：无序列号", M.matchDeviceKey("1a2b:003c", [keys[3]]), keys[3]);
  eq("旧 HID 键直接连接：不限接口", M.parseDeviceKey("1a2b:003c:S1"), { vid: 0x1a2b, pid: 0x3c, serial: "S1", interface: null, usage_page: null, usage: null });
  const usb = ["1209:0001:A", "1209:0001:B"];
  eq("USB 键：旧键取第一个，新键取原设备", ["1209:0001", usb[1]].map((k) => M.matchDeviceKey(k, usb)), usb);
  eq("设备不在：键原样保留", M.matchDeviceKey("1209:0001:C", usb), "1209:0001:C");

  eq("默认端口", ["telnet", "ssh", "tcp_client", "udp_client", "serial"].map(M.defaultPort), [23, 22, 8888, 8888, 8888]);
  for (const [raw, kind, want] of [
    ["", "telnet", ok(23)],
    ["", "tcp_client", ok(8888)],
    [" 502 ", "tcp_client", ok(502)],
    ["65535", "udp_client", ok(65535)],
    ["0", "ssh", bad],
    ["65536", "tcp_client", bad],
    ["1e3", "tcp_client", bad],
    ["-5", "tcp_client", bad],
  ])
    eq(`端口 ${JSON.stringify(raw)} (${kind})`, M.parsePort(raw, kind), want);

  eq("默认值随类型切换", M.portAfterKindSwitch("8888", false, "telnet"), "23");
  eq("用户值不改", M.portAfterKindSwitch("8888", true, "telnet"), "8888");
  eq("空白总是补默认", M.portAfterKindSwitch(" ", true, "ssh"), "22");
  eq("旧快照：默认值不算用户填的", M.isUserPort("8888", "tcp_client", undefined), false);
  eq("旧快照：非默认值算用户填的", M.isUserPort("8888", "telnet", undefined), true);
  eq("新快照以标记为准", [M.isUserPort("8888", "tcp_client", "1"), M.isUserPort("23", "tcp_client", "")], [true, false]);

  // 队列：前一个没结束，后一个不得开始；失败不影响后续，且各自拿到自己的结果
  const { createCallQueue } = await load("callqueue");
  const q = createCallQueue(() => "dropped");
  let log = [];
  const job = (n, ms, err) =>
    q
      .run(async () => {
        log.push(`+${n}`);
        await new Promise((r) => setTimeout(r, ms));
        log.push(`-${n}`);
        if (err) throw err;
        return n;
      })
      .catch((e) => `err:${e}`);
  eq("各自拿到结果", await Promise.all([job(1, 20), job(2, 1, "x"), job(3, 0)]), [1, "err:x", 3]);
  eq("严格串行", log, ["+1", "-1", "+2", "-2", "+3", "-3"]);

  // 连接边界：卡住的旧发送不挡新连接，旧的排队数据不会发进新连接，新队列照样保序
  log = [];
  const old = [job("旧", 40), job("旧排队", 0)];
  await new Promise((r) => setTimeout(r, 5));
  q.reset();
  const fresh = [job("新1", 5), job("新2", 0)];
  eq("新队列", await Promise.all(fresh), ["新1", "新2"]);
  eq("旧队列", await Promise.all(old), ["旧", "err:dropped"]);
  eq("换队列后的顺序", log, ["+旧", "+新1", "-新1", "+新2", "-新2", "-旧"]);

  // 关闭会话：排队中的与之后的调用都不得发出
  log = [];
  const last = [job("在途", 10), job("排队", 0)];
  await new Promise((r) => setTimeout(r, 2));
  q.close();
  eq("关闭后", await Promise.all([...last, job("迟到", 0)]), ["在途", "err:dropped", "err:dropped"]);
  eq("关闭后不再发出", log, ["+在途", "-在途"]);
}

// ───────────────────────── 部分B：真实表单 ─────────────────────────
const readHtml = () => readFileSync(`${DIST}/index.html`, "utf8").replace(/<script[^>]*><\/script>/g, "");
const readBundle = () => {
  const asset = readdirSync(`${DIST}/assets`).find((f) => f.startsWith("index-") && f.endsWith(".js"));
  return readFileSync(`${DIST}/assets/${asset}`, "utf8")
    .replaceAll("import.meta", "({ url: 'http://localhost/', env: {} })")
    .replace(/export\s*\{[^}]*\}\s*;?/g, "");
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const KINDS = ["serial", "tcp_client", "udp_client", "ssh", "telnet", "rtt", "winusb", "hid"];

/** `tabs`：预置的标签页存档（验证重启后恢复） */
function boot(tabs) {
  const errors = [];
  const vc = new VirtualConsole();
  vc.on("jsdomError", (e) => errors.push(e.detail?.stack || e.message));
  const dom = new JSDOM(readHtml(), {
    url: "http://localhost:1420/",
    runScripts: "outside-only",
    pretendToBeVisual: true,
    virtualConsole: vc,
  });
  const w = dom.window;
  w.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  w.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} });
  const noop = () => {};
  w.HTMLCanvasElement.prototype.getContext = () =>
    new Proxy({}, { get: (_, k) => (k === "canvas" ? { width: 300, height: 150 } : noop) });
  const alerts = [];
  w.alert = (m) => alerts.push(String(m));
  // 新界面不弹框，写在左栏连接参数下面
  const said = () => !OLD && w.document.querySelector(".session-ui:not(.hidden-session) #send-hint").textContent;
  if (tabs) w.localStorage.setItem("maxcom.tabs.v2", tabs);
  w.eval(readBundle());
  const q = (sel) => w.document.querySelector(".session-ui:not(.hidden-session)").querySelector(sel);
  const click = (el) => el.dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  return {
    w,
    q,
    alerts,
    errors,
    port: () => q("#tcp-port").value,
    label: () => q("#conn-label").textContent,
    busy: () => q("#connect-btn").classList.contains("busy"),
    connect: async () => {
      const before = said();
      click(q("#connect-btn"));
      await sleep(30);
      if (said() && said() !== before) alerts.push(said());
    },
    /** 点真实下拉选择连接类型（顶栏第一个下拉） */
    pick(kind) {
      const dd = q(OLD ? "#topbar .dd" : ".f-kind .dd");
      click(dd.querySelector(".dd-face"));
      click(w.document.querySelectorAll(".dd-popup:not(.hidden) .dd-item")[KINDS.indexOf(kind)]);
    },
    type(sel, v) {
      q(sel).value = v;
      q(sel).dispatchEvent(new w.Event("input", { bubbles: true }));
    },
    /** 等值级轮询落盘后取出存档 */
    async saved() {
      await sleep(1300);
      return w.localStorage.getItem("maxcom.tabs.v2");
    },
  };
}

async function partB() {
  const a = boot();
  const walk = (app) => ["telnet", "ssh", "tcp_client", "udp_client"].map((k) => (app.pick(k), app.port()));
  eq("未改过端口：随类型给默认值", walk(a), ["23", "22", "8888", "8888"]);
  a.pick("telnet");
  a.pick("serial"); // 绕道无端口的类型也不该留下旧默认值
  a.pick("tcp_client");
  eq("经串口绕回 TCP", a.port(), "8888");

  // 默认值恢复后仍是默认值（不能因为存过盘就被当成用户填的）
  a.pick("telnet");
  const b = boot(await a.saved());
  eq("恢复：默认端口", b.port(), "23");
  eq("恢复：默认端口仍随类型切换", walk(b), ["23", "22", "8888", "8888"]);

  // 用户填的值：切换与恢复都不动，哪怕它恰好等于某个默认值
  b.pick("tcp_client");
  b.type("#tcp-port", "8888");
  eq("用户填 8888 → 切换不改", walk(b), ["8888", "8888", "8888", "8888"]);
  const c = boot(await b.saved());
  eq("恢复的用户端口 → 切换不改", walk(c), ["8888", "8888", "8888", "8888"]);
  c.type("#tcp-port", "");
  c.pick("telnet");
  eq("清空后交还默认值", c.port(), "23");

  c.type("#tcp-port", "70000");
  await c.connect();
  eq("端口越界：提示且不连接", [c.alerts.length, c.alerts[0]?.includes("70000"), c.busy()], [1, true, false]);
  c.type("#tcp-port", "2323");
  await c.connect();
  eq("端口有效：开始连接", [c.alerts.length, c.busy()], [1, true]);
  await sleep(450);
  eq("实际使用填写的端口", /Telnet .*:2323/.test(c.label()), true);

  const d = boot();
  d.pick("rtt");
  d.type("#rtt-addr", "0x2000zz");
  await d.connect();
  eq("RTT 地址无效：提示且不连接", [d.alerts.length, d.alerts[0]?.includes("0x2000zz"), d.busy()], [1, true, false]);
  d.type("#rtt-addr", "20000000");
  await d.connect();
  eq("RTT 裸十六进制地址：开始连接", [d.alerts.length, d.busy()], [1, true]);

  // 数字框里读不出的内容（value 为空）不能当成「留空 = 默认端口」去连
  const e = boot();
  e.pick("tcp_client");
  Object.defineProperty(e.q("#tcp-port"), "validity", { value: { badInput: true }, configurable: true });
  e.type("#tcp-port", "");
  await e.connect();
  eq("端口读不出：提示且不连接", [e.alerts.length, e.busy()], [1, false]);

  // 默认勾选的两项：取消勾选要能恢复
  e.pick("hid");
  e.q("#hid-strip").checked = false;
  e.q("#auto-reconnect").checked = false;
  const f = boot(await e.saved());
  eq("取消勾选能恢复", [f.q("#hid-strip").checked, f.q("#auto-reconnect").checked], [false, false]);

  // 波特率框：只是点进去再离开不该重连；选新值只重连一次
  const g = boot();
  await g.connect();
  await sleep(450);
  const baud = [...g.w.document.querySelectorAll(".session-ui:not(.hidden-session) .dd input")].find((x) => x.value === "115200");
  const ev = (el, type, C = "Event") => el.dispatchEvent(new g.w[C](type, { bubbles: true, cancelable: true }));
  let drops = 0;
  new g.w.MutationObserver(() => g.busy() && drops++).observe(g.q("#connect-btn"), { attributes: true, attributeFilter: ["class"] });
  ev(baud, "focus");
  ev(baud, "blur");
  await sleep(30);
  eq("波特率没变：不重连", drops, 0);
  ev(baud, "focus");
  const item = [...g.w.document.querySelectorAll(".dd-popup:not(.hidden) .dd-item")].find((x) => x.textContent === "9600");
  eq("点选项不让输入框失焦", ev(item, "mousedown", "MouseEvent"), false);
  ev(item, "click", "MouseEvent");
  ev(baud, "blur");
  if (!OLD) {
    await sleep(300);
    eq("新界面：改了先不重连，给出「重连 / 还原」", [drops, ["#d-reconn", "#d-undo"].map((x) => g.q(x).classList.contains("hidden"))], [0, [false, false]]);
    ev(g.q("#d-reconn"), "click", "MouseEvent");
  }
  for (let i = 0; i < 300 && !/9600/.test(g.label()); i++) await sleep(20); // 等到为止：机器忙时固定等待不够
  eq("改波特率：按新值重连", [baud.value, /9600/.test(g.label())], ["9600", true]);

  eq("无脚本错误", [a, b, c, d, e, f, g].flatMap((x) => x.errors), []);
}

await partA();
await partB();
console.log(`connform-test: ${pass} passed, ${fail} failed`);
process.exit(fail > 0 ? 1 : 0);
