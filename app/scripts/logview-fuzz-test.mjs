// 随机操作回归（真实浏览器）：对收发页随机做「来数据 / 续接 / 过滤 / 查找 / HEX / 清空 / 切页面 /
// 换容器 / 改宽高字号 / 选中 / 滚动…」，每步都与一个极简模型对账：
//   · 每行恰好出现一次、顺序正确、内容一致（已挂载的页必须一行不缺）；
//   · 视口内没有空白；DOM 行数有上限；
//   · 跟随态必在真正的底部，看得见最后一行；
//   · 手动态下，非滚动操作不得移动正在读的那一行；选中态下选区不受数据影响；
//   · 命中集 = 按显示内容逐行匹配的结果；
//   · 行数有上限（多数种子注入很小的上限，频繁丢弃旧行）：丢的必是最旧的、留够上限、累计行号不变，
//     读着的行 / 选中的行不因丢弃而移动，正好丢到读着的行时停在新的最顶部。
// 种子固定、可复现：SEED=<n> STEPS=<n> node scripts/logview-fuzz-test.mjs 只跑一个种子。
import { launch, openKit } from "./logview-harness.mjs";

/** 页内执行体（自包含，可整段搬进别的浏览器跑） */
export async function fuzz({ seed, steps }) {
  let s = seed >>> 0;
  const rnd = () => {
    s = (s + 0x6d2b79f5) >>> 0;
    let x = Math.imul(s ^ (s >>> 15), 1 | s);
    x = (x + Math.imul(x ^ (x >>> 7), 61 | x)) ^ x;
    return ((x ^ (x >>> 14)) >>> 0) / 4294967296;
  };
  const int = (a, b) => a + Math.floor(rnd() * (b - a + 1));
  const pick = (a) => a[int(0, a.length - 1)];
  const K = window.kit;
  const limit = [300, 1000, Infinity][seed % 3];
  K.fresh({ w: 860, h: 560, maxRows: limit });

  // ── 模型 ──
  const m = { rows: [], open: -1, filter: null, find: null, hex: false, rpp: 500, hidden: false, sel: null, cut: 0 };
  // 视口内的行；row 换算成 m.rows 的下标
  const seenRows = () => K.seen().map((x) => ({ ...x, row: x.row - m.cut }));
  const selTop = () => getSelection().rangeCount && getSelection().getRangeAt(0).getBoundingClientRect().top;
  /** 产品丢了多少行，模型照样从最前面去掉 */
  const syncCut = () => {
    const n = K.page.droppedCount - m.cut;
    if (n < 0 || n > m.rows.length) fail("丢弃行数不合理", { n, have: m.rows.length });
    m.rows.splice(0, n);
    m.cut += n;
    if (m.open >= 0 && (m.open -= n) < 0) fail("未结束的行被丢弃");
    if (K.page.lineCount !== m.rows.length) fail("行数与模型不符", { have: K.page.lineCount, want: m.rows.length });
    if (n && m.rows.length < limit) fail("丢得太多", { left: m.rows.length, limit });
    if (["data", "burst", "flood"].includes(name)) {
      const most = m.sel ? 2 * limit : limit + Math.max(limit * 0.05, m.rpp);
      if (m.rows.length > most) fail("超出行数上限", { have: m.rows.length, most });
    }
    return n;
  };
  const shown = (r) => (m.hex ? K.hex(r) || "log.empty" : r);
  const vis = (r) => !m.filter || m.filter.test(r);
  const hit = (r) => !!m.find && vis(r) && m.find.test(m.hex ? K.hex(r) : r);
  const words = ["temp=23.5", "[ERR] timeout", "WARN low", "ok", "speed 1200rpm", "\t tab", "中文温度", "0x1F 0x2A"];
  const body = () => {
    const k = rnd();
    if (k < 0.05) return "";
    if (k < 0.08) return "multi\nline\nentry";
    let t = "";
    const n = k < 0.75 ? int(1, 4) : k < 0.97 ? int(8, 30) : int(80, 200);
    for (let i = 0; i < n; i++) t += pick(words) + " ";
    return t;
  };
  const feed = (n, partialTail) => {
    const items = [];
    for (let i = 0; i < n; i++) {
      const partial = i === n - 1 && partialTail;
      const text = m.open >= 0 ? " +" + body().slice(0, 60) : `#${K.n++} ` + body();
      if (m.open >= 0) m.rows[m.open] += text;
      else m.rows.push(text);
      m.open = partial ? (m.open >= 0 ? m.open : m.rows.length - 1) : -1;
      items.push(K.item(text, partial));
    }
    K.append(items);
  };

  const readTop = () => {
    const x = K.seen().find((r) => r.bottom > 6); // 只在 4px 内边距里露个边的不算
    return x ? { row: x.row, top: x.top, bottom: x.bottom } : null; // 累计行号，丢弃前后可比
  };
  let step = 0;
  let name = "";
  const fail = (what, info) => {
    throw new Error(`seed ${seed} step ${step} [${name}] ${what} ${JSON.stringify(info ?? "").slice(0, 400)}`);
  };

  const check = () => {
    const v = K.view;
    const lines = K.lines();
    const note = v.querySelector(".log-cut");
    if (!!note !== m.cut > 0 || (note && (v.firstElementChild !== note || !note.textContent.includes(m.cut.toLocaleString("en-US"))))) {
      fail("丢弃说明不符", { cut: m.cut, note: note?.textContent });
    }
    // DOM 有界：视口 + 前后各 2 页 + 视口两端各占的不满页
    const bound = m.rpp * 6 + 60;
    if (lines.length > bound) fail("DOM 行数超限", { n: lines.length, bound });
    let prev = -1;
    for (const e of lines) {
      const row = +e.dataset.row - m.cut;
      if (row < 0) fail("已丢弃的行仍在 DOM", { row });
      if (row <= prev) fail("行重复或乱序", { prev, row });
      prev = row;
      if (m.sel) continue; // 暂停期间 DOM 允许落后于模型
      const text = e.querySelector(".log-content").textContent;
      if (row >= m.rows.length || text !== shown(m.rows[row])) fail("行内容与模型不符", { row, text, want: m.rows[row] });
      if (!vis(m.rows[row])) fail("被过滤的行仍在 DOM", { row });
      if (e.classList.contains("find-hit") !== hit(m.rows[row])) fail("命中高亮不符", { row, text });
    }
    if (!m.sel) {
      for (const c of v.children) {
        if (c === note || !c.children.length) continue;
        const ci = +c.dataset.chunk;
        let want = 0;
        for (let i = ci * m.rpp; i < Math.min(m.rows.length, (ci + 1) * m.rpp); i++) if (vis(m.rows[i])) want++;
        if (c.children.length !== want) fail("已挂载的页缺行", { ci, have: c.children.length, want });
      }
      if (m.find) {
        const want = [];
        m.rows.forEach((r, i) => hit(r) && want.push(i));
        const got = [...K.page.findMatches];
        if (got.join() !== want.join()) fail("命中集不符", { got: got.length, want: want.length });
        if (want.length ? !(K.page.findCurrent >= 0 && K.page.findCurrent < want.length) : K.page.findCurrent !== -1) fail("当前命中序号越界", { cur: K.page.findCurrent });
      }
    }
    if (m.hidden) return;
    const seen = seenRows();
    const visible = [];
    m.rows.forEach((r, i) => vis(r) && visible.push(i));
    if (!m.sel) {
      if (visible.length && !seen.length) fail("视口空白", { top: v.scrollTop, sh: v.scrollHeight, rows: visible.length });
      if (seen.length) {
        const at = visible.indexOf(seen[0].row);
        seen.forEach((x, i) => {
          if (x.row !== visible[at + i]) fail("视口内缺行", { row: x.row, want: visible[at + i] });
          if (i && Math.abs(x.top - seen[i - 1].bottom) > 1.5) fail("视口内行间有空隙", { row: x.row });
        });
        const lastSeen = seen[seen.length - 1];
        const noteEnd = note ? note.getBoundingClientRect().bottom - v.getBoundingClientRect().top : 0;
        if (seen[0].top > Math.max(6, noteEnd + 1)) fail("视口上方空白", { ...seen[0], noteEnd });
        if (lastSeen.bottom < v.clientHeight - 6 && lastSeen.row !== visible[visible.length - 1]) fail("视口下方空白", lastSeen);
        if (K.auto.checked) {
          if (K.gap() > 1.5) fail("跟随态不在底部", { gap: K.gap() });
          if (lastSeen.row !== visible[visible.length - 1]) fail("跟随态看不到末行", { lastSeen, want: visible[visible.length - 1] });
        }
      }
    }
  };

  // ── 操作（scrolls：本来就会动视口）──
  const show = async (resync) => {
    m.hidden = false;
    K.host.style.display = "flex";
    if (resync) K.page.resync();
  };
  const ops = {
    data: [30, () => feed(int(1, 12), rnd() < 0.3)],
    burst: [6, () => feed(int(1, m.rpp * 7), rnd() < 0.3)],
    flood: [2, () => { for (let i = int(3, 12); i > 0; i--) feed(int(1, 200), rnd() < 0.2); }],
    newLink: [2, () => { K.page.closeOpenRow(); m.open = -1; }],
    follow: [6, () => K.follow(!K.auto.checked), 1],
    jump: [8, () => { K.auto.checked && K.follow(false); K.view.scrollTop = rnd() * K.view.scrollHeight; }, 1],
    wheelUp: [6, () => K.wheel(-int(20, 4000)), 1],
    wheelDown: [6, () => K.wheel(int(20, 4000)), 1],
    filter: [4, () => { const p = pick(["", "ERR", "WARN|ok", "^#\\d*7\\b", "nomatch", "[bad"]); K.page.setQuickFilter(p); m.filter = p ? (p === "[bad" ? { test: (x) => x.includes(p) } : new RegExp(p)) : null; }],
    find: [5, () => { const p = pick(["", "err", "(ERR|WARN)\\]?", "k", "4\\d", "a*", "^#1"]); K.page.setFind(p); m.find = p ? { test: (x) => new RegExp(p, "i").test(x) } : null; }],
    findStep: [5, () => K.page.findStep(pick([1, -1])), 1],
    hex: [2, () => { m.hex = !m.hex; K.page.setHexDisplay(m.hex); }],
    ts: [2, () => { K.ts = pick(["none", "relative", "delta", "absolute"]); K.page.setTsMode(); }],
    dir: [1, () => K.page.setDirMark(rnd() < 0.5)],
    clear: [1, () => { K.page.clear(); m.rows = []; m.open = -1; m.cut = 0; }, 1],
    hide: [5, () => { if (m.hidden) return; m.hidden = true; K.host.style.display = "none"; }],
    show: [5, () => m.hidden && show(rnd() < 0.7)],
    width: [4, () => (K.host.style.width = int(260, 940) + "px")],
    height: [3, () => (K.host.style.height = int(90, 700) + "px")],
    font: [2, () => { document.documentElement.style.setProperty("--log-size", pick([10, 12.5, 16, 21]) + "px"); K.page.refreshRowHeight(); }],
    gutter: [2, () => K.wrap.classList.toggle("has-find")],
    rowsPerPage: [2, () => { m.rpp = pick([50, 80, 200]); K.page.setRowsPerPage(m.rpp); }],
    // 换容器 = 进出爆炸视图（main 摆好后同样调 resync）
    move: [3, () => { (K.host.parentNode === K.home ? K.tile : K.home).appendChild(K.host); K.page.resync(); }],
    select: [4, () => {
      if (m.hidden || m.sel) return;
      const ls = K.seen(); // 累计行号，与 data-row 一致
      if (ls.length < 2) return;
      const el = (r) => K.view.querySelector(`[data-row="${r.row}"]`);
      const a = el(ls[Math.floor(ls.length / 3)]);
      const b = el(ls[Math.floor((ls.length * 2) / 3)]);
      getSelection().setBaseAndExtent(a, 0, b, b.childNodes.length);
      m.sel = getSelection().toString();
    }],
    deselect: [6, () => { if (m.sel) { getSelection().removeAllRanges(); m.sel = null; } }],
  };
  // 选中期间只做不会拆掉选区的事
  const whileSelected = ["data", "burst", "flood", "deselect", "newLink", "height"];
  const total = Object.values(ops).reduce((a, o) => a + o[0], 0);

  document.documentElement.style.removeProperty("--log-size");
  m.rpp = 50;
  K.page.setRowsPerPage(50);
  for (step = 1; step <= steps; step++) {
    let r = rnd() * total;
    name = Object.keys(ops).find((k) => (r -= ops[k][0]) < 0);
    if (m.sel && !whileSelected.includes(name)) name = pick(["data", "burst", "flood", "deselect"]);
    const before = m.hidden ? null : readTop();
    const at = m.sel ? selTop() : 0;
    const had = m.rows.length;
    const followed = K.auto.checked;
    const wasHidden = m.hidden;
    ops[name][1]();
    await K.frames();
    // 选区一直留着，积压超过两倍上限才会放弃它
    if (m.sel && m.rows.length > 2 * limit && getSelection().isCollapsed) m.sel = null;
    const dropped = name === "clear" ? 0 : syncCut();
    check();
    if (m.sel && getSelection().toString() !== m.sel) fail("选区被数据流改动", { had, now: m.rows.length, dropped });
    if (m.sel && at && name !== "height" && name !== "select" && Math.abs(selTop() - at) > 1.5) fail("选中的内容移动了", { at, now: selTop(), dropped });
    // 手动态：不是滚动操作，视口顶部那一行必须原地不动
    if (!followed && !K.auto.checked && before && !m.hidden && !wasHidden && !ops[name][2]) {
      const now = readTop();
      if (before.row < m.cut && K.view.scrollTop > 1) fail("读着的行被丢弃后没有停在最顶部", { before, cut: m.cut, top: K.view.scrollTop });
      const end = m.cut + m.rows.length;
      let want = Math.max(before.row, m.cut);
      while (want < end && !vis(m.rows[want - m.cut])) want++;
      const pinned = K.view.scrollTop <= 0 || K.gap() <= 1.5; // 到头了，放不回原处
      if (want < end && now && !pinned) {
        // 该看的行就在原来的位置上便不算跑：上一行可能因亚像素取整、或顶部说明行让出位置而露出一截
        const kept = K.seen().find((r) => r.row === want);
        if (now.row !== want && !(kept && Math.abs(kept.top - before.top) <= 1.5)) fail("阅读位置跑了", { before, now, want });
        if (want === before.row && ["data", "burst", "flood"].includes(name) && Math.abs(now.top - before.top) > 1.5) fail("阅读位置漂移", { before, now });
      }
    }
    // 隐藏再显示：同样按行还原
    if (name === "hide" && !wasHidden) m.reading = followed ? null : before;
    if (name === "show" && wasHidden && m.reading && !K.auto.checked && !m.moved) {
      const now = readTop();
      const kept = m.rows[m.reading.row - m.cut];
      if (now && kept !== undefined && vis(kept) && now.row !== m.reading.row && K.gap() > 1.5 && K.view.scrollTop > 0) fail("切回来阅读位置变了", { was: m.reading, now });
    }
    if (m.hidden) m.moved = (wasHidden && m.moved) || !["data", "burst", "flood", "hide", "newLink"].includes(name);
    else m.moved = false;
  }

  // ── 收尾：从头滚到尾，每个可见行恰好看到一次 ──
  name = "sweep";
  getSelection().removeAllRanges();
  m.sel = null;
  if (m.hidden) show(true);
  K.host.style.width = "860px";
  K.host.style.height = "560px";
  await K.frames();
  await K.frames();
  syncCut(); // 放开选区会把积压的行一次丢掉
  check();
  K.follow(false);
  const want = [];
  m.rows.forEach((r, i) => vis(r) && want.push(i));
  if (want.length > 6000) return { rows: m.rows.length, swept: false };
  const got = (await K.sweep()).map((x) => x - m.cut);
  if (got.join() !== want.join()) fail("整卷翻阅与模型不符", { got: got.length, want: want.length, miss: want.filter((x) => !got.includes(x)).slice(0, 10) });
  return { rows: m.rows.length, swept: true };
}

if (process.argv[1]?.endsWith("logview-fuzz-test.mjs")) {
  const browser = await launch("收发页随机操作回归");
  const { page, errors } = await openKit(browser);
  const one = process.env.SEED !== undefined;
  const seeds = one ? [Number(process.env.SEED)] : [1, 2, 3, 4, 5];
  const steps = Number(process.env.STEPS) || 120;
  let bad = 0;
  for (const seed of seeds) {
    const r = await page.evaluate(fuzz, { seed, steps }).catch((e) => ({ err: e.message.split("\n")[0] }));
    if (r.err) bad++;
    console.log(r.err ? `✗ ${r.err}` : `✓ 种子 ${seed}：${steps} 步，${r.rows} 行，不变量全部成立`);
  }
  if (errors.length) {
    bad++;
    for (const e of errors.slice(0, 3)) console.log("✗ 页面异常 " + e);
  }
  await browser.close();
  console.log(`\n结果: ${seeds.length - bad} 过, ${bad} 挂`);
  process.exit(bad ? 1 : 0);
}
