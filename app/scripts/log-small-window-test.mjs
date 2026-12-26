// 回归（真实浏览器）：小窗口 / 界面放大时收发页仍可用；爆炸视图的控制条不被自己的滚动条盖住；手机横屏日志不被挤没。
//
// 界面缩放在桌面端走 WebView 原生缩放 = CSS 视口变小，因此「720×500 @125%」就是 576×400。
// 旧现象：控制条折成 5 行，日志只剩 8px，「发送」落在窗口外；常规窗口的样子不许因此改变。
import { DIST } from "./ui.mjs";
import { createServer } from "node:http";
import { readFileSync, existsSync, statSync } from "node:fs";
import { join, extname } from "node:path";
import { launch } from "./logview-harness.mjs";

let pass = 0, fail = 0;
const check = (name, cond, detail) => {
  console.log((cond ? "✓ " : "✗ ") + name + (cond || detail === undefined ? "" : `  [${JSON.stringify(detail)}]`));
  cond ? pass++ : fail++;
};
const ROOT = join(process.cwd(), DIST);
const MIME = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml" };
const server = createServer((req, res) => {
  let p = decodeURIComponent((req.url || "/").split("?")[0]);
  if (p === "/") p = "/index.html";
  const f = join(ROOT, p);
  if (!f.startsWith(ROOT) || !existsSync(f) || !statSync(f).isFile()) {
    res.writeHead(404);
    return res.end();
  }
  res.writeHead(200, { "content-type": MIME[extname(f)] || "application/octet-stream" });
  res.end(readFileSync(f));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const browser = await launch("小窗口布局回归");
const page = await browser.newPage({ viewport: { width: 1280, height: 820 } });
await page.goto(`http://127.0.0.1:${server.address().port}/`);
await page.waitForFunction(() => window.__MAXCOM_READY__ === true, null, { timeout: 20000 });
const click = (sel) => page.evaluate((s) => document.querySelector(s).click(), sel);
await click("#sidebar button[data-page='logview']");
await click("#connect-btn");
await page.waitForTimeout(1500);

const measure = () =>
  page.evaluate(() => {
    const box = (q) => {
      const e = document.querySelector(q);
      const r = e.getBoundingClientRect();
      const t = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      return { top: r.top, bottom: r.bottom, h: r.height, hit: !!t && e.contains(t) };
    };
    return { log: box("#log-view"), send: box("#send-btn"), status: box("#statusbar"), labels: getComputedStyle(document.querySelector("#clear-log .btn-label")).display !== "none", main: getComputedStyle(document.querySelector(".logview-main")).display, sendH: document.querySelector("#send-input").offsetHeight };
  });

let m = await measure();
check("默认窗口：布局与按钮文字不变", m.labels && m.main === "flex" && m.sendH === 70 && m.log.h > 500, m);
await page.setViewportSize({ width: 1024, height: 656 });
m = await measure();
check("默认窗口放大 125%：同样不变", m.labels && m.main === "flex" && m.sendH === 70, m);

// 发送框拖得很高、浏览器版界面放大到 150%：放不下就整列滚动，「发送」够得着、不盖住状态栏
await page.setViewportSize({ width: 1024, height: 640 });
for (const [what, zoom, h] of [["发送框拖到 600px 高", 1, "600px"], ["界面放大 150% 且开着侧栏", 1.5, ""]]) {
  await page.evaluate(([z, h]) => { document.documentElement.style.zoom = z; document.querySelector("#send-input").style.height = h; }, [zoom, h]);
  if (zoom !== 1) await click("#toggle-rules");
  await page.evaluate(() => document.querySelector("#send-btn").scrollIntoView({ block: "nearest" }));
  m = await measure();
  const doc = await page.evaluate(() => [document.documentElement.scrollWidth, document.documentElement.scrollHeight]);
  check(`${what}：滚到底「发送」点得到，页面不被撑大`, m.send.hit && m.send.bottom <= m.status.top + 1 && doc[0] <= 1024 && doc[1] <= 640, [m, doc]);
  if (zoom !== 1) await click("#toggle-rules");
}
await page.evaluate(() => { document.documentElement.style.zoom = ""; document.querySelector("#send-input").style.height = ""; });

// 查找栏在很窄的爆炸格子里：整个露着
for (const w of [200, 260, 400, 900]) {
  const r = await page.evaluate((w) => {
    const wrap = document.querySelector("#log-view-wrap"), bar = document.querySelector("#find-bar");
    wrap.style.width = w + "px"; bar.classList.remove("hidden");
    const W = wrap.getBoundingClientRect(), L = [...bar.querySelectorAll("input, button")].map((e) => e.getBoundingClientRect());
    const out = [L.every((b) => b.left >= W.left && b.right <= W.right), Math.round(L[0].width), Math.round(bar.offsetHeight)];
    wrap.style.width = ""; bar.classList.add("hidden");
    return out;
  }, w);
  check(`${w}px 宽的格子里查找栏整个露着${w > 390 ? "，一行排开" : ""}`, r[0] && r[1] >= 120 && (w < 390 || (r[1] === (w > 420 ? 262 : r[1]) && r[2] < 45)), r);
}

// 两个侧栏面板都打开、或拖得很宽：收发区仍可用
for (const [w, h] of [[1024, 656], [901, 600], [1200, 700], [1280, 820]]) {
  await page.setViewportSize({ width: w, height: h });
  await click("#toggle-multistr");
  await click("#toggle-rules");
  m = await measure();
  const both = await page.evaluate(() => ["#rules-panel", "#multistr-panel", ".logview-main"].map((s) => document.querySelector(s).getBoundingClientRect()).map((b) => [b.width, b.height, b.right].map(Math.round)));
  check(`${w}×${h} 两个侧栏面板都开：「发送」点得到，日志 ${Math.round(m.log.h)}px，面板露着`, m.send.hit && m.send.bottom <= m.status.top && m.log.h >= 100 && both.every((b) => b[0] >= 350 && b[1] >= 150 && b[2] <= w), [m, both]);
  await click("#toggle-multistr");
  await page.evaluate(() => (document.querySelector("#rules-panel").style.width = "760px"));
  m = await measure();
  check(`${w}×${h} 侧栏拖到最宽：「发送」点得到，日志 ${Math.round(m.log.h)}px`, m.send.hit && m.send.bottom <= m.status.top && m.log.h >= 80, m);
  await page.evaluate(() => (document.querySelector("#rules-panel").style.width = ""));
  await click("#toggle-rules");
}

for (const [w, h, what, min] of [[720, 500, "720×500", 120], [576, 400, "720×500 @125%", 80], [600, 400, "900×600 @150%", 80], [480, 333, "720×500 @150%", 44]]) {
  await page.setViewportSize({ width: w, height: h });
  for (const panel of [null, "#toggle-multistr", "#toggle-rules"]) {
    if (panel) await click(panel);
    m = await measure();
    check(`${what}${panel ? " 打开 " + panel : ""}：日志 ${Math.round(m.log.h)}px，「发送」点得到，状态栏在窗口内`,
      m.log.h >= min && m.send.hit && m.send.bottom <= h && m.status.bottom <= h + 0.5, m);
    if (panel) await click(panel);
  }
}

// ── 真鼠标逐个点：下拉、面板、提示、发文件进度，中英文各一遍 ──
const LOW = [[720, 500, "720×500"], [655, 455, "720×500 @110%"], [576, 400, "720×500 @125%"], [480, 333, "720×500 @150%"]];
/** 元素中心点此刻是否真的露在外面（不被裁、不被盖） */
const at = (sel, nth = 0) => page.evaluate(([s, n]) => {
  const e = [...document.querySelectorAll(s)].filter((x) => x.getClientRects().length)[n];
  if (!e) return null;
  const r = e.getBoundingClientRect();
  const x = r.left + r.width / 2, y = r.top + r.height / 2;
  const t = document.elementFromPoint(x, y);
  return { x, y, r: [r.left, r.top, r.right, r.bottom].map(Math.round), hit: !!t && e.contains(t), text: e.textContent.trim() };
}, [sel, nth]);
/** 滚轮把元素滚到露出来为止；滚不出来返回 null */
const reach = async (sel, nth = 0) => {
  let p = await at(sel, nth);
  for (const dir of [1, -1]) {
    for (let i = 0; p && !p.hit && i < 25; i++) {
      const bar = await page.evaluate(([s, n]) => {
        const e = [...document.querySelectorAll(s)].filter((x) => x.getClientRects().length)[n];
        const b = e.closest("#log-controls, .send-actions, aside, #topbar") ?? e.closest(".page") ?? document.body;
        const r = b.getBoundingClientRect();
        return { x: r.left + 12, y: (r.top + Math.min(r.bottom, innerHeight)) / 2 };
      }, [sel, nth]);
      await page.mouse.move(bar.x, bar.y);
      await page.mouse.wheel(0, dir * 60);
      await page.waitForTimeout(25);
      p = await at(sel, nth);
    }
  }
  return p?.hit ? p : null;
};
const tap = async (sel, nth = 0) => {
  const p = await reach(sel, nth);
  if (p) await page.mouse.click(p.x, p.y);
  await page.waitForTimeout(30);
  return p;
};
const isOpen = (sel) => page.evaluate((s) => !document.querySelector(s).classList.contains("hidden"), sel);
/** 逐个点开范围内的下拉：每一项都要点得到，列表贴着按钮又不盖住它，点一项能收起 */
const dropdowns = async (scope) => {
  const bad = [];
  const n = await page.evaluate((s) => [...document.querySelectorAll(`${s} .dd`)].filter((e) => e.getClientRects().length).length, scope);
  for (let i = 0; i < n; i++) {
    const face = await tap(`${scope} .dd`, i);
    if (!face) { bad.push([i, "按钮点不到"]); continue; }
    const r = await page.evaluate(([s, n]) => {
      const pop = [...document.querySelectorAll(".dd-popup")].find((p) => p.getClientRects().length);
      if (!pop) return "没打开";
      const items = [...pop.children];
      const miss = items.filter((e) => {
        pop.scrollTop = e.offsetTop - 20;
        const r = e.getBoundingClientRect();
        const cx = r.left + Math.min(r.width / 2, 20), cy = r.top + r.height / 2;
        return !e.contains(document.elementFromPoint(cx, cy)) || r.left < 0 || cx > innerWidth;
      }).length;
      const p = pop.getBoundingClientRect();
      const f = [...document.querySelectorAll(s)].filter((x) => x.getClientRects().length)[n].getBoundingClientRect();
      const [x0, y0, x1, y1] = [f.left, f.top, f.right, f.bottom].map(Math.round);
      const gap = p.top >= y1 - 1 ? p.top - y1 : p.bottom <= y0 + 1 ? y0 - p.bottom : -1;
      if (miss) return `${miss}/${items.length} 项点不到`;
      if (gap < 0 || gap > 6 || Math.abs(p.left - x0) > 260) return `位置不对 ${[p.left, p.top, p.right, p.bottom].map(Math.round)} 按钮 ${[x0, y0, x1, y1]}`;
      return "";
    }, [`${scope} .dd`, i]);
    if (r) bad.push([i, face.text, r]);
    if (r === "没打开") continue;
    const cur = await at(".dd-popup .dd-item.active");
    if (cur) await page.mouse.click(cur.r[0] + 20, cur.y); // 靠右的列表可能有一截在窗口外，点得到字头即可
    await page.waitForTimeout(30);
    if (await at(".dd-popup")) { bad.push([i, "选了没收起"]); await page.keyboard.press("Escape"); await page.mouse.click(5, 5); }
  }
  return { n, bad };
};
for (const lang of ["zh", "en"]) {
  await page.evaluate((l) => localStorage.setItem("maxcom.lang", l), lang);
  await page.setViewportSize({ width: 1280, height: 820 });
  await page.reload();
  await page.waitForFunction(() => window.__MAXCOM_READY__ === true, null, { timeout: 20000 });
  await click("#sidebar button[data-page='logview']");
  await click("#connect-btn");
  await page.waitForTimeout(800);
  await click("#toggle-rules");
  await click("#flt-add");
  await click("#color-add");
  await click("#rules-close");
  const sizes = lang === "zh" || process.env.ALL ? LOW : LOW.slice(2);
  for (const [w, h, what] of sizes) {
    const tag = `${lang} ${what}`;
    await page.setViewportSize({ width: w, height: h });
    await page.waitForTimeout(150);
    let r = await dropdowns("#log-controls");
    const r2 = await dropdowns("#send-panel");
    check(`${tag}：控制条 ${r.n} 个、发送区 ${r2.n} 个下拉，每一项都点得到`, r.n >= 3 && r2.n >= 2 && !r.bad.length && !r2.bad.length, [r, r2]);

    const miss = [];
    for (const b of ["#hex-display", "#autoscroll", "#quick-filter", "#clear-log", "#save-history-btn", "#toggle-multistr", "#toggle-rules", "#timer-send", "#timer-ms", "#direct-input", "#local-echo", "#file-btn", "#capture-bin-btn", "#capture-log-btn", "#send-btn"]) if (!(await reach(b))) miss.push(b);
    check(`${tag}：控制条与发送区的每个控件都够得着`, !miss.length, miss);

    const steps = [];
    for (const [btn, panel, other, close] of [["#toggle-multistr", "#multistr-panel", "#rules-panel", "#ms-close"], ["#toggle-rules", "#rules-panel", "#multistr-panel", "#rules-close"]]) {
      await tap(btn);
      steps.push([btn, await isOpen(panel), !(await isOpen(other)), !!(await reach(close))]);
    }
    await tap("#rules-close");
    steps.push(["close", !(await isOpen("#rules-panel")), !(await isOpen("#multistr-panel")), true]);
    check(`${tag}：多字符串 / 规则面板后开的那块在前，关得掉`, steps.flat().every((x) => x !== false), steps);

    // 提示与出错都走 setHint：断开后清空再「保存历史」必然报错
    await click("#connect-btn");
    await page.waitForTimeout(200);
    await tap("#clear-log");
    await tap("#save-history-btn");
    const hint = await at("#send-hint"), sb = await at("#sb-state");
    const msg = await page.evaluate(() => document.querySelector("#send-hint").textContent);
    check(`${tag}：出错提示看得见`, !!msg && ((hint?.hit && hint.text === msg) || (sb?.hit && sb.text === msg)), { msg, hint, sb });
    await click("#connect-btn");
    await page.waitForTimeout(700);
  }

  // 发文件：进度百分比看得见
  for (const [w, h, what] of sizes) {
    await page.setViewportSize({ width: w, height: h });
    await page.setInputFiles("#file-input", { name: "a.bin", mimeType: "application/octet-stream", buffer: Buffer.alloc(9000) });
    await page.waitForTimeout(200);
    const p = await at("#file-btn .btn-label");
    check(`${lang} ${what}：发文件的进度看得见`, !!p?.hit && /\d+%/.test(p.text), p);
    await page.waitForFunction(() => !document.querySelector("#file-btn").disabled, null, { timeout: 15000 });
  }
}
await page.evaluate(() => localStorage.setItem("maxcom.lang", "zh"));
await page.setViewportSize({ width: 700, height: 700 });
await page.reload();
await page.waitForFunction(() => window.__MAXCOM_READY__ === true, null, { timeout: 20000 });
await click("#sidebar button[data-page='logview']");
await click("#connect-btn");
await page.waitForTimeout(800);

// ── 爆炸视图：窄格子里控制条横滚，不显示滚动条，滚轮能滚到右边 ──
await page.setViewportSize({ width: 700, height: 700 });
await page.waitForTimeout(300); // 迟到的 resize 会收起菜单
await page.evaluate(() => document.querySelector(".tb-drag").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 300, clientY: 10 })));
await page.click(".ctx-menu .ctx-item");
await page.waitForTimeout(200);
const bar = await page.evaluate(() => {
  const e = document.querySelector(".explode-tile #log-controls");
  const r = e.getBoundingClientRect();
  return { x: r.left + 200, y: r.top + r.height / 2, over: e.scrollWidth - e.clientWidth, track: e.offsetHeight - e.clientHeight, sw: getComputedStyle(e).scrollbarWidth };
});
check("爆炸视图：控制条溢出且没有滚动条占位", bar.over > 50 && bar.track <= 1 && bar.sw === "none", bar);
await page.mouse.move(bar.x, bar.y);
await page.mouse.wheel(0, 3000);
await page.waitForTimeout(150);
const end = await page.evaluate(() => {
  const e = document.querySelector(".explode-tile #log-controls");
  return e.scrollWidth - e.clientWidth - e.scrollLeft;
});
check("爆炸视图：滚轮能滚到控制条最右端", end <= 1.5, end);

// ── 绘图页：解析设置与操作说明都展开时整页滚动，不把状态栏挤出最小窗口 ──
await page.keyboard.press("Escape");
await page.setViewportSize({ width: 720, height: 500 });
await click("#sidebar button[data-page='plot']");
await click("#plot-help-btn");
await page.locator("#plot-controls button").filter({ hasText: /解析|Parsing/ }).click();
await page.waitForTimeout(200);
const plot = await page.evaluate(() => {
  const s = document.querySelector("#statusbar").getBoundingClientRect(), m = document.querySelector("#plot-main");
  return { status: s.bottom, doc: document.documentElement.scrollHeight, main: m.offsetHeight };
});
check("绘图页展开全部设置：状态栏仍在窗口内，图留有高度", plot.status <= 500.5 && plot.doc <= 500 && plot.main >= 140, plot);

// ── 打字时浏览器会把终端的输入框滚进视野：页面容器不许被滚走 ──
await click("#sidebar button[data-page='terminal']");
const moved = await page.evaluate(() => {
  const t = document.querySelector("#page-terminal");
  t.appendChild(Object.assign(document.createElement("div"), { style: "flex:none;height:2000px" }));
  t.scrollTop = 50;
  const top = t.scrollTop;
  t.lastElementChild.remove();
  return top;
});
check("终端页容器滚不走", moved === 0, moved);

// ── 收发区内容不足一屏时点一下也能得到焦点（翻页键才归它）──
await click("#sidebar button[data-page='logview']");
await click("#clear-log");
await page.click("#log-view", { position: { x: 60, y: 30 } });
check("点收发区后焦点在收发区", (await page.evaluate(() => document.activeElement.id)) === "log-view");

// ── 手机横屏：日志至少五行，「发送」点得到 ──
const UA = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Mobile Safari/537.36";
for (const [w, h] of [[844, 390], [740, 360], [667, 375], [640, 360]]) {
  const phone = await browser.newPage({ viewport: { width: w, height: h }, userAgent: UA, hasTouch: true, isMobile: true });
  await phone.goto(`http://127.0.0.1:${server.address().port}/`);
  await phone.waitForFunction(() => window.__MAXCOM_READY__ === true, null, { timeout: 20000 });
  await phone.evaluate(() => document.querySelector("#connect-btn").click());
  await phone.waitForTimeout(1200);
  const r = await phone.evaluate(() => {
    const box = (q) => document.querySelector(q).getBoundingClientRect();
    const b = box("#send-btn"), hit = document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2);
    return { mobile: document.documentElement.dataset.platform, lines: box("#log-view").height / box("#log-view .log-line").height, hit: !!hit?.closest("#send-btn"), over: document.documentElement.scrollWidth - innerWidth };
  });
  check(`手机横屏 ${w}×${h}：日志 ${r.lines.toFixed(1)} 行，「发送」点得到`, r.mobile === "mobile" && r.lines >= 5 && r.hit && r.over <= 0, r);
  await phone.close();
}

// ── 手机竖屏：查找栏整个露在页面里 ──
const tall = await browser.newPage({ viewport: { width: 390, height: 844 }, userAgent: UA, hasTouch: true, isMobile: true });
await tall.goto(`http://127.0.0.1:${server.address().port}/`);
await tall.waitForFunction(() => window.__MAXCOM_READY__ === true, null, { timeout: 20000 });
for (const [id, bar] of [["logview", "#find-bar"], ["terminal", "#term-find"]]) {
  await tall.evaluate((p) => document.querySelector(`#sidebar button[data-page='${p}']`).click(), id);
  if (id === "logview") await tall.keyboard.press("Control+f");
  const r = await tall.evaluate((s) => [...document.querySelectorAll(`${s} input, ${s} button`)].map((e) => e.getBoundingClientRect()).every((b) => b.width > 20 && b.left >= 0 && b.right <= innerWidth), bar);
  check(`手机竖屏 ${bar}：输入框与按钮都在屏内`, r);
  // 计数贴在输入框里的右端，窄了也不许盖到旁边的按钮
  const c = await tall.evaluate((s) => { const i = document.querySelector(`${s} input`).getBoundingClientRect(), n = document.querySelector(`${s} [id$=find-count]`).getBoundingClientRect(); return [n.left - i.left, i.right - n.right]; }, bar);
  check(`手机竖屏 ${bar}：计数在输入框里`, c.every((v) => v >= 0), c);
}
await tall.waitForFunction(() => !document.querySelector("#splash"));
// 侧栏面板打开时浮在日志区上方，发送区不被挤走；烧录页的控件不伸出卡片
await tall.keyboard.press("Escape");
for (const [w, h] of [[390, 844], [360, 640], [844, 390], [768, 1024]]) {
  await tall.setViewportSize({ width: w, height: h });
  await tall.evaluate(() => { document.querySelector("#sidebar button[data-page='logview']").click(); for (const b of ["#toggle-rules", "#toggle-multistr"]) document.querySelector(b).click(); });
  await tall.waitForTimeout(100);
  const r = await tall.evaluate(() => {
    const box = (s) => document.querySelector(s).getBoundingClientRect(), b = box("#send-btn"), n = box("#multistr-panel");
    const hit = document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2);
    return { hit: !!hit?.closest("#send-btn"), panel: [n.left, n.top, n.right, n.height].map(Math.round), doc: document.documentElement.scrollWidth };
  });
  check(`手机 ${w}×${h} 打开两个侧栏面板：「发送」点得到，面板在屏内`, r.hit && r.panel[0] >= 0 && r.panel[2] <= w && r.panel[3] >= 80 && r.doc <= w, r);
  await tall.evaluate(() => { for (const b of ["#toggle-rules", "#toggle-multistr"]) document.querySelector(b).click(); document.querySelector("#sidebar button[data-page='flash']").click(); });
  const over = await tall.evaluate(() => [...document.querySelectorAll(".flash-field")].filter((f) => [...f.children].some((c) => c.getBoundingClientRect().right > f.getBoundingClientRect().right + 1)).length);
  if (w === 360) {
    const lines = await tall.evaluate(() => { document.querySelector("#sidebar button[data-page='logview']").click(); const v = document.querySelector("#log-view"); return v.clientHeight / parseFloat(getComputedStyle(v).lineHeight); });
    check(`手机竖屏 ${w}×${h}：日志 ${lines.toFixed(1)} 行`, lines >= 5, lines);
  }
  check(`手机 ${w}×${h} 烧录页控件不伸出卡片`, over === 0, over);
}
await tall.close();

await browser.close();
server.close();
console.log(`\n结果: ${pass} 过, ${fail} 挂`);
process.exit(fail ? 1 : 0);
