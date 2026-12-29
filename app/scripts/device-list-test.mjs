// 回归（真实浏览器 + 假后端）：刷新设备列表绝不悄悄换设备；重启后设备、接口、探针列表照原样恢复。
import { startApp, check, sleep, cur } from "./app-harness.mjs";
import { testPortNames } from "./port-name-test.mjs";

const USB = (serial, ifaces) => ({ vid: 0x1234, pid: 0x5678, manufacturer: "", product: "", serial, interfaces: ifaces.map((number) => ({ number, class: 255, subclass: 0, protocol: 0 })) });
const HID = (serial) => ({ vid: 0x1a86, pid: 0xfe01, manufacturer: "", product: "KB", serial, usage_page: 0xff00, usage: 1, interface_number: 0 });
const PROBE = (serial) => ({ selector: `0483:374b:${serial}`, identifier: "ST-Link", serial });

const app = await startApp("设备列表回归");
const page = await app.open({ tauri: { ports: ["COM3", "COM7"], usb: [USB("A", [0, 1]), USB("B", [2, 3])], hid: [HID("1"), HID("2")], probes: [PROBE("1"), PROBE("2")] } });
await sleep(100);
const dd = (n) => cur(`#topbar ${n}`);
const label = (sel) => page.textContent(`${sel} .dd-label`);
const pick = async (sel, i) => {
  await page.click(`${sel} .dd-face`);
  await page.click(`${sel} .dd-item:nth-child(${i + 1})`);
  await sleep(60);
};
const kind = async (label) => {
  await page.click(dd(".tb-type .dd-face"));
  await page.locator(".dd-popup:not(.hidden)").getByText(label, { exact: true }).click();
  await sleep(60);
};
const eng = (o) => page.evaluate((v) => Object.assign(window.__ENG, v), o);
const target = dd(".tb-target .dd:not(.hidden)");
const sent = async () => {
  await page.click(cur("#connect-btn"));
  await sleep(80);
  const c = await page.evaluate(() => window.__ENG.calls.filter(([c]) => c === "connect").at(-1)[1].config);
  await page.click(cur("#connect-btn"));
  await sleep(80);
  return c;
};

// ── 串口 ──
check("首次启动取第一个串口", (await label(target)).includes("COM3"));
await pick(target, 1);
await eng({ ports: ["COM3"] });
await page.click(cur("#refresh-ports"));
await sleep(60);
check("拔掉后刷新：仍是 COM7，注明未接入", /未接入.*COM7/.test(await label(target)), await label(target));
check("点连接仍连 COM7，由引擎报错", (await sent()).port === "COM7");
await eng({ ports: ["COM3", "COM7"] });
await page.click(cur("#refresh-ports"));
await sleep(60);
check("插回后标注消失", (await label(target)) === "COM7", await label(target));

// ── 探针 ──
await kind("RTT");
await pick(target, 1);
await eng({ probes: [PROBE("1")] });
await page.click(cur("#refresh-probes"));
await sleep(60);
check("探针拔掉：保留并注明，名字还认得出", /未接入.*ST-Link.*:2/.test(await label(target)), await label(target));

// ── WinUSB：接口列表跟着设备走 ──
await kind("WinUSB");
const usbDev = dd(".tb-target .dd.usb-only"), iface = cur("#topbar .dd.usb-only >> nth=1");
const ifaceItems = async () => {
  await page.click(`${iface} >> .dd-face`);
  const r = await page.locator(`${iface} >> .dd-item`).allTextContents();
  await page.keyboard.press("Escape");
  return r.join();
};
const devSel = `${usbDev} >> nth=0`;
const pickIn = async (sel, i) => {
  await page.click(`${sel} >> .dd-face`);
  await page.locator(`${sel} >> .dd-item`).nth(i).click();
  await sleep(60);
};
check("第一台的接口 0、1", /0 .*1 /.test(await ifaceItems()));
await pickIn(devSel, 1);
check("换设备后接口列表是 2、3", /2 .*3 /.test(await ifaceItems()), await ifaceItems());
await pickIn(iface, 1);
let c = await sent();
check("连接用所选设备与接口", c.serial === "B" && c.interface === 3, c);
await sleep(1500); // 等快照落盘
await page.reload();
await page.waitForFunction(() => window.__MAXCOM_READY__ === true);
await page.evaluate(() => (window.__ENG.usb = []));
await sleep(100);
c = await sent();
check("重启后设备与接口不变", c.serial === "B" && c.interface === 3, c);
await page.click(cur("#refresh-usb"));
await sleep(60);
c = await sent();
check("设备没插上：刷新后仍是原设备原接口", c.serial === "B" && c.interface === 3 && /未接入/.test(await page.textContent(`${devSel} >> .dd-label`)), c);

// ── HID ──
await kind("HID");
await pick(target, 1);
await eng({ hid: [HID("1")] });
await page.click(cur("#refresh-hid"));
await sleep(60);
c = await sent();
check("HID 拔掉：保留原来那台", c.serial === "2" && /未接入/.test(await label(target)), c);

// ── 重启后 RTT 页就有探针列表 ──
await kind("RTT");
await sleep(1500);
await page.reload();
await page.waitForFunction(() => window.__MAXCOM_READY__ === true);
await sleep(100);
await page.click(`${target} .dd-face`);
check("重启后探针列表已就绪", (await page.locator(`${target} .dd-item`).count()) >= 1);
await page.keyboard.press("Escape");

// ── 旧存档 ──
const old = await app.open({ tauri: true, storage: { "maxcom.tabs.v2": JSON.stringify({ active: "s1", tabs: [{ id: "s1", name: null, snap: { "conn.kind": "serial", "conn.port": "COM99", timeron: "1" } }] }) } });
await sleep(100);
check("旧存档里的定时发送不恢复", !(await old.isChecked(cur("#timer-send"))));
check("旧存档里的串口不在：保留并注明", /未接入.*COM99/.test(await old.textContent(`${target} .dd-label`)));

// ── 后台标签被 AI（MCP）改了连接类型与选项，重启后仍是改过的 ──
const two = await app.open({ tauri: true });
await two.click("#tab-new");
await sleep(1500); // 新建标签自己的那次存盘先过去
await two.evaluate(() => {
  const session = JSON.parse(localStorage.getItem("maxcom.tabs.v2")).tabs[0].id;
  window.__ENG.emit("conn://state", { session, state: { connected: true, label: "x", error: null, phase: "connected", attempt: 0, kind: "hid" } });
  window.__ENG.emit("conn://options", { session, options: { auto_reconnect: false, log: { timestamp_mode: "absolute", encoding: "gbk", split_mode: "timeout", idle_timeout_ms: 77 }, capturing: false } });
});
await sleep(1500);
const snaps = await two.evaluate(() => JSON.parse(localStorage.getItem("maxcom.tabs.v2")).tabs.map((t) => t.snap));
check("后台标签的改动也存下了", snaps[0]["conn.kind"] === "hid" && Object.values(snaps[0]).includes("77"), snaps[0]);

// ── HEX 显示临时强制「超时分包」：重启后关掉 HEX，仍回到用户原来选的分包 ──
const hex = await app.open({ tauri: true });
await hex.click(cur("#sidebar [data-page=logview]"));
const split = () => hex.evaluate((s) => document.querySelector(s).textContent, cur("#log-controls"));
const mode = () => hex.evaluate(() => JSON.parse(localStorage.getItem("maxcom.tabs.v2")).tabs[0].snap.splitmode);
const toggleHex = () => hex.evaluate((s) => document.querySelector(s).click(), cur("#hex-display"));
await sleep(1400);
const picked = await mode();
await toggleHex();
await sleep(1400);
await hex.reload();
await hex.waitForFunction(() => window.__MAXCOM_READY__ === true);
const forced = await split();
await toggleHex();
await sleep(1400);
check("HEX 显示开着时重启，关掉后分包方式还原", picked === "line" && /超时分包/.test(forced) && (await mode()) === "line", [picked, forced, await mode()]);

await testPortNames(app);
await app.finish();
