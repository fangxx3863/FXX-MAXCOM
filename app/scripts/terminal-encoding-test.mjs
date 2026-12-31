// #52：从 Tauri 原始字节事件走到真实 xterm。每包等到 ACK 再读缓冲，包括只收到半个字符的包。
import { check, cur, fakeTauri, startApp } from "./app-harness.mjs";

const app = await startApp("终端接收编码");
const session = "encoding52";
const gbk = [0xd6, 0xd0, 0xce, 0xc4]; // 中文
const select = "select.term-encoding";

async function terminal(snap) {
  const tabs = { active: session, tabs: [{ id: session, snap }] };
  const page = await app.open({ tauri: true, storage: { "maxcom.tabs.v2": JSON.stringify(tabs) } });
  await page.locator(cur('#sidebar [data-page="terminal"]')).click();
  await page.waitForFunction(() => window.__ENG.listening("conn://raw"));
  return page;
}

async function raw(page, bytes, skipped = 0) {
  const before = await page.evaluate((event) => {
    const eng = window.__ENG;
    const start = eng.calls.length;
    eng.emit("conn://raw", event);
    return start;
  }, { session, b64: Buffer.from(bytes).toString("base64"), skipped });
  await page.waitForFunction((start) => window.__ENG.calls.slice(start)
    .some(([cmd, args]) => cmd === "ack_events" && args.kind === "raw"), before, { timeout: 5000 });
}

async function line(page, name, expected) {
  const actual = await page.evaluate(() => window.__MAXCOM_TERM_PROBE__("state").bufferLine0);
  check(name, actual === expected, { expected, actual });
}

try {
  const page = await terminal({ encoding: "gbk" });
  const main = page.locator(cur(select));
  check("恢复 GBK 快照", await main.inputValue() === "gbk");
  await raw(page, gbk);
  await line(page, "GBK 中文", "中文");
  await raw(page, [0xd6]);
  await main.selectOption("utf-8");
  await main.selectOption("gbk");
  await raw(page, "ABC");
  await line(page, "切换编码清除残字节并保留历史", "中文ABC");
  await raw(page, [0xd6]);
  await page.locator(cur(".term-bar > button")).click();
  await raw(page, "ABC");
  await line(page, "清屏同时清除残字节", "ABC");

  // 丢包提示会换行，用 xterm 查找检查其后首字节没有被上个包的残字节吃掉。
  await raw(page, [0xd6]);
  await raw(page, "AFTER", 1);
  await page.locator(cur("#term-find-input")).fill("AFTER");
  await page.locator(cur("#term-find-count:not(.empty)")).waitFor({ timeout: 5000 });
  check("丢包后清除残字节", await page.locator(cur("#term-find-count")).textContent() === "1/1");

  const popup = await page.context().newPage();
  popup.on("pageerror", (e) => check("弹窗异常", false, e.message));
  await popup.addInitScript(fakeTauri);
  await popup.goto(app.url + "popup.html?session=" + session + "&type=terminal&encoding=gbk");
  await popup.waitForFunction(() => window.__MAXCOM_POPUP_READY__ && window.__ENG.listening("conn://raw"));
  await raw(popup, gbk);
  await popup.locator("#term-find-input").fill("中文");
  await popup.locator("#term-find-count:not(.empty)").waitFor({ timeout: 5000 });
  check("弹窗能查到 GBK 中文", await popup.locator(select).inputValue() === "gbk");
  await main.selectOption("utf-8");
  await popup.locator("select.term-encoding:has(option[value='utf-8']:checked)").waitFor({ timeout: 5000 });
  await popup.locator(select).selectOption("gb2312");
  await page.locator(cur("select.term-encoding:has(option[value='gb2312']:checked)")).waitFor({ timeout: 5000 });
  const encoding = await page.evaluate(() => window.__ENG.calls.filter(([cmd]) => cmd === "set_log_options").at(-1)?.[1].o.encoding);
  check("主窗与弹窗双向同步，并更新收发页编码", encoding === "gb2312", encoding);
  await page.locator(cur(".term-bar > button")).click();
  for (const byte of gbk) await raw(page, [byte]);
  await line(page, "GB2312 逐字节接收", "中文");
  await page.evaluate((session) => window.__ENG.emit("conn://options", {
    session, options: { auto_reconnect: false, capturing: false,
      log: { encoding: "latin-1", timestamp_mode: "absolute", idle_timeout_ms: 100, split_mode: "line" } },
  }), session);
  await raw(page, [0xe9]);
  await line(page, "MCP 切换为 Latin-1", "中文é");
  await page.context().close();

  const auto = await terminal({});
  check("默认自动识别", await auto.locator(cur(select)).inputValue() === "auto");
  await raw(auto, "cmd>");
  await line(auto, "ASCII 提示符无需等换行", "cmd>");
  for (const byte of Buffer.from("中文")) await raw(auto, [byte]);
  await line(auto, "逐字节 UTF-8", "cmd>中文");
  await raw(auto, "\x1b[31m");
  for (const byte of gbk) await raw(auto, [byte]);
  await raw(auto, "\x1b[0m!");
  await line(auto, "逐字节 GBK 与 ANSI 控制序列", "cmd>中文中文!");
  await auto.locator(cur(".term-bar > button")).click();
  await raw(auto, [0xed, 0xa1]);
  await line(auto, "非法 UTF-8 前缀不等待下一包", "怼");
  await raw(auto, [13, 10, ...gbk, 10, ...Buffer.from("切回")]);
  for (const byte of Buffer.from("𠀀")) await raw(auto, [byte]);
  await auto.locator(cur("#term-find-input")).fill("切回𠀀");
  await auto.locator(cur("#term-find-count:not(.empty)")).waitFor({ timeout: 5000 });
  check("换行后可切回 UTF-8，保留四字节字符", await auto.locator(cur("#term-find-count")).textContent() === "1/1");
} catch (error) {
  check("终端编码回归", false, error.stack);
}
await app.finish();
