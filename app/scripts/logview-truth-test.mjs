// 回归（真实浏览器）：收发页「收到的每一行都看得见、DOM 有界」的逐项用例。
//
// 都源自真机（WebKitGTK）上量到的故障，根因在共用代码，Chromium 里同样能复现：
//   · 别的页在前面 / 自动滚动关着时，新页只装不卸 → DOM 无限增长，几分钟后整个窗口卡死；
//   · 一批数据跨过分页边界时只填最后一页 → 每 500 行丢几行，突发几百行以上大片空白；
//   · 快捷过滤后各页仍按旧高度撑着 → 明明有命中，视口里一行都没有；
//   · 查找词带捕获组 → 组内容被插进正文；命中计数不随新数据 / 清空更新；
//   · 重连后第一行粘在上一条链路没写完的提示符后面。
// 随机组合见 logview-fuzz-test。
import { launch, openKit } from "./logview-harness.mjs";

let pass = 0, fail = 0;
const check = (name, cond, detail) => {
  console.log((cond ? "✓ " : "✗ ") + name + (cond || detail === undefined ? "" : `  [${JSON.stringify(detail).slice(0, 300)}]`));
  cond ? pass++ : fail++;
};
const browser = await launch("收发页逐项回归");
const { page, errors } = await openKit(browser);
const run = (fn, arg) => page.evaluate(fn, arg);

// ── 1. 跨页与突发：一行不少，跟随态到底 ──
for (const [total, batch] of [[520, 520], [700, 10], [1100, 1100], [1200, 37], [1501, 499], [5000, 5000], [60000, 60000]]) {
  const r = await run(async ([total, batch]) => {
    kit.fresh();
    for (let i = 0; i < total; i += batch) {
      kit.feed(Math.min(batch, total - i));
      if (i % (batch * 10) === 0) await kit.frames();
    }
    await kit.frames();
    const last = kit.texts().at(-1), dom = kit.lines().length, blank = [], perRow = kit.view.scrollHeight / total;
    let seen = null;
    if (total <= 5000) {
      kit.follow(false);
      seen = (await kit.sweep()).length;
    }
    for (const f of [0.1, 0.3, 0.5, 0.7, 0.9]) {
      kit.view.scrollTop = kit.view.scrollHeight * f;
      await kit.frames();
      if (!kit.texts().length) blank.push(f);
    }
    return { last, dom, seen, blank, perRow };
  }, [total, batch]);
  check(
    `每批 ${batch} 行、共 ${total} 行：停在最后一行，逐屏翻阅一行不少，DOM ${r.dom} 行`,
    r.last === `line ${total - 1}` && r.dom <= 2000 && (r.seen === null || r.seen === total) && !r.blank.length && Math.abs(r.perRow - 19) < 0.1, r,
  );
}

// ── 2. DOM 有界：视图不可见 / 停在顶部读旧行 ──
let r = await run(async () => {
  kit.fresh();
  kit.feed(300);
  await kit.frames();
  kit.host.style.display = "none";
  let max = 0;
  for (let i = 0; i < 300; i++) {
    kit.feed(100);
    if (i % 20 === 0) await kit.frames();
    max = Math.max(max, kit.lines().length);
  }
  kit.host.style.display = "flex";
  kit.page.resync();
  await kit.frames();
  return { max, last: kit.texts().at(-1), want: `line ${kit.n - 1}`, gap: kit.gap() };
});
check(`不可见期间来 30000 行：DOM 至多 ${r.max} 行，切回来在最后一行`, r.max <= 1500 && r.last === r.want && r.gap <= 1.5, r);
r = await run(async () => {
  kit.fresh();
  kit.feed(300);
  kit.follow(false);
  kit.view.scrollTop = 1000;
  await kit.frames();
  const before = kit.seen()[0];
  let max = 0;
  for (let i = 0; i < 300; i++) {
    kit.feed(100);
    if (i % 20 === 0) await kit.frames();
    max = Math.max(max, kit.lines().length);
  }
  return { max, before, after: kit.seen()[0] };
});
check(`关着自动滚动来 30000 行：DOM 至多 ${r.max} 行，读着的那一行原地不动`, r.max <= 1500 && JSON.stringify(r.before) === JSON.stringify(r.after), r);

// ── 3. 新行只追加，不重建已有的行（HEX 视图每批重建整页是卡死的另一半原因）──
r = await run(async () => {
  kit.fresh();
  kit.page.setHexDisplay(true);
  kit.feed(200);
  const old = kit.lines();
  kit.append([kit.item("half ", true)]);
  kit.append([kit.item("line", false)]);
  kit.feed(5);
  await kit.frames();
  const now = kit.lines();
  return { kept: old.every((e, i) => e === now[i]), spacing: getComputedStyle(kit.view.querySelector(".log-hex")).letterSpacing, joined: now[200].textContent };
});
check("来新数据不重建已有行", r.kept);
check("HEX 行没有 letter-spacing（WebKitGTK 上布局慢 7 倍）", r.spacing === "normal", r.spacing);
check("续接行就地更新", r.joined === "68 61 6C 66 20 6C 69 6E 65", r.joined);

// 低速串口：引擎在续接时可能认出跨批的关键词，连已经显示的前缀也要改色。
r = await run(async () => {
  kit.fresh();
  kit.append([kit.item("before"), { ...kit.item("5 AL", true), segments: [{ text: "5", fg: "magenta" }, { text: " AL" }] }]);
  await kit.frames();
  const [first, old] = kit.lines();
  const content = () => kit.lines().at(-1).querySelector(".log-content");
  const before = content().childElementCount;
  getSelection().setBaseAndExtent(old, 0, old, old.childNodes.length);
  kit.append([{ ...kit.item("ARM", true), repaint: [{ text: "5 ALARM", fg: "red", bold: true }] }]);
  kit.append([{ ...kit.item("!"), segments: [{ text: "!", fg: "red", bold: true }] }]);
  await kit.frames();
  const frozen = kit.lines().at(-1) === old && content().textContent === "5 AL";
  getSelection().removeAllRanges();
  await kit.frames();
  const span = content().firstElementChild;
  const after = { text: content().textContent, n: content().childElementCount, color: span.style.color, bold: span.classList.contains("seg-bold") };
  const kept = kit.lines()[0] === first;
  kit.page.setHexDisplay(true);
  await kit.frames();
  const hex = content().textContent;
  kit.page.setHexDisplay(false);
  kit.page.setFind("ALARM");
  await kit.frames();
  const found = content().querySelector("mark")?.textContent;
  return { before, frozen, kept, after, hex, found, text: content().textContent, color: content().firstElementChild.style.color };
});
check("重染保留选区，松手后只重建续接行，旧的两段缩成一段", r.before === 2 && r.frozen && r.kept &&
  r.after.n === 1 && r.after.text === "5 ALARM!" && r.after.bold && r.after.color.includes("--ansi-red"), r);
check("整行重染不重复写入 HEX，切回文本仍能查找和显示颜色",
  r.hex === "35 20 41 4C 41 52 4D 21" && r.text === "5 ALARM!" && r.found === "ALARM" && r.color === r.after.color, r);
r = await run(async () => {
  kit.fresh();
  kit.append([kit.item("old ", true)]);
  await kit.frames();
  kit.page.clear();
  const tail = { ...kit.item("tail"), segments: [{ text: "tail", fg: "green" }], repaint: [{ text: "old tail", fg: "red" }] };
  kit.append([tail, kit.item("new ", true)]);
  await kit.frames();
  kit.append([tail]);
  await kit.frames();
  return kit.lines().map((e) => [e.dataset.raw, e.querySelector(".log-content").textContent, e.querySelector(".log-content").lastElementChild.style.color]);
});
check("清空后的重染不复活旧前缀，前缀不同的续行仅用增量段",
  r.length === 2 && r[0][0] === "tail" && r[1][0] === "new tail" && r.every(([text, visible, color]) => text === visible && color.includes("--ansi-green")), r);

// ── 4. 快捷过滤 ──
for (const total of [1200, 30000]) {
  r = await run(async (total) => {
    kit.fresh();
    for (let i = 0; i < total; i += 100) kit.feed(100, (n) => (n % 100 === 7 ? `ERR ${n}` : `inf ${n}`));
    kit.page.setQuickFilter("ERR");
    await kit.frames();
    const first = kit.texts();
    kit.feed(1, () => "ERR new");
    kit.feed(3, () => "zzz");
    await kit.frames();
    const next = kit.texts().at(-1), dom = kit.lines().length;
    kit.follow(false);
    const seen = (await kit.sweep()).length;
    kit.page.setQuickFilter("");
    kit.follow(true);
    await kit.frames();
    return { first: first.length, next, seen, dom, off: kit.texts().at(-1) };
  }, total);
  check(`${total} 行过滤出 1%：命中可见、新命中跟随可见、逐屏 ${r.seen} 条、取消后回到末行`,
    r.first > 5 && r.next === "ERR new" && r.seen === total / 100 + 1 && r.off === "zzz" && r.dom <= 200, r);
}
r = await run(async () => {
  kit.fresh();
  for (let i = 0; i < 100; i++) kit.feed(100, (n) => (n % 10 ? `inf ${n}` : `ERR ${n}`));
  kit.follow(false);
  kit.view.scrollTop = kit.view.scrollHeight / 2;
  await kit.frames();
  const at = kit.seen()[0].row;
  kit.page.setQuickFilter("ERR");
  await kit.frames();
  const on = kit.seen()[0].row;
  kit.page.setQuickFilter("no such text");
  await kit.frames();
  const none = kit.seen().length;
  kit.page.setQuickFilter("");
  await kit.frames();
  return { at, on, none, off: kit.seen()[0].row };
});
check("读历史时开 / 关过滤（中途一行不剩），停在原来那一段", r.on >= r.at && r.on < r.at + 10 && r.none === 0 && r.off === r.on, r);

// ── 5. 查找 ──
r = await run(async () => {
  kit.fresh();
  const text = "[ERR] line 7 abc [WARN] x";
  kit.append([kit.item(text), kit.item("[INF] nothing")]);
  const out = {};
  for (const q of ["(ERR|WARN)\\]", "a*", "^", "(l)(i)ne"]) {
    kit.page.setFind(q);
    const c = kit.view.querySelector(".log-content");
    out[q] = [c.textContent === text, [...c.querySelectorAll("mark")].map((e) => e.textContent).join("/")];
  }
  return out;
});
check("检索词带捕获组 / 可匹配空串：正文不变，高亮正确",
  JSON.stringify(r) === JSON.stringify({ "(ERR|WARN)\\]": [true, "ERR]/WARN]"], "a*": [true, "a/A"], "^": [true, ""], "(l)(i)ne": [true, "line"] }), r);
r = await run(async () => {
  kit.fresh();
  let notes = 0;
  kit.page.bindFindUi(() => notes++);
  kit.feed(13, (n) => `ERR ${n}`);
  kit.page.setFind("ERR");
  const n0 = kit.page.findMatches.length;
  kit.feed(2, () => "ERR more");
  kit.append([kit.item("E", true)]);
  kit.append([kit.item("RR joined", false)]);
  await kit.frames();
  const n1 = kit.page.findMatches.length, lit = kit.view.querySelectorAll(".find-hit").length;
  await new Promise((r) => setTimeout(r, 400));
  notes = 0;
  for (let i = 0; i < 50; i++) kit.feed(1, () => "ERR burst");
  const during = notes;
  await new Promise((r) => setTimeout(r, 400));
  const after = notes;
  kit.page.clear();
  const n2 = kit.page.findMatches.length, cur = kit.page.findCurrent, step = kit.page.findStep(1);
  kit.feed(1, () => "ERR again");
  return { n0, n1, lit, during, after, n2, cur, step, n3: kit.page.findMatches.length, c3: kit.page.findCurrent };
});
check("命中数随新行、续接行更新，并立即高亮", r.n0 === 13 && r.n1 === 16 && r.lit === 16, r);
check("连续来 50 批只合并通知一次（刻度轨不逐批重画）", r.during === 0 && r.after === 1, r);
check("清空后命中归零，新来的行重新计", r.n2 === 0 && r.cur === -1 && r.step === false && r.n3 === 1 && r.c3 === 0, r);
r = await run(async () => {
  kit.fresh();
  kit.feed(3000, (n) => (n === 40 ? "needle" : `line ${n}`));
  kit.page.setFind("needle");
  kit.page.findStep(1);
  await kit.frames();
  const at = kit.texts().includes("needle");
  for (let i = 0; i < 5; i++) kit.feed(200);
  await kit.frames();
  return { at, still: kit.texts().includes("needle"), follow: kit.auto.checked };
});
check("跳到历史命中后，新数据不把视图拽回底部", r.at && r.still && !r.follow, r);

// ── 6. 重连：半行到此为止 ──
r = await run(async () => {
  kit.fresh();
  kit.append([kit.item("root@dev:~# ", true)]);
  kit.append([kit.item("ls", true)]);
  kit.page.closeOpenRow();
  kit.append([kit.item("U-Boot 2024.01"), kit.item("DRAM: 1 GiB")]);
  await kit.frames();
  return kit.texts();
});
check("新链路的第一行另起一行", JSON.stringify(r) === JSON.stringify(["root@dev:~# ls", "U-Boot 2024.01", "DRAM: 1 GiB"]), r);

// ── 7. 选中期间攒下的整批数据，松开后一行不少 ──
r = await run(async () => {
  kit.fresh();
  kit.feed(490);
  await kit.frames();
  const e = kit.lines().at(-3);
  getSelection().setBaseAndExtent(e, 0, e, e.childNodes.length);
  for (let i = 0; i < 30; i++) kit.feed(100);
  await kit.frames();
  const frozen = kit.lines().length;
  getSelection().removeAllRanges();
  await kit.frames();
  const last = kit.texts().at(-1);
  kit.follow(false);
  return { frozen, last, seen: (await kit.sweep()).length, n: kit.n };
});
check("选中期间视图不动，松开后补齐全部行并回到最新", r.frozen === 490 && r.last === "line 3489" && r.seen === r.n, r);

// 选着字的时候改窗口大小、之后再没有新数据：取消选区就该回到最新，不等下一批数据
r = await run(async () => {
  const gaps = {};
  for (const [name, w, h] of [["变矮", 860, 200], ["变窄", 300, 560], ["又窄又矮", 300, 200]]) {
    kit.fresh();
    kit.feed(500, (n) => `line ${n} ` + "x".repeat(60));
    await kit.frames();
    const e = kit.lines().at(-3).querySelector(".log-content");
    getSelection().setBaseAndExtent(e, 0, e, e.childNodes.length);
    await kit.frames();
    kit.host.style.width = w + "px";
    kit.host.style.height = h + "px";
    await kit.frames();
    getSelection().removeAllRanges();
    await kit.frames();
    gaps[name] = kit.auto.checked ? kit.gap() : "关";
  }
  return gaps;
});
check("选中期间改了窗口大小，取消选区后回到最新", Object.values(r).every((g) => g <= 1.5), r);

// 按了翻页键、平滑滚动还没停就勾回自动滚动，之后没有新数据：停在最新一行
r = [];
for (const wait of [0, 40]) {
  await page.evaluate(async () => {
    kit.fresh();
    kit.feed(2000);
    kit.view.tabIndex = 0;
    kit.view.focus();
    await kit.frames();
  });
  await page.keyboard.press("PageUp");
  await page.waitForTimeout(wait);
  await page.evaluate(() => kit.follow(true));
  await page.waitForTimeout(700);
  r.push(await page.evaluate(() => kit.gap()));
}
check("翻页动画没停就勾回自动滚动，仍停在最新一行", r.every((g) => g <= 1.5), r);

// ── 8. 设备长时间不换行、逐字符到达：同样式并成一段，不攒 span，不整行重建 ──
r = await run(async () => {
  kit.fresh();
  kit.append([kit.item("wait", true)]);
  const line = kit.lines()[0];
  for (let i = 0; i < 3000; i++) kit.append([kit.item(".", true)]);
  kit.append([{ ...kit.item("done", false), segments: [{ text: "do", fg: "red" }, { text: "ne", fg: "red" }] }]);
  await kit.frames();
  const c = line.querySelector(".log-content");
  return { same: kit.lines()[0] === line, spans: c.childElementCount, text: c.textContent === "wait" + ".".repeat(3000) + "done", gap: kit.gap() };
});
check("一行续接 3000 次：内容完整且只有 2 段", r.same && r.spans === 2 && r.text && r.gap <= 1.5, r);

// ── 9. 行数上限（ADR-0010）：从最前面丢，留够上限，其余状态跟着前移 ──
r = await run(async () => {
  kit.fresh();
  let max = 0;
  for (let i = 0; i < 130; i++) {
    kit.feed(1000);
    max = Math.max(max, kit.page.lineCount);
  }
  await kit.frames();
  const out = { max, kept: kit.page.lineCount, cut: kit.page.droppedCount, last: kit.texts().at(-1), chunks: kit.view.querySelectorAll(".log-chunk").length };
  kit.follow(false);
  kit.view.scrollTop = 0;
  await kit.frames();
  return { ...out, first: kit.texts()[0], note: kit.view.querySelector(".log-cut").textContent };
});
check(`默认上限：来 130000 行，至多留 ${r.max} 行，头尾衔接正确`,
  r.max <= 121000 && r.kept < 105000 && r.kept >= 100000 && r.kept + r.cut === 130000 && r.last === "line 129999" && r.first === `line ${r.cut}` && r.chunks <= 210, r);
check("最顶部注明丢了多少行", r.note.includes(r.cut.toLocaleString("en-US")) && r.note.includes("100,000"), r.note);
r = await run(async () => {
  kit.fresh({ maxRows: 1000 });
  kit.page.setRowsPerPage(50);
  kit.feed(1000);
  kit.follow(false);
  kit.view.scrollTop = 600 * 19;
  await kit.frames();
  const a = kit.seen()[0];
  for (let i = 0; i < 9; i++) kit.feed(50);
  await kit.frames();
  const b = kit.seen()[0], cut1 = kit.page.droppedCount;
  for (let i = 0; i < 9; i++) kit.feed(50);
  await kit.frames();
  return { a, b, cut1, top: kit.view.scrollTop, c: kit.texts()[0], cut2: kit.page.droppedCount };
});
check("丢弃旧行时，读着的行原地不动", r.cut1 > 0 && JSON.stringify(r.a) === JSON.stringify(r.b), r);
check("读着的行被丢掉后，停在新的最顶部", r.cut2 > r.a.row && r.top === 0 && r.c === `line ${r.cut2}`, r);
r = await run(async () => {
  kit.fresh({ maxRows: 1000 });
  kit.page.setRowsPerPage(50);
  kit.page.setFind("9\\b");
  kit.feed(1000);
  for (let i = 0; i < 51; i++) kit.page.findStep(1); // 第 52 个命中 = line 519
  kit.feed(200);
  await kit.frames();
  const hits = [...kit.page.findMatches], cur = hits[kit.page.findCurrent] + kit.page.droppedCount;
  const lit = kit.view.querySelector(".find-current")?.dataset.raw;
  kit.feed(500);
  await kit.frames();
  return { n: hits.length, rows: 1200 - kit.page.droppedCount, cur, lit, ok: hits.every((h) => h >= 0), after: kit.page.findCurrent, first: kit.page.findMatches[0] };
});
check("查找命中随丢弃前移，当前命中仍是同一行；它被丢掉后落到现存第一个", r.ok && r.cur === 519 && r.lit === "line 519" && r.after === 0 && r.first === 9, r);
r = await run(async () => {
  kit.fresh({ maxRows: 300 });
  kit.page.setRowsPerPage(50);
  kit.ts = "delta";
  const item = (n) => ({ ...kit.item(`d ${n}`), ts_ms: n * n });
  for (let i = 0; i < 400; i++) kit.append([item(i)]);
  await kit.frames();
  const live = kit.page.historyText().split("\n").slice(0, 3);
  kit.ts = "none";
  kit.page.setTsMode();
  kit.ts = "delta";
  kit.page.setTsMode();
  return { live, redo: kit.page.historyText().split("\n").slice(0, 3), cut: kit.page.droppedCount };
});
check("差值时间戳：丢弃后重算历史，第一行仍相对被丢的那一行", r.cut === 100 && r.live[1] === `Δ+${100 * 100 - 99 * 99}ms`.padEnd(12) + " d 100" && r.live.join() === r.redo.join(), r);
check("导出历史时注明缺了多少行", /100/.test(r.live[0]) && !r.live[0].includes("d 100"), r.live[0]);
r = await run(async () => {
  kit.fresh({ maxRows: 1000 });
  kit.page.setRowsPerPage(50);
  kit.feed(1000);
  await kit.frames();
  const e = kit.lines().at(-3);
  getSelection().setBaseAndExtent(e, 0, e, e.childNodes.length);
  const top = e.getBoundingClientRect().top;
  let max = 0;
  for (let i = 0; i < 30; i++) kit.feed(50); // 按上限本该丢到 line 1499
  await kit.frames();
  const held = { sel: getSelection().toString().trim(), moved: e.getBoundingClientRect().top - top, cut: kit.page.droppedCount, kept: kit.page.lineCount };
  for (let i = 0; i < 60; i++) {
    kit.feed(50);
    max = Math.max(max, kit.page.lineCount);
  }
  await kit.frames();
  return { ...held, max, after: getSelection().toString(), last: kit.texts().at(-1), want: `line ${kit.n - 1}` };
});
check("选区一直留着：先丢选区前面的，内容和位置不变", r.sel === "line 997" && Math.abs(r.moved) < 1 && r.cut > 500 && r.cut <= 997, r);
check("积压到两倍上限才放弃选区，行数始终有界并回到最新", r.max <= 2000 && r.after === "" && r.last === r.want, r);
r = await run(async () => {
  kit.fresh({ maxRows: 1000 });
  kit.page.setRowsPerPage(50);
  kit.feed(1000);
  kit.follow(false);
  kit.view.scrollTop = 600 * 19;
  await kit.frames();
  const e = kit.lines().find((x) => x.dataset.raw === "line 605");
  getSelection().setBaseAndExtent(e, 0, e, e.childNodes.length);
  const top = e.getBoundingClientRect().top;
  for (let i = 0; i < 18; i++) kit.feed(50); // 按上限本该丢到 line 899
  await kit.frames();
  return { sel: getSelection().toString().trim(), moved: e.getBoundingClientRect().top - top, cut: kit.page.droppedCount };
});
check("选中的是历史中段：丢弃止步于选区之前", r.sel === "line 605" && Math.abs(r.moved) < 1 && r.cut > 300 && r.cut <= 605, r);
r = await run(async () => {
  kit.fresh({ maxRows: 1000 });
  kit.page.setRowsPerPage(50);
  kit.feed(1000);
  kit.append([kit.item("half ", true)]);
  await kit.frames();
  const e = kit.lines().at(-3);
  getSelection().setBaseAndExtent(e, 0, e, e.childNodes.length);
  kit.append([kit.item("line", false)]);
  kit.feed(50);
  const cut = kit.page.droppedCount;
  getSelection().removeAllRanges();
  await kit.frames();
  const all = kit.lines().map((x) => x.querySelector(".log-content").textContent);
  return { cut, joined: all.includes("half line"), torn: all.includes("half ") };
});
check("选中期间既续接又丢弃：松开后那一行是完整的", r.cut > 0 && r.joined && !r.torn, r);
r = await run(async () => {
  kit.fresh({ maxRows: 1000 });
  kit.page.setRowsPerPage(50);
  kit.feed(1000);
  kit.follow(false);
  kit.view.scrollTop = 600 * 19;
  await kit.frames();
  const a = kit.seen()[0];
  const away = async (rows) => {
    kit.host.style.display = "none";
    await kit.frames();
    for (let i = 0; i < rows; i += 50) kit.feed(50);
    kit.host.style.display = "flex";
    kit.page.resync();
    await kit.frames();
    return { ...kit.seen()[0], top0: kit.view.scrollTop };
  };
  return { a, b: await away(400), c: await away(600), cut: kit.page.droppedCount };
});
check("视图不可见时丢弃旧行：切回来仍在原来那一行；那行没了就在最顶部", r.b.row === r.a.row && Math.abs(r.b.top - r.a.top) < 1.5 && r.c.row === r.cut && r.c.top0 === 0, r);
r = await run(async () => {
  kit.fresh({ maxChars: 1_600_000 }); // 正文 1000 + HEX 2999 → 约 400 行
  kit.page.setRowsPerPage(50);
  let min = Infinity;
  for (let i = 0; i < 3000; i++) {
    kit.append([kit.item("z".repeat(1000))]);
    if (i > 400) min = Math.min(min, kit.page.lineCount);
  }
  return min;
});
check(`按字符数限制时稳定留住该留的量（最少 ${r} 行）`, r >= 340, r);
r = await run(async () => {
  kit.fresh({ maxChars: 400_000 });
  kit.page.setRowsPerPage(50);
  let max = 0;
  for (let i = 0; i < 400; i++) {
    kit.append([kit.item(String(i).padEnd(1000, "x"))]); // 正文 1000 + HEX 2999
    max = Math.max(max, kit.page.lineCount);
  }
  await kit.frames();
  return { max, kept: kit.page.lineCount, cut: kit.page.droppedCount, last: kit.texts().at(-1).slice(0, 4) };
});
check("超长行（二进制流）按总字符数限制，行数远未到上限也会丢", r.max <= 160 && r.kept >= 50 && r.cut + r.kept === 400 && r.last === "399x", r);
r = await run(async () => {
  kit.fresh();
  for (let i = 0; i < 40; i++) kit.append([kit.item("y".repeat(1000), true)]);
  await kit.frames();
  const len = kit.lines().map((e) => e.dataset.raw.length);
  return { len, sum: len.reduce((a, b) => a + b, 0) };
});
check("从不换行、一直续接的行到 16K 字符另起一行，内容不丢", r.sum === 40000 && Math.max(...r.len) <= 17000 && r.len.length === 3, r);

// ── 10. 数据洪峰：渲染限流，注定一闪而过的行不建 DOM，缓下来后一切照旧 ──
r = await run(async () => {
  kit.fresh();
  kit.page.setRowsPerPage(200);
  kit.feed(100);
  const pending = kit.page.renderPending;
  kit.feed(100);
  const through = kit.texts().at(-1);
  kit.page.clear();
  kit.feed(1);
  const first = kit.texts().at(-1);
  await kit.frames();
  return { pending, through, first, rows: kit.lines().length };
});
check("恰好半页时合并下一批，清空后首行立即显示且旧行不回流",
  r.pending && r.through === "line 99" && r.first === "line 200" && r.rows === 1, r);
r = await run(async () => {
  kit.fresh();
  let built = 0, max = 0;
  const seen = [];
  const mo = new MutationObserver((l) => l.forEach((m) => m.addedNodes.forEach((n) => (built += n.classList?.contains("log-line") ? 1 : 0))));
  mo.observe(kit.view, { subtree: true, childList: true });
  const tick = () => new Promise((r) => setTimeout(r, 0));
  for (let i = 0; i < 200; i++) {
    kit.feed(250);
    await tick();
    max = Math.max(max, kit.lines().length);
    if (i % 20 === 19) seen.push(kit.n - 1 - Number(kit.texts().at(-1).slice(5)));
  }
  await kit.frames();
  await kit.frames();
  mo.disconnect();
  const out = { built, max, seen, last: kit.texts().at(-1), dom: kit.lines().length, gap: kit.gap() };
  kit.follow(false);
  kit.view.scrollTop -= 3000;
  await kit.frames();
  return { ...out, up: kit.seen().length, pages: kit.lines().length };
});
check(`洪峰 50000 行只建了 ${r.built} 个行元素，停下后在最后一行、前后页补回`,
  r.built < 25000 && r.max <= 1500 && r.last === "line 49999" && r.gap <= 1.5 && r.dom === 1500 && r.up > 20 && r.pages === 1500, r);
r = await run(async () => {
  kit.fresh();
  for (let i = 0; i < 40; i++) kit.feed(250, (n) => (n === 9999 ? "needle" : `line ${n}`));
  kit.page.setFind("needle");
  for (let i = 0; i < 3; i++) kit.feed(250, (n) => (n === 10700 ? "needle" : `line ${n}`));
  kit.page.findStep(1); // 第二个命中可能还没渲染
  const cur = kit.view.querySelector(".find-current")?.dataset.row;
  await kit.frames();
  return { cur, at: kit.texts().includes("needle") };
});
check("跳到还没来得及渲染的命中：先渲染再跳", r.cur === "10700" && r.at, r);

r = await run(async () => {
  kit.fresh();
  kit.follow(false);
  let at = "";
  for (let i = 0; i < 1500; i++) {
    kit.append([kit.item(`${i} `.padEnd(4000, "x"))]);
    if (i === 60) {
      await kit.frames();
      kit.view.scrollTop = 900;
      await kit.frames();
      at = [kit.seen()[0].row, Math.round(kit.seen()[0].top)].join();
    }
  }
  await kit.frames();
  const still = [kit.seen()[0].row, Math.round(kit.seen()[0].top)].join();
  const dom = kit.lines().length, set = kit.page.getRowsPerPage();
  kit.follow(true);
  await kit.frames();
  const last = kit.texts().at(-1).slice(0, 5);
  kit.page.clear();
  kit.feed(600);
  await kit.frames();
  return { at, still, dom, set, last, normal: kit.view.querySelector(".log-chunk").children.length };
});
check(`每行 4 KB 时每页少放几行（挂载 ${r.dom} 行），阅读位置不动；清空后恢复设置值`,
  r.at === r.still && r.dom <= 250 && r.set === 500 && r.last === "1499 " && r.normal === 500, r);

// ── 11. 数据太快被跳过的行：原位注明，任何显示方式下都看得见，也进历史文件；不续到半行后面 ──
r = await run(async () => {
  kit.fresh();
  kit.ts = "relative";
  kit.feed(2);
  kit.append([kit.item("half", true)]);
  kit.page.append({ epoch_anchor_ms: 0, items: [kit.item("tail"), kit.item("end")] }, 1234567);
  const look = async (f) => (f?.(), await kit.frames(), kit.texts());
  const plain = await look();
  const stamps = kit.lines().map((e) => e.querySelector(".log-ts")?.textContent ?? "");
  const saved = kit.page.historyText().split("\n");
  const filtered = await look(() => kit.page.setQuickFilter("end"));
  const hex = await look(() => (kit.page.setQuickFilter(""), kit.page.setHexDisplay(true)));
  kit.page.setHexDisplay(false);
  kit.ts = "delta";
  kit.page.setTsMode();
  await kit.frames();
  return { plain, stamps, saved, filtered, hex, again: kit.lines()[3].querySelector(".log-ts") === null };
});
check("跳过的行在原位注明", r.plain.length === 6 && r.plain[2] === "half" && r.plain[3].includes("1,234,567") && r.plain[4] === "tail" && r.stamps[3] === "" && r.stamps[4] !== "", r);
check("过滤与 HEX 显示下仍看得见", r.filtered.length === 2 && r.filtered[0].includes("1,234,567") && r.hex[3].includes("1,234,567") && r.hex[4] === "74 61 69 6C" && r.again, r);
check("历史文件里也注明", r.saved[3].includes("1,234,567") && r.saved[4].endsWith(" tail"), r.saved);

// ── 12. 关标签页后整份历史能被回收（全局监听曾一直引用着视图）──
{
  const cdp = await page.context().newCDPSession(page);
  await run(() => {
    kit.fresh();
    kit.feed(2000);
    window.gone = new WeakRef(kit.page);
    kit.page.dispose();
    kit.page = null;
    kit.root.remove();
    kit.view = kit.host = kit.wrap = kit.auto = kit.root = kit.home = kit.tile = null;
  });
  let freed = false;
  for (let i = 0; i < 10 && !freed; i++) {
    await cdp.send("HeapProfiler.collectGarbage");
    await page.waitForTimeout(100);
    freed = await run(() => window.gone.deref() === undefined);
  }
  check("dispose 后视图与历史被回收", freed);
}

check("全程无页面异常", !errors.length, errors);
await browser.close();
console.log(`\n结果: ${pass} 过, ${fail} 挂`);
process.exit(fail ? 1 : 0);
