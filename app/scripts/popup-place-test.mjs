// 回归（真实浏览器）：下拉列表与串口设置面板始终整个露在窗口里，按 Esc / Tab / 点别处 / 换页就收起。
import { startApp, check, sleep, cur } from "./app-harness.mjs";

const app = await startApp("弹层位置回归");
const open = cur(""), POP = ".dd-popup:not(.hidden)";
/** 逐个点开当前页的下拉，返回没完整露出来的（逐项滚到眼前再看点不点得到） */
const badDropdowns = (page) =>
  page.evaluate(async (root) => {
    const out = [], frame = () => new Promise((r) => requestAnimationFrame(r));
    for (const face of document.querySelectorAll(`${root}.dd > .dd-face`)) {
      if (!face.offsetParent) continue;
      face.scrollIntoView({ block: "nearest", inline: "nearest" });
      await frame();
      face instanceof HTMLInputElement ? face.focus() : face.click();
      const pop = document.querySelector(".dd-popup:not(.hidden)"), r = pop?.getBoundingClientRect();
      const name = `${face.closest("[id]")?.id} ${face.textContent || face.value}`;
      if (!pop) out.push(`${name}：没打开`);
      else if (r.top < 0 || r.bottom > innerHeight || r.left < 0 || r.right > innerWidth + 1) out.push(`${name}：出界 ${[r.left, r.top, r.right, r.bottom].map(Math.round)}`);
      else
        for (const it of [pop.firstElementChild, pop.lastElementChild]) {
          if (!it) continue;
          it.scrollIntoView({ block: "nearest" });
          const b = it.getBoundingClientRect(), hit = document.elementFromPoint(b.left + 10, b.top + b.height / 2);
          if (hit !== it) out.push(`${name}：「${it.textContent}」被 ${hit?.id || hit?.className} 挡住`);
        }
      face.blur();
      document.body.click();
    }
    return out;
  }, open);

for (const [size, lang, scale] of [[[1280, 820], "zh", 100], [[720, 500], "en", 100], [[720, 500], "zh", 100], [[900, 700], "zh", 100], [[576, 400], "en", 100], [[1280, 820], "zh", 150]]) {
  const page = await app.open({ size, lang, storage: { "maxcom.settings": JSON.stringify({ uiScale: scale }) } });
  for (const id of ["logview", "plot", "protocol", "flash"]) {
    await page.click(cur(`#sidebar [data-page=${id}]`));
    await sleep(80);
    const bad = await badDropdowns(page);
    check(`${size.join("×")} ${lang} ${scale}% ${id}：所有下拉都看得全、点得到`, bad.length === 0, bad);
  }
  await page.context().close();
}

const page = await app.open();
const openCount = () => page.locator(POP).count();
const baud = cur("#topbar .tb-params input.dd-input");
const setup = cur("#serial-setup:not(.hidden)");
const closes = async (what, act) => {
  await page.click(baud);
  const was = await openCount();
  await act();
  await sleep(50);
  check(`波特率列表：${what}后收起`, was === 1 && (await openCount()) === 0);
  await page.evaluate(() => document.activeElement.blur());
};
await closes("Esc", () => page.keyboard.press("Escape"));
await closes("Tab", () => page.keyboard.press("Tab"));
await closes("点别处", () => page.click(cur("#log-view")));
await closes("新建标签页", () => page.keyboard.press("Control+t"));
await closes("切标签页", () => page.keyboard.press("Control+Tab"));
await page.click(baud);
await page.keyboard.press("Escape");
await page.click(baud);
check("Esc 收起后再点能重新打开", (await openCount()) === 1);
await page.keyboard.press("Escape");

for (const [what, act] of [["Esc", () => page.keyboard.press("Escape")], ["点别处", () => page.click(cur("#log-view"))], ["换页", () => page.click(cur("#sidebar [data-page=plot]"))], ["切标签页", () => page.keyboard.press("Control+Tab")]]) {
  await page.click(cur("#more-serial"));
  const was = await page.locator(setup).count();
  await act();
  check(`串口设置：${what}后收起`, was === 1 && (await page.locator("#serial-setup:not(.hidden)").count()) === 0);
}
await page.click(cur("#more-serial"));
await page.click(cur("#serial-setup .dd >> nth=0"));
await page.click(`${POP} .dd-item >> nth=1`);
check("在面板里选参数不会把面板收掉", (await page.locator(setup).count()) === 1);
await page.setViewportSize({ width: 720, height: 500 });
await sleep(80);
const r = await page.evaluate((s) => document.querySelector(s).getBoundingClientRect().toJSON(), setup);
check("窗口变窄时面板跟着挪进来", r.left >= 0 && r.right <= 720, r);

// 界面放大到 150% 的最小窗口：限高滚动，里面的列表照样整个露着、能选
await page.setViewportSize({ width: 480, height: 333 });
await sleep(80);
for (let i = 0; i < 4; i++) {
  const face = page.locator(cur("#serial-setup .dd-face")).nth(i);
  await face.scrollIntoViewIfNeeded();
  await face.click();
  const b = await page.evaluate((s) => [s, "#serial-setup:not(.hidden)"].map((q) => document.querySelector(q).getBoundingClientRect()).map((r) => [r.top, r.bottom].map(Math.round)), POP);
  await page.click(`${POP} .dd-item >> nth=1`);
  check(`最小窗口 150%：串口设置第 ${i + 1} 项选得了`, b.every(([t, e]) => t >= 0 && e <= 333) && (await page.locator(setup).count()) === 1, b);
}

// ── 列表开着时页面滚动：跟着重新摆放 ──
await page.keyboard.press("Escape");
await page.setViewportSize({ width: 576, height: 400 });
await page.click(cur("#sidebar [data-page=plot]"));
await page.click(cur("#plot-help-btn"));
await page.click(cur("#plot-span-dd .dd-face"));
const inside = () => page.evaluate((s) => { const b = document.querySelector(s).getBoundingClientRect(); return b.top >= 0 && b.bottom <= innerHeight ? "" : [b.top, b.bottom]; }, POP);
const was = await inside();
const moved = await page.evaluate((s) => { const p = document.querySelector(s); p.scrollTop = 25; return p.scrollTop; }, cur("#page-plot"));
await sleep(80);
check("页面滚动后列表仍在窗口里", was === "" && moved === 25 && (await inside()) === "", [was, moved]);
await page.evaluate((s) => (document.querySelector(s).scrollTop = 1e4), cur("#page-plot"));
await sleep(80);
check("控件滚出视野后列表收起", (await page.locator(".dd-popup:not(.hidden)").count()) === 0);

// ── 右键菜单刚打开窗口就变了：照样收起 ──
check("右键菜单打开的同一刻窗口变小，菜单收起", await page.evaluate(() => {
  document.querySelector("#tabstrip .tab").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 200, clientY: 20 }));
  const opened = !!document.querySelector(".ctx-menu");
  dispatchEvent(new Event("resize"));
  return opened && !document.querySelector(".ctx-menu");
}));

// ── 界面缩放：右键菜单出在鼠标处且整个露着，侧栏跟手 ──
await page.setViewportSize({ width: 1280, height: 820 });
for (const zoom of [0.8, 1.5]) {
  await page.evaluate((z) => document.documentElement.style.setProperty("zoom", String(z)), zoom);
  const menu = (x, y) => page.evaluate(([x, y]) => {
    document.querySelector("#tabstrip .tab").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: x, clientY: y }));
    const b = document.querySelector(".ctx-menu").getBoundingClientRect();
    dispatchEvent(new Event("resize"));
    return [b.left, b.top, b.right, b.bottom].map(Math.round);
  }, [x, y]);
  const m = await menu(300, 40), edge = await menu(1270, 800);
  check(`缩放 ${zoom}：右键菜单出在鼠标处`, Math.abs(m[0] - 300) <= 1 && Math.abs(m[1] - 40) <= 1, m);
  check(`缩放 ${zoom}：靠边时整个露着`, edge[2] <= 1280 && edge[3] <= 820, edge);
}
await page.click(cur("#sidebar [data-page=logview]"));
await page.click(cur("#toggle-rules"));
const grip = await page.locator(cur("#rules-panel .panel-resizer")).boundingBox();
await page.mouse.move(grip.x + 7, 400);
await page.mouse.down();
await page.mouse.move(grip.x + 97, 400, { steps: 3 });
await page.mouse.up();
const now = (await page.locator(cur("#rules-panel .panel-resizer")).boundingBox()).x;
check("缩放 1.5：拖侧栏边缘跟手", Math.abs(grip.x + 90 - now) <= 3, [grip.x, now]);
await page.evaluate(() => document.documentElement.style.removeProperty("zoom"));

// ── 波特率里贴进一长串：没有候选就不留空框，报错折行，不把页面撑宽 ──
await page.click(cur("#sidebar [data-page=logview]"));
await page.fill(cur("#topbar .tb-params input.dd-input"), "x".repeat(400));
check("没有匹配的候选时不留空框", (await page.locator(".dd-popup:visible").count()) === 0);
await page.keyboard.press("Escape");
await page.click(cur("#connect-btn"));
await sleep(100);
const hint = await page.evaluate((s) => [document.querySelector(s).textContent.length, document.documentElement.scrollWidth, innerWidth], cur("#send-hint"));
check("很长的报错折行显示，页面不变宽", hint[0] > 400 && hint[1] <= hint[2], hint);

// ── 主题列表开着时改界面缩放：列表跟着重新摆放 ──
await page.click("#theme-btn");
await page.evaluate((s) => { const e = document.querySelector(s); e.value = "150"; e.dispatchEvent(new Event("change", { bubbles: true })); }, cur("#set-ui-scale"));
await sleep(80);
const tp = await page.evaluate(() => { const b = document.querySelector("#theme-pop").getBoundingClientRect(); return [document.documentElement.style.zoom, b.left, b.top, innerWidth - b.right, innerHeight - b.bottom]; });
check("改界面缩放后主题列表仍在窗口里", tp[0] === "1.5" && tp.slice(1).every((v) => v >= 0), tp);
await page.keyboard.press("Escape");
await page.evaluate((s) => { const e = document.querySelector(s); e.value = "100"; e.dispatchEvent(new Event("change", { bubbles: true })); }, cur("#set-ui-scale"));

// ── 英文界面：规则行的下拉文字不被截断 ──
const en = await app.open({ lang: "en" });
await en.click(cur("#sidebar [data-page=logview]"));
await en.click(cur("#toggle-rules"));
for (const i of [0, 1]) await en.locator(cur("#rules-panel button")).filter({ hasText: "Add" }).nth(i).click();
const cut = await en.evaluate((s) => [...document.querySelectorAll(s)].filter((e) => e.scrollWidth > e.clientWidth).map((e) => e.textContent), cur("#rules-panel .dd-label"));
check("英文规则行的下拉文字完整", cut.length === 0, cut);
await en.close();

// ── 历史里有很长的地址：列表不超出窗口，长的那项省略显示 ──
const long = await app.open({ storage: { "maxcom.tcphosts": JSON.stringify(["127.0.0.1", "x".repeat(400)]) } });
await long.click(cur("#topbar .dd .dd-face"));
await long.click(".dd-popup:not(.hidden) .dd-item >> nth=1");
await long.click(cur("#topbar input.dd-input:visible"));
const lb = await long.evaluate((s) => { const p = document.querySelector(s), b = p.getBoundingClientRect(); return [b.left, innerWidth - b.right, Math.max(...[...p.children].map((e) => e.textContent.length))]; }, POP);
check("很长的历史地址：列表不超出窗口", lb[0] >= 0 && lb[1] >= 0 && lb[2] >= 400, lb);
await long.close();

// ── 手机 / 平板上「更多串口设置」整个露着（内容超宽时 innerWidth 会跟着变大，不能拿它当屏宽）──
const phone = await app.open({ size: [720, 900], hasTouch: true, isMobile: true });
await phone.click(cur("#more-serial"));
await sleep(100);
const ps = await phone.evaluate((s) => [document.querySelector(s).getBoundingClientRect().right, document.documentElement.clientWidth, document.documentElement.scrollWidth], cur("#serial-setup"));
check("触屏 720 宽：串口设置面板整个露着", ps[0] <= ps[1] && ps[2] <= ps[1], ps);
await phone.close();

check("横向滚到头不触发返回上一页", (await page.evaluate(() => getComputedStyle(document.documentElement).overscrollBehaviorX)) === "none");
await app.finish();
