// 回归（真实浏览器）：协议页看不见时不重画接收缓冲，切过来时内容是最新的；大块数据不出错。
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { build } from "esbuild";
import { launch } from "./logview-harness.mjs";

let pass = 0, fail = 0;
const check = (name, cond, detail) => {
  console.log((cond ? "✓ " : "✗ ") + name + (cond || detail === undefined ? "" : `  [${JSON.stringify(detail).slice(0, 300)}]`));
  cond ? pass++ : fail++;
};
const browser = await launch("协议页回归");
const page = await browser.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(e.message));
const code = await build({
  entryPoints: [join(process.cwd(), "src/pages/protocol.ts")],
  bundle: true, format: "iife", globalName: "P", write: false, target: "es2020", logLevel: "silent",
});
await page.setContent("<!DOCTYPE html><html data-theme='dark'><body><div id='page' class='hidden'></div></body></html>");
await page.addStyleTag({ content: readFileSync(join(process.cwd(), "src/styles.css"), "utf8") });
await page.addScriptTag({ content: code.outputFiles[0].text });

const r = await page.evaluate(async () => {
  const host = document.getElementById("page");
  const p = new P.ProtocolPage(host, {}, () => true);
  const rx = host.querySelector("#proto-rx");
  const frame = () => new Promise((r) => requestAnimationFrame(() => setTimeout(r, 0)));
  const hex = (b) => [...b].map((x) => x.toString(16).toUpperCase().padStart(2, "0")).join(" ");
  // 数一数重写了几次
  let draws = 0;
  const desc = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value");
  Object.defineProperty(rx, "value", { get: () => desc.get.call(rx), set: (v) => (draws++, desc.set.call(rx, v)) });
  await frame();
  for (let i = 0; i < 300; i++) p.onRaw(Uint8Array.of(i % 256, 1));
  await frame();
  const hidden = draws;
  host.classList.remove("hidden");
  await frame();
  const shown = { draws, text: rx.value, end: rx.scrollHeight - rx.clientHeight - rx.scrollTop };
  p.onRaw(Uint8Array.of(0xab));
  const live = rx.value.endsWith("AB");
  const big = Uint8Array.from({ length: 300000 }, (_, i) => i * 7);
  p.onRaw(big);
  const last = rx.value === hex(big.subarray(-4096));
  // 从别的协议切回来
  host.querySelector("[data-proto=can]").click();
  await frame();
  host.querySelector("[data-proto=modbus]").click();
  await frame();
  const want = hex(Uint8Array.from({ length: 600 }, (_, i) => (i % 2 ? 1 : (i / 2) % 256)));
  return { hidden, draws: shown.draws, same: shown.text === want, end: shown.end, live, last, kept: rx.value === hex(big.subarray(-4096)) };
});
check("看不见时一次都不画", r.hidden === 0, r);
check("切过来时只画一次，内容完整且停在末尾", r.draws === 1 && r.same && r.end <= 2, r);
check("看得见时照常更新", r.live, r);
check("一次来 300 KB 也只留最后 4096 字节", r.last && r.kept, r);
// CAN 帧编解码在 Rust 单测中验证。这里替换 Tauri 边界，检查分行、命令参数与会话路由。
await page.evaluate(() => {
  const calls = window.calls = { sent: [], plot: [], decode: [], encode: [], loaded: [], closed: [] };
  window.__TAURI_INTERNALS__ = {
    async invoke(cmd, args) {
      if (cmd === "can_import_dbc") {
        if (!args.text.startsWith("BO_")) throw 2;
        return calls.loaded.push(args.text);
      }
      if (cmd === "plugin:resources|close") { calls.closed.push(args.rid); return; }
      if (cmd === "can_decode") {
        calls.decode.push(args);
        return args.lines.map((line) => line === "bad" ? null : {
          id: line === "t1232C0FF" ? "123" : "321", data: "C0FF", dlc: 2, remote: false,
          signals: args.rid && line === "t1232C0FF" ? [{ name: "Temp", value: -42, unit: "degC" }] : [],
        });
      }
      if (cmd === "can_encode") {
        calls.encode.push(args);
        if (args.id === "FFF") return null;
        return args.slcan ? "t1232C0FF" : "00000123#R4";
      }
      throw new Error(cmd);
    },
  };
  document.body.innerHTML = "<div id='page-protocol'></div>";
  window.api = { send: async (data) => calls.sent.push(data) };
  window.app = new P.ProtocolPage(document.querySelector("#page-protocol"), window.api, () => true, (v) => calls.plot.push(v));
  window.feed = (...lines) => lines.forEach((s) => window.app.onRaw(new TextEncoder().encode(s)));
});
const select = (id) => page.click(`[data-proto=${id}]`);
const dbc = 'BO_ 291 Drive: 2 ECU\n SG_ Temp : 4|12@1- (0.5,-40) [-40|180] "degC" Host';
const upload = (text) => page.setInputFiles("[data-can-file]", { name: "drive.dbc", mimeType: "text/plain", buffer: Buffer.from(text) });
await select("can");
await upload(dbc);
await page.waitForSelector("[data-can-db].ok");
await page.check("[data-can-plot]");
await page.evaluate(() => window.feed("t1232", "C0FF\r", "\nt3212C0FF\nbad\r"));
await page.waitForFunction(() => window.calls.plot.length);
const frames = await page.inputValue("[data-can-frames]");
check("CAN 跨块分帧、DBC 数值和单位", frames.includes("Temp=-42degC") && frames.includes("321") && frames.split("\n").length === 2, frames);
check("按会话转发信号，未识别帧不生成伪样本", await page.evaluate(() =>
  window.calls.plot.length === 1 && window.calls.plot[0]["123.Temp"] === -42 && window.calls.decode[0].rid === 1));
await page.fill("[data-can-filter]", "temp");
check("按信号名过滤", !(await page.inputValue("[data-can-frames]")).includes("321"));
await page.fill("[data-can-data]", "C0 FF");
await page.click("[data-can-send]");
check("SLCAN 复用当前会话，带 CR", await page.evaluate(() =>
  window.calls.sent[0]?.text === "t1232C0FF" && window.calls.sent[0].newline === "\r" && window.calls.encode[0].data === "C0 FF"));
await page.fill("[data-can-id]", "FFF");
await page.click("[data-can-send]");
check("组帧失败不发送", await page.evaluate(() => window.calls.sent.length === 1 && !!document.querySelector("[data-can-result].err")));
await page.fill("[data-can-id]", "123");
await page.selectOption("[data-can-kind]", "extended");
await page.selectOption("[data-can-format]", "text");
await page.selectOption("[data-can-remote]", "4");
await page.click("[data-can-send]");
check("文本扩展远程帧没有数据，带 LF", await page.evaluate(() => {
  const e = window.calls.encode.at(-1), sent = window.calls.sent.at(-1);
  return e.remote === 4 && e.extended && !e.data && sent.text === "00000123#R4" && sent.newline === "\n";
}));
await upload("bad");
await page.waitForSelector("[data-can-db].err");
check("导入出错保留有效 DBC", await page.evaluate(() => window.app.snapshot()["can:dbc"] === window.calls.loaded[0] && !window.calls.closed.length));
await page.evaluate(() => window.feed("t123"));
await select("at");
check("AT 有四种模板", (await page.locator("[data-at-model] option").count()) === 4);
await page.selectOption("[data-at-model]", "4G");
await page.getByRole("button", { name: "AT+CSQ", exact: true }).click();
check("AT 模板立即发送，默认 CRLF", await page.evaluate(() => {
  const sent = window.calls.sent.at(-1);
  return sent.text === "AT+CSQ" && sent.newline === "\r\n";
}));
await page.evaluate(() => window.feed("\r\n+CS", "Q: 15,0\r\nRING\r\n"));
await page.waitForSelector("[data-at-log] [data-kind=URC]");
check("查询结果和 URC 分开高亮，未提前结束", (await page.locator("[data-at-log] [data-kind=URC]").count()) === 1 &&
  (await page.locator("[data-at-log] [data-kind=RX]").textContent())?.trim().endsWith("+CSQ: 15,0") &&
  await page.isDisabled("[data-at-send]"));
await page.evaluate(() => window.feed("O", "K\r", "\n"));
check("OK 高亮和响应耗时", /OK.*\d+ ms/.test(await page.textContent("[data-at-status].ok")) && await page.isEnabled("[data-at-send]"));
await page.selectOption("[data-at-ending]", "CR");
await page.fill("[data-at-command]", "AT+TEST?");
await page.press("[data-at-command]", "Enter");
await page.evaluate(() => window.feed("+CME ERROR: 10\r"));
check("自定义 AT 后缀和扩展错误码", await page.evaluate(() => window.calls.sent.at(-1).newline === "\r") &&
  (await page.textContent("[data-at-status].err")).includes("+CME ERROR: 10"));
const snapshot = await page.evaluate(() => {
  const snap = window.app.snapshot();
  window.app.destroy();
  const host = document.querySelector("#page-protocol");
  window.app = new P.ProtocolPage(host, window.api, () => true, (v) => window.calls.plot.push(v));
  window.app.applySnapshot(snap);
  return window.app.snapshot();
});
check("协议快照保留未挂载的 CAN 配置和激活的 AT", snapshot.__active === "at" && snapshot["can:dbc"] === dbc &&
  snapshot["at:model"] === "4G" && snapshot["at:command"] === "AT+TEST?" && snapshot["at:ending"] === "CR");
await select("can");
await page.waitForSelector("[data-can-db].ok");
check("CAN 快照恢复与旧资源释放", await page.evaluate(() => {
  const s = window.app.snapshot();
  return s["can:filter"] === "temp" && s["can:kind"] === "extended" && s["can:remote"] === "4" &&
    s["can:plot"] === "1" && window.calls.loaded.length === 2 && window.calls.closed[0] === 1 && window.calls.sent.length === 4;
}));
await page.evaluate(() => { window.feed("t123"); window.app.setConnected(false); });
check("断开禁用 CAN 发送", await page.isDisabled("[data-can-send]"));
await page.evaluate(() => { window.app.setConnected(true); window.feed("2C0FF\r"); });
await page.waitForFunction(() => window.calls.decode.at(-1)?.rid === 2);
check("断开后不拼接旧半帧", await page.evaluate(() => window.calls.decode.at(-1)?.lines[0] === "2C0FF"));
await page.click("[data-can-remove]");
check("移除释放 DBC 资源", await page.evaluate(() => window.calls.closed[1] === 2 && !window.app.snapshot()["can:dbc"]));
await select("at");
await page.evaluate(() => window.app.setConnected(false));
check("断开同步禁用自定义指令和模板", await page.isDisabled("[data-at-send]") && await page.isDisabled("[data-at-templates] button:first-child"));
await page.evaluate(() => window.app.destroy());
check("全程无页面异常", !errors.length, errors);
await browser.close();
console.log(`\n结果: ${pass} 过, ${fail} 挂`);
process.exit(fail ? 1 : 0);
