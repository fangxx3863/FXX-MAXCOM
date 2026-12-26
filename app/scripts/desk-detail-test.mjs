// 新界面里独立审查查出、改过的细节：断开时的半行、清空与撤销的先后、改参数途中重连、快捷键归谁、
// Modbus 与烧录的收尾、窄窗口里的按钮。
import { check, cur, sleep, startApp } from "./app-harness.mjs";

const app = await startApp("新界面细节回归");
const connected = (page, on = true) => page.waitForFunction(([s, on]) => document.querySelector(s).className.includes("on") === on, [cur("#conn-state"), on]);
const sid = (page) => page.evaluate(() => document.querySelector(".tab.active").dataset.sessionId);
const emit = (page, ev, payload) => page.evaluate(([ev, p]) => window.__ENG.emit(ev, p), [ev, payload]);
const log = (page, session, texts, partial = false) =>
  emit(page, "conn://entries", { session, epoch_anchor_ms: Date.now(), items: texts.map((text) => ({ ts_ms: 0, text, segments: [{ text }], raw_hex: "00", dir: "rx", partial })) });
const raw = (page, session, text) => emit(page, "conn://raw", { session, b64: Buffer.from(text).toString("base64") });
const state = (page, session, s) => emit(page, "conn://state", { session, state: { label: "COM3 @ 115200", error: null, attempt: 0, kind: "serial", ...s } });
const LOST = { connected: false, error: "设备已拔出", phase: "reconnecting", attempt: 1 };
const BACK = { connected: true, phase: "connected" };
const calls = (page, cmd) => page.evaluate((c) => window.__ENG.calls.filter(([n]) => n === c).map(([, a]) => a), cmd);
const rows = (page) => page.$$eval(cur("#log-view .log-line .log-content"), (l) => l.map((e) => e.textContent));
const text = (page, sel) => page.locator(cur(sel)).first().innerText();
const value = (page, sel) => page.locator(cur(sel)).first().inputValue();
const setBaud = async (page, v) => {
  await page.locator(cur(".f-baud input")).fill(v);
  await page.locator(cur(".f-baud input")).press("Enter");
  await sleep(60);
};
const up = async (opts = {}) => {
  const page = await app.open({ tauri: true, ...opts });
  await page.click(cur("#connect-btn"));
  await connected(page);
  return [page, await sid(page)];
};

// ── 断开时设备正说到一半 ──
{
  const [page, s] = await up();
  await log(page, s, ["temp=2"], true);
  await state(page, s, LOST);
  await log(page, s, ["5.6", "line 4"]);
  await sleep(700);
  const l = await rows(page);
  check("掉线的说明不插进没收完的半行", l.includes("temp=25.6") && l.indexOf("line 4") === l.length - 2 && /掉线/.test(l.at(-1)), l);
  await state(page, s, BACK);
  await sleep(50);
  check("说明还没写就又连上：先写断开，再写连上", /重新连上/.test((await rows(page)).at(-1)), await rows(page));
  await state(page, s, LOST);
  await state(page, s, BACK);
  await sleep(100);
  const two = (await rows(page)).slice(-2);
  check("一断一连紧挨着：两条都在，先后不乱", /掉线/.test(two[0]) && /重新连上/.test(two[1]), two);

  // ── 分两次清空，先撤旧的 ──
  await page.click(cur("#clear-log"));
  await sleep(50);
  await page.locator(cur(".tip.act")).first().waitFor();
  await page.evaluate((s) => document.querySelectorAll(s).forEach((e) => e.remove()), cur(".tip"));
  await log(page, s, ["A1", "A2"]);
  await page.click(cur("#clear-log"));
  await log(page, s, ["B1", "B2"]);
  await page.click(cur("#clear-log"));
  await log(page, s, ["C1"]);
  await sleep(100);
  await page.locator(cur(".tip.act")).nth(1).locator("button").click();
  await sleep(80);
  await page.locator(cur(".tip.act button")).first().click();
  await sleep(80);
  check("分两次清空、先撤旧的再撤新的：行仍按到达先后排", (await rows(page)).join() === "A1,A2,B1,B2,C1", await rows(page));

  // ── 新增行数 ──
  const many = (c, n) => log(page, s, Array.from({ length: n }, (_, i) => c + i));
  await many("x", 200);
  await sleep(200);
  await page.locator(cur("#autoscroll")).setChecked(false, { force: true });
  await sleep(100);
  await many("y", 7);
  await sleep(400);
  const b1 = await text(page, "#d-back");
  await page.click(cur("#clear-log"));
  await sleep(350);
  await many("z", 120);
  await sleep(500);
  const b2 = await text(page, "#d-back");
  await page.locator(cur(".tip.act button")).first().click();
  await sleep(400);
  const b3 = await text(page, "#d-back");
  check("“新增 N 行”：清空后重新数，撤销放回来的不算新增", /\b7\b/.test(b1) && /120/.test(b2) && /120/.test(b3), [b1, b2, b3]);
  await page.context().close();
}

// ── 重连途中又改参数 ──
{
  const [page] = await up({ tauri: { delay: { connect: 0, disconnect: 0, open: 400 } } });
  await setBaud(page, "9600");
  check("波特率框里回车：列表收起，会话名后面只写改了的那一项", (await page.locator(".dd-popup:not(.hidden)").count()) === 0 && (await page.locator(".tab.active .tab-to").innerText()) === "→ 9600", await page.locator(".tab.active .tab-to").innerText());
  await page.click(cur("#d-reconn"));
  await sleep(100);
  await setBaud(page, "57600");
  await connected(page);
  await sleep(100);
  const sent = (await calls(page, "connect")).at(-1).config.baud ?? (await calls(page, "connect")).at(-1).config.baudrate;
  check("重连途中又改了波特率：连上后仍提示新参数没生效", sent === 9600 && (await page.isVisible(cur("#d-reconn"))) && (await value(page, ".f-baud input")) === "57600", [sent, await value(page, ".f-baud input")]);
  await page.click(cur("#d-undo"));
  await sleep(80);
  check("这时还原，变回连着的 9600", (await value(page, ".f-baud input")) === "9600" && !(await page.isVisible(cur("#d-reconn"))));
  await page.context().close();
}
{
  const [page, s] = await up();
  const pick = async (sel, i) => {
    await page.click(cur(`${sel} .dd-face`));
    await page.locator(".dd-popup:not(.hidden) .dd-item").nth(i).click();
    await sleep(60);
  };
  const kind = () => text(page, ".f-kind .dd-label");
  const was = await kind();
  await pick(".f-kind", 1);
  const now = await kind();
  await state(page, s, LOST);
  await state(page, s, BACK);
  await sleep(80);
  check("改了类型还没重连，自动重连不把它改回去", was !== now && (await kind()) === now && (await page.isVisible(cur("#d-undo"))), [was, now, await kind()]);
  await page.click(cur("#d-undo"));
  check("还原：类型变回来", (await kind()) === was);
  await page.context().close();
}

// ── AI 那边直接换了一条连接 ──
{
  const [page, s] = await up();
  await state(page, s, { ...BACK, label: "TCP 10.0.0.5:9999", kind: "tcp_client" });
  await sleep(80);
  const a = [await page.isVisible(cur("#tcp-port")), await page.isVisible(cur("#d-reconn")), (await rows(page)).at(-1)];
  await state(page, s, { ...BACK, label: "COM9 @ 115200" });
  await sleep(80);
  const b = [await page.isVisible(cur(".f-baud")), await page.isVisible(cur("#d-reconn")), (await rows(page)).at(-1)];
  check("没有断开通知、直接换成另一条连接：左栏类型跟着变，日志里记下", a[0] && !a[1] && /10\.0\.0\.5/.test(a[2]) && b[0] && !b[1] && /COM9/.test(b[2]), [a, b]);
  await page.context().close();
}

// ── 波形快捷键 ──
{
  const page = await app.open();
  await page.click(cur("#connect-btn"));
  await connected(page);
  await page.click(cur("[data-page=plot]"));
  await sleep(900);
  const held = () => page.evaluate(() => window.__MAXCOM_PLOT_PROBE__.state().held);
  await page.click(cur("#log-view"));
  await page.keyboard.press("Space");
  await page.keyboard.press("m");
  await sleep(100);
  const inLog = [await held(), await page.locator(cur("#plot-measure-btn.on")).count()];
  await page.click(cur("#plot-holder"), { position: { x: 200, y: 60 } });
  await page.keyboard.press("Space");
  await sleep(100);
  check("在日志里按空格、M 不动波形；点了波形再按才有用", !inLog[0] && !inLog[1] && (await held()), [inLog, await held()]);
  // 右栏收着时坏行也看得到
  const stat = await page.$$eval(cur("#plot-chbar .ch-row + .ch-stats b"), (l) => l.every((e) => e.scrollWidth <= e.parentElement.clientWidth + 1));
  check("通道统计放得下，没有被截掉末位的数", stat);
  await page.context().close();
}

// ── 终端 ──
{
  const [page, s] = await up();
  await page.click(cur("[data-page=terminal]"));
  await sleep(200);
  await page.locator(cur("#d-term-echo input")).setChecked(true);
  await page.click(cur(".term-host"));
  await page.keyboard.type("ls -la");
  await sleep(100);
  await raw(page, s, "\r\nfile1\r\n");
  await sleep(200);
  const screen = () => page.evaluate((q) => document.querySelector(q).textContent, cur("#page-terminal .xterm-rows"));
  await page.click(cur("#d-term-clear button"));
  await sleep(100);
  await page.locator(cur(".tip.act button")).first().click();
  await sleep(300);
  check("清屏后撤销：本地回显的字也回来", /ls\s-la/.test(await screen()) && /file1/.test(await screen()), (await screen()).trim());
  await page.click(cur("#connect-btn"));
  await connected(page, false);
  await sleep(100);
  check("没连接时终端里写明为什么是空的", /还没连接/.test(await page.evaluate((q) => getComputedStyle(document.querySelector(q), "::after").content, cur("#page-terminal"))));
  await page.context().close();
}

// ── Modbus ──
{
  const [page] = await up();
  await page.click(cur("[data-page=protocol]"));
  await page.click(cur('[data-read="1"]'));
  await page.click(cur('[data-read="3"]'));
  const res = () => page.$$eval(cur(".mb-r .res"), (l) => l.map((e) => e.textContent));
  const r1 = await res();
  await sleep(1700);
  check("上一条没等到回应就发了下一条：不再写着“等待回应”", /改发/.test(r1[0]) && /等待/.test(r1[2]) && !(await res()).some((t) => /等待/.test(t)) && /没有回应/.test((await res())[2]), [r1, await res()]);
  await page.locator(cur("[data-values]")).fill("1 2 x");
  check("写寄存器的值写错：标红，不抛异常", await page.locator(cur("[data-values].bad")).count() === 1);
  await page.locator(cur("[data-arb]")).fill("0");
  await page.click(cur("[data-arb-send]"));
  const e1 = (await res()).at(-1);
  await page.locator(cur("[data-arb]")).fill("01 03");
  await page.click(cur("[data-arb-send]"));
  check("任意指令改对再发：上一次的错误清掉", !!e1 && (await res()).at(-1) === "", [e1, (await res()).at(-1)]);
  await page.context().close();
}

// ── 烧录 ──
{
  const [page, s] = await up();
  await page.click(cur("[data-page=flash]"));
  const set = (sel, v) => page.evaluate(([q, v]) => { const e = document.querySelector(q); e.value = v; e.dispatchEvent(new Event("input", { bubbles: true })); }, [cur(sel), v]);
  await set("#flash-bin-base", "zzz");
  await set("#flash-file-path", "/tmp/app.elf");
  await page.click(cur("#flash-do"));
  await sleep(100);
  check("烧 ELF 时，藏着的 BIN 基址写错不拦着", (await calls(page, "flash_firmware")).length === 1, await text(page, "#flash-status"));
  await set("#flash-file-path", "/tmp/app.bin");
  await sleep(300);
  const opt = await text(page, "#d-fopt");
  await page.click(cur("#flash-do"));
  await sleep(100);
  check("烧 BIN 时基址写在选项里，写错就不烧", /zzz/.test(opt) && (await calls(page, "flash_firmware")).length === 1, opt);
  check("烧录结果记进日志", (await rows(page)).length > 1, await rows(page));
  // 文件传输的进度只写在自己那一行
  await page.evaluate(() => (window.__ENG.hold = true));
  await page.context().close();
  void s;
}

// ── 平铺时恢复默认 ──
{
  const page = await app.open();
  await page.click("#tab-new");
  await page.click("#d-tile");
  await sleep(150);
  await page.click("#d-tilerow [data-tile=terminal]");
  await page.selectOption("#d-tilelayout", "dwindle");
  await sleep(150);
  const t1 = await page.locator("#explode-grid #page-terminal").count();
  await page.click(cur("[data-page=settings]"));
  await page.click("body > #page-settings #set-reset");
  await sleep(200);
  check("平铺时恢复默认：格子和按钮一起变", t1 === 2 && (await page.locator("#explode-grid #page-logview").count()) === 2 && (await page.locator("#d-tilerow [data-tile=logview].on").count()) === 1 && (await page.inputValue("#d-tilelayout")) === "master", t1);
  await page.context().close();
}

// ── 窄窗口：顶条上的东西互不遮挡 ──
for (const lang of ["zh", "en"]) {
  const page = await app.open({ size: [720, 500], lang });
  await page.click(cur("#connect-btn"));
  await connected(page);
  const hit = (sel) =>
    page.evaluate((q) => {
      const e = document.querySelector(q);
      const r = e.getBoundingClientRect();
      const [a, b] = [r.left + 3, r.right - 3].map((x) => document.elementFromPoint(x, r.top + r.height / 2));
      return r.width > 6 && [a, b].every((h) => h && (e.contains(h) || h.contains(e)));
    }, cur(sel));
  await page.click(cur("#d-view"));
  await page.locator(".ctx-item").nth(2).click();
  await sleep(500);
  check(`${lang} 720 宽：左栏收着也能换画面`, await page.isVisible(cur("#page-plot")));
  await page.evaluate((q) => document.querySelector(q).click(), cur("#capture-log-btn"));
  await sleep(500);
  const bar = {};
  for (const k of ["#d-view", "#plot-hold", "#plot-clear", "#plot-mode", "#plot-span-ctl .dd", "#d-plotlog", "#d-cap"]) bar[k] = await hit(k);
  check(`${lang} 720 宽、正在捕获：绘图顶条每个按钮都点得到`, Object.values(bar).every(Boolean), bar);
  const axis = await page.evaluate((q) => {
    const h = document.querySelector(q);
    return h.scrollHeight <= h.clientHeight + 1;
  }, cur("#plot-holder"));
  check(`${lang} 720×500：三张子图连同横轴都在画面里`, axis);
  await page.click(cur("#d-view"));
  await page.locator(".ctx-item").nth(1).click();
  await page.click(cur("#d-findopen"));
  await page.locator(cur("#term-find-input")).fill("heartbeat");
  await sleep(200);
  const find = {};
  for (const k of ["#term-find-input", "#term-find-clear", "#term-find-prev", "#term-find-next"]) find[k] = await hit(k);
  const w = await page.locator(cur("#term-find-input")).evaluate((e) => e.clientWidth);
  check(`${lang} 720 宽：终端查找框能打字、能清空、能上下找`, Object.values(find).every(Boolean) && w >= 50, [find, w]);
  await page.context().close();
}

// ── 右栏收着时，里面有坏行 ──
{
  const page = await app.open({ size: [1100, 700] });
  await page.click(cur("[data-page=plot]"));
  if (await page.isVisible(cur(".d-right"))) await page.click("#d-params");
  await sleep(300);
  const none = await page.locator("#d-params.badge").count();
  // 计数是界面从波形数据里定时刷上去的：填好就在同一帧里看，免得又被刷回 0
  const seen = await page.evaluate((q) => new Promise((done) => {
    const b = document.querySelector(q), p = document.querySelector("#d-params");
    document.body.click();
    b.textContent = "3";
    b.classList.remove("hidden");
    requestAnimationFrame(() => done([p.classList.contains("badge"), p.title]));
  }), cur("#plot-bad"));
  check("右栏收着时有坏行：参数按钮上有红点和说明", !none && seen[0] && /3/.test(seen[1]), [none, seen]);
  await page.context().close();
}

await app.finish();
