// 新界面自己的逻辑（真实浏览器）：清空后撤销、改参数后重连 / 还原、会话标记、浮窗、平铺、切换界面、旧设置升级。
import { check, cur, sleep, startApp } from "./app-harness.mjs";
import { openSec } from "./ui.mjs";

const app = await startApp("新界面逻辑回归");
const txt = (page, sel) => page.locator(cur(sel)).first().innerText();
const connected = (page, on = true) => page.waitForFunction(([s, on]) => document.querySelector(s).className.includes("on") === on, [cur("#conn-state"), on]);
const calls = (page, cmd) => page.evaluate((c) => window.__ENG.calls.filter(([n]) => n === c).map(([, a]) => a), cmd);
const undo = (page) => page.locator(cur(".tip.act button")).first().click();

// ── 撤销清空 ──
{
  const page = await app.open();
  const lines = () => page.evaluate(() => window.__MAXCOM_DEBUG__().lineCount);
  await page.click(cur("#connect-btn"));
  await sleep(2600);
  const before = await lines(), first = await page.locator("#log-view .log-ts").first().innerText();
  await page.click(cur("#clear-log"));
  await sleep(150);
  const cleared = await lines();
  await sleep(400);
  await undo(page);
  await sleep(100);
  const back = await lines();
  await page.evaluate((s) => (document.querySelector(s).scrollTop = 0), cur("#log-view"));
  await sleep(150);
  check("清空日志后撤销：原来的行全回来，清空后新来的也还在", before > 8 && cleared < before && back > before && (await page.locator("#log-view .log-ts").first().innerText()) === first, [before, cleared, back]);

  await page.click(cur("[data-page=terminal]"));
  await sleep(1500);
  const beats = () => page.evaluate((s) => document.querySelector(s).textContent.split("heartbeat").length - 1, cur(".xterm-rows"));
  const t0 = await beats();
  await page.click(cur("#d-term-clear"));
  await sleep(200);
  const t1 = await beats();
  await undo(page);
  await sleep(300);
  const t2 = await beats();
  check("清屏后撤销：终端里的字回来，清屏后新来的也还在", t0 > 5 && t1 < 5 && t2 >= t0 + t1, [t0, t1, t2]);

  await page.click(cur("[data-page=plot]"));
  await page.evaluate(() => window.__MAXCOM_PLOT_PROBE__.feed(1200));
  await sleep(200);
  const points = () => page.evaluate(() => window.__MAXCOM_PLOT_PROBE__.state().points);
  const p0 = await points();
  await page.click(cur("#plot-clear"));
  await sleep(250);
  const p1 = await points();
  await undo(page);
  await sleep(400);
  check("清空波形后撤销：点数和原来一样", p0 >= 1200 && p1 === 0 && (await points()) === p0, [p0, p1, await points()]);

  await openSec(page, "flt");
  await page.click(cur("#flt-add"));
  await page.locator(cur("#flt-rows .flt-row input:not([type=checkbox])")).first().fill("ERR");
  await page.click(cur("#flt-add"));
  await page.locator(cur("#flt-rows .flt-row input:not([type=checkbox])")).nth(1).fill("WARN");
  await page.click(cur("#flt-clear"));
  await sleep(80);
  const r0 = await page.locator(cur("#flt-rows .flt-row input:not([type=checkbox])")).count();
  await undo(page);
  await sleep(80);
  const rules = await page.$$eval(cur("#flt-rows .flt-row input:not([type=checkbox])"), (l) => l.map((e) => e.value));
  check("清空过滤规则后撤销", r0 === 0 && rules.join() === "ERR,WARN", [r0, rules]);

  await openSec(page, "ms");
  const ms = () => page.$$eval(cur("#ms-rows .ms-content"), (l) => l.map((e) => e.value));
  const m0 = await ms();
  await page.click(cur("#ms-clear"));
  await sleep(80);
  const m1 = await ms();
  await undo(page);
  await sleep(80);
  check("清空多字符串后撤销", m0.length > 0 && !m1.length && String(await ms()) === String(m0), [m0, m1]);

  await page.click(cur("[data-page=logview]"));
  await page.click(cur("#clear-log"));
  await sleep(7000);
  const still = await page.locator(cur(".tip.act")).count();
  await sleep(1600);
  check("撤销提示留 8 秒后收起", still >= 1 && (await page.locator(cur(".tip.act")).count()) === 0, still);
  await page.context().close();
}

// ── 连着时改参数：重连 / 还原 ──
{
  const page = await app.open({ tauri: true });
  const pick = async (sel, i) => {
    await page.click(cur(`${sel} .dd-face`));
    await page.locator(".dd-popup:not(.hidden) .dd-item").nth(i).click();
    await sleep(60);
  };
  await page.click(cur("#connect-btn"));
  await connected(page);
  check("刚连上没有“重连 / 还原”", !(await page.isVisible(cur("#d-reconn"))) && !(await page.isVisible(cur("#d-undo"))));
  const port0 = await txt(page, ".f-port .dd-label");
  await pick(".f-port", 1);
  const port1 = await txt(page, ".f-port .dd-label");
  check("改了串口：那一行有标记，出现“重连 / 还原”，连接不受影响", port0 !== port1 && (await page.isVisible(cur("#d-reconn"))) && (await page.isVisible(cur("#d-undo"))) && (await page.locator(cur(".f-port.pend")).count()) === 1 && (await calls(page, "disconnect")).length === 0, [port0, port1]);
  await page.click(cur("#d-undo"));
  await sleep(80);
  check("还原：参数变回正在用的", (await txt(page, ".f-port .dd-label")) === port0 && !(await page.isVisible(cur("#d-reconn"))));
  await pick(".f-port", 1);
  await page.click(cur("#d-reconn"));
  await page.waitForFunction(() => window.__ENG.calls.filter(([c]) => c === "connect").length === 2);
  await connected(page);
  const conf = (await calls(page, "connect")).map((a) => a.config.port);
  check("重连：先断开，再用新参数连上", conf.join() === "COM3,COM7" && (await calls(page, "disconnect")).length === 1 && !(await page.isVisible(cur("#d-reconn"))), conf);
  const log = await txt(page, "#log-view");
  check("日志里有连接和断开的记录", /COM3/.test(log) && /COM7/.test(log) && (await page.locator(cur("#log-view .log-note")).count()) >= 3, log);

  // ── 标记 ──
  await page.locator(cur("#send-input")).fill("PING");
  await page.locator(cur("#timer-send")).setChecked(true);
  await sleep(700);
  check("定时发送：会话上有标记", (await page.locator(".tab .mark").allInnerTexts()).join() === "定");
  await page.locator(".tab .mark").first().click();
  await sleep(700);
  check("点标记就停", !(await page.locator(cur("#timer-send")).isChecked()) && (await page.locator(".tab .mark").count()) === 0);
  await openSec(page, "ms");
  await page.locator(cur("#ms-loop")).setChecked(true, { force: true });
  await sleep(700);
  check("多字符串循环：会话上有标记", (await page.locator(".tab .mark").allInnerTexts()).join() === "循");
  await page.locator(".tab .mark").first().click();
  await sleep(100);
  check("点标记循环就停", !(await page.locator(cur("#ms-loop")).isChecked()));
  await page.click(cur("#capture-log-btn"));
  await sleep(700);
  check("捕获：真的叫了后端，会话上有标记", (await calls(page, "start_log_capture")).length === 1 && (await page.locator(".tab .mark").allInnerTexts()).join() === "捕");
  await page.context().close();
}

// ── 浮窗：不离开当前画面 ──
{
  const page = await app.open();
  await page.click(cur("[data-page=plot]"));
  await page.click(cur("[data-page=settings]"));
  check("打开设置时绘图还在后面", (await page.isVisible("body > #page-settings")) && (await page.isVisible(cur("#page-plot"))));
  await page.keyboard.press("Escape");
  await sleep(60);
  check("Esc 关闭设置", !(await page.isVisible("body > #page-settings")));
  await page.click(cur("[data-page=tools]"));
  await page.fill("body > #page-tools #tools-search", "555");
  await sleep(60);
  const found = await page.locator("body > #page-tools [data-tool]").count();
  await page.locator("body > #page-tools [data-tool]").first().click();
  check("计算工具：搜索后能打开", found === 1 && /555/.test(await page.innerText("body > #page-tools #tools-view")), found);
  await page.click("#d-tools-x");
  await page.context().close();
}

// ── 平铺：各格各发各的 ──
{
  const page = await app.open({ tauri: true });
  await page.click(cur("#connect-btn"));
  await connected(page);
  await page.click("#tab-new");
  await sleep(100);
  await page.click(cur(".f-port .dd-face"));
  await page.locator(".dd-popup:not(.hidden) .dd-item").nth(1).click();
  await page.click(cur("#connect-btn"));
  await connected(page);
  await page.click("#d-tile");
  await sleep(300);
  const tiles = page.locator("#explode-grid .tile");
  await tiles.nth(0).locator("#send-input").fill("one");
  await tiles.nth(0).locator("#send-input").press("Enter");
  await tiles.nth(1).locator("#send-input").fill("two");
  await tiles.nth(1).locator("#send-btn").click();
  await sleep(100);
  const s = (await calls(page, "send")).map((a) => [a.session, a.payload.text]);
  check("平铺里两格分别发给各自的设备", s.length === 2 && s[0][0] !== s[1][0] && s[0][1] === "one" && s[1][1] === "two", s);
  await page.click("#d-tile");
  await sleep(150);
  check("退出平铺：会话和连接都还在", (await page.locator(".tab").count()) === 2 && (await calls(page, "disconnect")).length === 0 && (await page.isVisible(cur("#log-view"))));
  await page.context().close();
}

// ── 切换界面 ──
{
  const page = await app.open();
  const layout = () => page.evaluate(() => document.documentElement.dataset.layout);
  let answer = false;
  const asked = [];
  page.on("dialog", (d) => { asked.push(d.message()); return answer ? d.accept() : d.dismiss(); });
  await openSec(page, "flt");
  await page.click(cur("#flt-add"));
  await page.locator(cur("#flt-rows .flt-row input:not([type=checkbox])")).fill("KEEP");
  await page.locator(cur("#flt-rows .flt-row input:not([type=checkbox])")).press("Tab");
  await page.click(cur("#connect-btn"));
  await connected(page);
  await page.click(cur("[data-page=settings]"));
  await page.click("body > #page-settings [data-tab=look]");
  await page.selectOption("body > #page-settings #set-layout", "old");
  await sleep(300);
  check("连着时切换先问，说清会断开谁；取消就不动", asked.length === 1 && /COM3/.test(asked[0]) && (await layout()) === "new" && (await page.inputValue("body > #page-settings #set-layout")) === "new" && (await page.locator(cur("#conn-state")).getAttribute("class")).includes("on"), asked);
  answer = true;
  await page.selectOption("body > #page-settings #set-layout", "old");
  await page.waitForFunction(() => document.documentElement.dataset.layout === "old" && window.__MAXCOM_READY__ === true);
  check("确认后载入旧界面", (await page.isVisible("#topbar")) && !(await page.locator(".d-top").count()));
  check("规则带过去了", (await page.$$eval("#flt-rows .flt-row input:not([type=checkbox])", (l) => l.map((e) => e.value))).join() === "KEEP");
  await page.click("#sidebar button[data-page=settings]");
  await page.selectOption("#set-layout", "new");
  await page.waitForFunction(() => document.documentElement.dataset.layout === "new" && window.__MAXCOM_READY__ === true);
  check("没有连接时不问，直接换回新版", asked.length === 2, asked);
  await page.context().close();
}

// ── 旧设置升级 ──
for (const [what, st, want] of [
  ["上一版选过“触摸”尺寸", { ui: "touch", theme: "nord" }, "new"],
  ["从没有这一项的旧版升级", { theme: "nord" }, "new"],
  ["选了旧界面", { layout: "old", theme: "nord" }, "old"],
  ["值写坏了", { layout: "???", theme: "nord" }, "new"],
]) {
  const page = await app.open({ storage: { "maxcom.settings": JSON.stringify(st) } });
  const r = await page.evaluate(() => [document.documentElement.dataset.layout, document.documentElement.dataset.theme]);
  check(`旧设置升级：${what} → ${want === "new" ? "新版" : "旧界面"}，配色不变`, r[0] === want && r[1] === "nord", r);
  await page.context().close();
}
{
  const page = await app.open({ size: [390, 844], userAgent: "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 Chrome/126 Mobile" });
  check("手机仍用旧界面的手机排法", (await page.evaluate(() => document.documentElement.dataset.layout)) === "old");
  await page.context().close();
}

await app.finish();
