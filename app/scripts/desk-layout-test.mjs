// 新界面的排版（真实浏览器）：各画面 × 三种窗口 × 中英文，展开右栏所有分组，设置、计算工具、平铺、
// 8 种连接类型、23 套配色。要求不裁字、不重叠、不出窗口，「连接」「发送」始终点得到。
//   SHOT=目录 node scripts/desk-layout-test.mjs   同时存下每一张画面
import { check, cur, startApp, sleep } from "./app-harness.mjs";

const SIZES = [[1280, 820], [960, 640], [720, 500]];
const VIEWS = ["logview", "terminal", "plot", "protocol", "flash"];
const app = await startApp("新界面排版回归");
const shot = async (page, name) => process.env.SHOT && page.screenshot({ path: `${process.env.SHOT}/${name}.png` });

/** 可见控件里：文字被裁掉的、伸出窗口的、互相压住的。top：盖在最上面的那一层，给了就只查它 */
const audit = (page, top) => page.evaluate((top) => {
  const root = (top && document.querySelector(top)) || document.body;
  const shown = (e) => e.checkVisibility({ visibilityProperty: true, opacityProperty: true }) && e.getClientRects().length > 0;
  const name = (e) => `${e.tagName.toLowerCase()}${e.id ? "#" + e.id : ""}.${String(e.className?.baseVal ?? e.className).split(" ").join(".")} "${(e.textContent || e.value || "").trim().slice(0, 18)}"`;
  /** 被可滚动 / 裁剪的祖先切掉之后还露着的部分 */
  const seen = (e) => {
    const r = e.getBoundingClientRect();
    let b = { l: r.left, t: r.top, r: r.right, b: r.bottom, scroll: false };
    for (let p = e.parentElement; p && p !== document.documentElement; p = p.parentElement) {
      const cs = getComputedStyle(p);
      if (cs.overflowX === "visible" && cs.overflowY === "visible") continue;
      const q = p.getBoundingClientRect();
      if (/auto|scroll/.test(cs.overflowX + cs.overflowY)) b.scroll = true;
      b = { ...b, l: Math.max(b.l, q.left), t: Math.max(b.t, q.top), r: Math.min(b.r, q.right), b: Math.min(b.b, q.bottom) };
    }
    return { ...b, full: r };
  };
  const all = [...root.querySelectorAll("*")].filter((e) => shown(e) && !e.closest("svg, .uplot, .xterm, #log-view, .sr, .katex, option, optgroup"));
  // 单行省略号是给「内容长度由用户或设备决定」的地方留的
  const free = "#conn-label, #d-name, #d-msg2 *, .f-port .dd-label, .f-usb .dd-label, .f-hid .dd-label, .f-probe .dd-label, .f-iface .dd-label, #flash-probe-dd *, .tab-label, .tab-to, .plot-tag, .ch-name, .d-last *, code.raw, .mb-r .res, .res *, .proto-result, output, input, textarea, .sum, .tl-name";
  const cut = all.filter((e) => {
    if (e.matches(free) || ![...e.childNodes].some((n) => n.nodeType === 3 && n.data.trim())) return false;
    if (e.scrollWidth > e.clientWidth + 1 && !["visible", ""].includes(getComputedStyle(e).overflowX) && getComputedStyle(e).display !== "inline") return true;
    const range = document.createRange();
    range.selectNodeContents(e);
    const t = range.getBoundingClientRect();
    // 文字比按钮本身宽，或画到了一行的外面（被后面的控件盖住 / 被栏边切掉）
    const btn = e.closest("button");
    if (btn) {
      const b = btn.getBoundingClientRect();
      return t.left < b.left - 0.5 || t.right > b.right + 0.5 || t.height > b.height + 1;
    }
    const s = seen(e);
    if (t.right > s.r + 1 && !s.scroll) return true;
    const next = e.nextElementSibling;
    if (!next || !shown(next)) return false;
    const n = next.getBoundingClientRect();
    return Math.min(t.bottom, n.bottom) - Math.max(t.top, n.top) > 3 && t.right > n.left + 1 && t.left < n.left && getComputedStyle(next).position !== "absolute";
  }).map(name);
  const ctl = all.filter((e) => e.matches("button, input, select, textarea") && !e.closest(".dd-popup, .tgl") && !e.matches(".theme-card, [type=color], .bit"));
  const out = [], over = [];
  const box = ctl.map((e) => [e, seen(e)]);
  for (const [e, b] of box) {
    if (!b.scroll && (b.full.right > innerWidth + 0.5 || b.full.bottom > innerHeight + 0.5 || b.full.left < -0.5)) out.push(name(e));
    if (b.r - b.l < b.full.width - 1 && b.r > b.l && b.b > b.t) out.push("裁 " + name(e));
    if (!b.scroll && b.b - b.t < b.full.height - 1) out.push("裁 " + name(e));
  }
  for (let i = 0; i < box.length; i++) for (let j = i + 1; j < box.length; j++) {
    const [a, p] = box[i], [c, q] = box[j];
    if (a.contains(c) || c.contains(a) || (a.closest(".box, .dd") && a.closest(".box, .dd") === c.closest(".box, .dd"))) continue;
    if (!top && !!a.closest(".d-top") !== !!c.closest(".d-top") && (a.closest(".tb-bg") || c.closest(".tb-bg"))) continue;
    const w = Math.min(p.r, q.r) - Math.max(p.l, q.l), h = Math.min(p.b, q.b) - Math.max(p.t, q.t);
    if (w > 1.5 && h > 1.5) over.push(name(a) + " × " + name(c)); // 相连的按钮共用 1px 的边
  }
  // 标题行右端的按钮不能盖住会话那一段
  return { cut: [...new Set(cut)], out: [...new Set(out)], over, doc: [document.documentElement.scrollWidth - innerWidth, document.documentElement.scrollHeight - innerHeight] };
}, top);
/** 只留下有问题的几项，失败时好读 */
const brief = (list) => list.slice(0, 12).map((x) => x.map((a) => (a?.cut ? Object.fromEntries(Object.entries(a).filter(([k, v]) => (k === "doc" ? v[0] > 0 || v[1] > 0 : v.length))) : a)));
const clean = (a) => !a.cut.length && !a.out.length && !a.over.length && a.doc[0] <= 0 && a.doc[1] <= 0;
/** 点得到：控件中心最上面那层就是它自己 */
const hit = (page, ...sels) => page.evaluate((sels) => sels.every((s) => {
  const e = [...document.querySelectorAll(s)].find((x) => x.checkVisibility()), r = e?.getBoundingClientRect();
  return !!r && e.contains(document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2));
}), sels);
const expandAll = (page) => page.evaluate((s) => {
  for (const h of document.querySelectorAll(s + ".sec .sec-h")) if (h.checkVisibility() && !h.closest(".sec").querySelector(".sec-b").checkVisibility()) h.click();
}, cur(""));

// ── 各画面 × 窗口 × 语言 ──
await Promise.all(["zh", "en"].map(async (lang) => {
  for (const [w, h] of SIZES) {
    const tag = `${lang}-${w}`;
    const page = await app.open({ lang, size: [w, h] });
    const slim = w < 860;
    const bad = [];
    await page.click(cur("#connect-btn"));
    await sleep(1200);
    await page.evaluate(() => window.__MAXCOM_PLOT_PROBE__.feed(2600));
    const go = async (id) => {
      if (slim) await page.click("#d-left");
      await page.click(cur(`[data-page=${id}]`));
      await sleep(160);
    };
    for (const id of VIEWS) {
      await go(id);
      const a = await audit(page);
      if (!clean(a) || !(await hit(page, "#connect-btn", "#send-btn"))) bad.push([id, a]);
      await shot(page, `${tag}-${id}`);
      // 右栏全部展开
      const open = await page.isVisible(cur(".d-right"));
      if (!open) await page.click("#d-params");
      await sleep(80);
      await expandAll(page);
      await sleep(80);
      const b = await audit(page, slim ? cur(".d-right") : undefined);
      if (!clean(b)) bad.push([`${id} 右栏`, b]);
      await shot(page, `${tag}-${id}-r`);
      if (!open || slim) await page.click("#d-params");
      await sleep(60);
    }
    if (slim) {
      await page.click("#d-left");
      await sleep(100);
      const a = await audit(page, cur(".d-left, .d-conn"));
      if (!clean(a)) bad.push(["左栏", a]);
      await shot(page, `${tag}-left`);
      await page.click("#d-left");
    }
    // 设置五页
    await go("settings");
    for (const tab of await page.$$eval("body > #page-settings .tabs button", (l) => l.map((b) => b.dataset.tab))) {
      await page.click(`body > #page-settings [data-tab=${tab}]`);
      await sleep(80);
      const a = await audit(page, "body > #page-settings");
      if (!clean(a)) bad.push([`设置 ${tab}`, a]);
      await shot(page, `${tag}-set-${tab}`);
    }
    await page.click("#d-settings-x");
    // 计算工具逐个
    await go("tools");
    const tools = await page.$$eval("body > #page-tools [data-tool]", (l) => l.map((b) => b.dataset.tool));
    for (const tool of tools) {
      await page.click(`body > #page-tools [data-tool="${tool}"]`);
      await sleep(40);
      const a = await audit(page, "body > #page-tools");
      if (!clean(a)) bad.push([`工具 ${tool}`, a]);
      if (w === 960) await shot(page, `${tag}-tool-${tool}`);
    }
    check(`${lang} ${w}×${h}：五个画面、展开的右栏、设置、${tools.length} 个计算工具都不裁字、不重叠、不出窗口`, tools.length > 25 && !bad.length, brief(bad));
    await page.context().close();
  }
}));

// ── 8 种连接类型 ──
await Promise.all(["zh", "en"].map(async (lang) => {
  const bad = [];
  let n = 0;
  for (const [w, h] of SIZES) {
    const page = await app.open({ lang, size: [w, h] });
    if (w < 860) await page.click("#d-left");
    await page.click(cur(".f-kind .dd-face"));
    n = await page.locator(".dd-popup:not(.hidden) .dd-item").count();
    await page.keyboard.press("Escape");
    for (let i = 0; i < n; i++) {
      await page.click(cur(".f-kind .dd-face"));
      await page.locator(".dd-popup:not(.hidden) .dd-item").nth(i).click();
      await sleep(60);
      const a = await audit(page, w < 860 ? cur(".d-conn") : undefined);
      if (!clean(a) || !(await hit(page, "#connect-btn", ...(w < 860 ? [] : ["#send-btn"])))) bad.push([w, i, a]);
      await shot(page, `${lang}-${w}-conn${i}`);
    }
    await page.context().close();
  }
  check(`${lang}：${n} 种连接方式在三种窗口下参数都放得下，「连接」「发送」点得到`, n === 8 && !bad.length, brief(bad));
}));

// ── 平铺：2 / 4 / 6 个会话 ──
{
  const bad = [];
  for (const [w, h] of SIZES) for (const n of [2, 4, 6]) {
    const page = await app.open({ size: [w, h] });
    for (let i = 0; i < n; i++) {
      if (i) await page.evaluate(() => document.getElementById("tab-new").click());
      if (i < n - 1) await page.click(cur("#connect-btn"));
      await sleep(80);
    }
    if (w < 860 && !(await page.isVisible("#d-tile"))) await page.click("#d-left");
    await page.click("#d-tile");
    await sleep(300);
    const a = await audit(page);
    const tiles = await page.evaluate(() => [...document.querySelectorAll("#explode-grid .tile")].map((t) => {
      const b = t.getBoundingClientRect(), s = t.querySelector("#send-btn").getBoundingClientRect(), l = t.querySelector("#log-view").getBoundingClientRect(), i = t.querySelector("#send-input").getBoundingClientRect();
      return { send: s.width > 20 && s.right <= b.right + 0.5 && s.bottom <= b.bottom + 0.5, log: Math.round(l.height), input: Math.round(i.width) };
    }));
    if (tiles.length !== n || tiles.some((t) => !t.send || t.log < 40 || t.input < 40) || a.cut.length || a.out.length || a.doc[0] > 0 || a.doc[1] > 0) bad.push([w, n, tiles, a]);
    await shot(page, `tile-${w}-${n}`);
    await page.context().close();
  }
  check("平铺 2 / 4 / 6 个会话：每格都有日志和完整的发送条", !bad.length, brief(bad));
}

// ── 日志行数 ──
{
  const page = await app.open();
  const r = await page.evaluate(() => {
    const v = document.querySelector("#log-view"), cs = getComputedStyle(v);
    return Math.floor((v.clientHeight - parseFloat(cs.paddingTop) - parseFloat(cs.paddingBottom)) / parseFloat(cs.lineHeight));
  });
  check(`1280×820 一屏 ${r} 行日志（不少于 47）`, r >= 47, r);
  await page.context().close();
}

// ── 23 套配色：看得清 ──
{
  const page = await app.open({ size: [1280, 820] });
  await page.click(cur("#connect-btn"));
  await sleep(2500);
  await page.click(cur("[data-page=plot]"));
  await page.evaluate(() => window.__MAXCOM_PLOT_PROBE__.feed(2600));
  await expandAll(page);
  await page.click("#theme-btn");
  const themes = await page.$$eval("#theme-pop [data-theme-value]", (l) => l.map((b) => b.dataset.themeValue).filter((v) => v !== "system"));
  const bad = [];
  for (const id of themes) {
    await page.click(`#theme-pop [data-theme-value="${id}"]`);
    await sleep(120);
    const low = await page.evaluate(() => {
      const cv = Object.assign(document.createElement("canvas"), { width: 1, height: 1 }).getContext("2d", { willReadFrequently: true });
      const over = (c, base) => { cv.fillStyle = `rgb(${base})`; cv.fillRect(0, 0, 1, 1); cv.fillStyle = c; cv.fillRect(0, 0, 1, 1); return [...cv.getImageData(0, 0, 1, 1).data].slice(0, 3); };
      const lum = (c) => { const [r, g, b] = c.map((v) => ((v /= 255) <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4)); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
      const res = {}, root = getComputedStyle(document.documentElement);
      for (const e of document.querySelectorAll("body *")) {
        if (e.closest("#theme-pop, svg, .uplot, .xterm, option, .sr") || !e.checkVisibility() || e.disabled || e.closest(":disabled, label:has(:disabled)")) continue;
        if (![...e.childNodes].some((n) => n.nodeType === 3 && n.data.trim())) continue;
        const chain = [];
        for (let p = e; p; p = p.parentElement) chain.unshift(p);
        let bg = [0, 0, 0], op = 1;
        for (const p of chain) { const cs = getComputedStyle(p); bg = over(cs.backgroundColor, bg); op *= +cs.opacity; }
        const fg = over(getComputedStyle(e).color, bg), [a, b] = [lum(fg), lum(bg)];
        const k = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
        // 配色本身的前景色就不够（Solarized 浅色），那就和前景色差不多清楚为止
        const [f, d] = [lum(over(root.getPropertyValue("--fg"), bg)), lum(bg)];
        const best = (Math.max(f, d) + 0.05) / (Math.min(f, d) + 0.05);
        if (k < Math.min(4.3, best - 0.05) && op === 1) res[`${e.tagName}.${e.className}#${e.id} "${e.textContent.trim().slice(0, 12)}"`] = +k.toFixed(2);
      }
      return res;
    });
    if (Object.keys(low).length) bad.push([id, low]);
    await shot(page, `theme-${id}`);
  }
  check(`${themes.length} 套配色下文字对比度够`, themes.length === 23 && !bad.length, brief(bad));
  await page.context().close();
}

await app.finish();
