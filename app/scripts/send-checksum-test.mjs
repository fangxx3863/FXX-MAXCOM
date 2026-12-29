// 在真实收发页面上操作，截取送给 Tauri 的负载。引擎先写 text/hex，再追加 newline。
import { startApp, check, cur } from "./app-harness.mjs";

const app = await startApp("收发行尾校验");
const page = await app.open({ tauri: true });
const ui = (sel) => page.locator(cur(sel));
const input = ui("#send-input");
const algorithm = ui("#send-checksum-dd");
const order = ui("#send-endian-dd");
const choose = async (dd, label) => {
  await dd.locator(".dd-face").click();
  await page.locator(".dd-popup:not(.hidden)").getByText(label, { exact: true }).click();
};
const sent = () => page.evaluate(() => window.__ENG.calls.filter(([cmd]) => cmd === "send").map(([, a]) => a.payload));
const send = async (text) => {
  await input.fill(text);
  await ui("#send-btn").click();
  return (await sent()).at(-1);
};

check("初始关闭且隐藏端序", (await algorithm.innerText()) === "关闭" && !(await order.isVisible()));
const plain = await send("abc");
check("关闭时保留文本负载", plain.text === "abc" && !plain.hex && plain.newline === "none");

await choose(algorithm, "CRC-16/MODBUS");
await choose(order, "小端");
await page.reload();
await page.waitForFunction(() => window.__MAXCOM_READY__);
check("切换后立即重载能恢复算法和端序", (await algorithm.innerText()) === "CRC-16/MODBUS" && (await order.innerText()) === "小端");
await page.click("#tab-new");
check("新标签独立且默认关闭", (await algorithm.innerText()) === "关闭");
await page.locator("#tabstrip .tab").first().click();
await choose(ui(".send-actions .dd").first(), "\\r\\n");
await ui("#local-echo").check();
const vector = await send("123456789");
check("UTF-8 正文 + MODBUS 低位在前 + 自动换行，保留回显", vector.hex === "313233343536373839374B" &&
  !vector.text && vector.newline === "\r\n" && vector.echo);
await input.press("Control+Enter");
check("Ctrl+Enter 重发不叠加，不改写输入", (await sent()).at(-1).hex === vector.hex && await input.inputValue() === "123456789");
await choose(order, "大端");
check("切换端序只翻转校验字节", (await send("123456789")).hex === "3132333435363738394B37");
await choose(algorithm, "CHECKSUM-16");
check("中文按实际 UTF-8 字节计算", (await send("中")).hex === "E4B8AD0249");
await choose(algorithm, "MD5");
check("完整摘要以原始字节追加", (await send("abc")).hex === "616263900150983CD24FB0D6963F7D28E17F72");

await choose(ui("#send-panel .send-row").first().locator(".dd"), "HEX");
await choose(algorithm, "CRC-16/MODBUS");
await choose(order, "小端");
const frame = await send(" 01 03 00 00 00 0A ");
check("HEX 解码后计算，单次发送，换行仍在最后", frame.hex === "01030000000AC5CD" && frame.newline === "\r\n");
const before = (await sent()).length;
for (const value of ["", "  ", "abc", "GG", "0x10"]) await send(value);
check("空串和非法 HEX 不发出校验或换行", (await sent()).length === before && (await ui("#send-hint").innerText()).includes("HEX"));

await choose(algorithm, "XOR-8");
check("单字节隐藏端序", !(await order.isVisible()));
await input.fill("FF 01");
await ui("#timer-ms").fill("40");
await ui("#timer-send").check();
await page.waitForFunction((n) => window.__ENG.calls.filter(([cmd]) => cmd === "send").length >= n + 2, before);
await ui("#timer-send").uncheck();
check("定时每次都只追加一次", (await sent()).slice(before).every((p) => p.hex === "FF01FE"));
await ui("#toggle-multistr").click();
await ui(".ms-row").first().locator("button").nth(1).click();
const multi = (await sent()).at(-1);
check("多字符串 HEX 逐行加校验并保留原有无换行规则", multi.hex === "1300FF8864" && multi.newline === "none");
await ui("#toggle-multistr").click();
await ui("#direct-input").check();
await ui("#log-view").press("z");
check("直通按键保持原样", (await sent()).at(-1).text === "z");
await choose(algorithm, "关闭");
const off = await send("  01 FF  ");
check("关闭后恢复原始 HEX 发送", off.hex === "01 FF" && off.newline === "\r\n");

const english = await app.open({ tauri: true, lang: "en" });
check("英文控件文案", (await english.locator(cur("#send-checksum-dd")).innerText()) === "Off" &&
  await english.locator(cur('[data-i18n="send.checksum"]')).innerText() === "Checksum");
await app.finish();
