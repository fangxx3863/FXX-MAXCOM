// 回归：统计表数值显示格式（设置页可切换的 4 种模式）。
//
//  - 部分A（纯函数）：esbuild 打包 src/numfmt.ts，断言四种模式的输出、边界值与脏值收敛。
//    这一层是格式的单一事实源，统计表与设置页预览都走它。
//  - 部分B（设置页 → 统计表）：jsdom 里 eval 构建产物，改 #set-num-fmt-mode / #set-num-fmt-digits，
//    断言预览行、持久化，以及统计表单元格的**实际文本**（经 __MAXCOM_STATS_PROBE__ 读回）。
//    只测纯函数会漏掉「设置根本没接到表格上」这类断链。
import { DIST, OLD } from "./ui.mjs";
import { readFileSync, readdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { JSDOM, VirtualConsole } from "jsdom";

let pass = 0;
let fail = 0;
const check = (name, cond, detail) => {
  if (cond) pass++;
  else {
    fail++;
    console.error(`✗ ${name}${detail ? `\n    ${detail}` : ""}`);
  }
};
const eq = (name, got, want) =>
  check(name, JSON.stringify(got) === JSON.stringify(want), `got:  ${JSON.stringify(got)}\n    want: ${JSON.stringify(want)}`);

// ───────────────────────── 部分A：纯函数 ─────────────────────────
async function partA() {
  const out = join(tmpdir(), `numfmt-test-${process.pid}.mjs`);
  const { buildSync } = await import("esbuild");
  buildSync({
    entryPoints: ["src/numfmt.ts"],
    bundle: true,
    format: "esm",
    platform: "node",
    outfile: out,
    logLevel: "silent",
  });
  const M = await import(`file://${out}`);
  const fmt = (mode, digits, v) =>
    M.formatNumber(v, { mode, digits: { auto: 4, decimal: 4, significant: 7, sci: 4, ...digits } });

  // auto：常规量级 4 位小数（列对齐），超量级科学计数法（不假精度、不丢信息）
  eq("auto 149.976 → 4 位小数", fmt("auto", {}, 149.976), "149.9760");
  eq("auto 4.50614e6 → 科学计数法", fmt("auto", {}, 4.50614e6), "4.5061e+6");
  eq("auto 6.58651e-9 → 科学计数法", fmt("auto", {}, 6.58651e-9), "6.5865e-9");
  eq("auto 0 → 0.0000（不因取整变空）", fmt("auto", {}, 0), "0.0000");
  eq("auto 1e-3 边界仍在固定小数侧", fmt("auto", {}, 0.001), "0.0010");

  // decimal：一律 toFixed，量级再大也不换记法（用户明确要「都对齐」时就该这样）
  eq("decimal2 149.976 → 149.98", fmt("decimal", { decimal: 2 }, 149.976), "149.98");
  eq("decimal2 4506140 → 4506140.00", fmt("decimal", { decimal: 2 }, 4506140), "4506140.00");
  eq("decimal2 6.58651e-9 → 0.00（已知取舍）", fmt("decimal", { decimal: 2 }, 6.58651e-9), "0.00");
  eq("decimal0 149.976 → 150", fmt("decimal", { decimal: 0 }, 149.976), "150");
  eq("decimal10 149.976 补满", fmt("decimal", { decimal: 10 }, 149.976), "149.9760000000");

  // significant：总位数固定（万用表「6 位半」= 7 位显示）
  eq("sig7 149.976 → 149.9760（就是用户要的那位）", fmt("significant", { significant: 7 }, 149.976), "149.9760");
  eq("sig7 4506140 → 整数全留", fmt("significant", { significant: 7 }, 4506140), "4506140");
  eq("sig7 6.58651e-9 → 尾数补齐", fmt("significant", { significant: 7 }, 6.58651e-9), "6.586510e-9");
  eq("sig4 149.976 → 150.0", fmt("significant", { significant: 4 }, 149.976), "150.0");

  // sci：尾数小数位
  eq("sci2 149.976 → 1.50e+2", fmt("sci", { sci: 2 }, 149.976), "1.50e+2");
  eq("sci0 149.976 → 1e+2", fmt("sci", { sci: 0 }, 149.976), "1e+2");
  eq("sci4 6.58651e-9", fmt("sci", { sci: 4 }, 6.58651e-9), "6.5865e-9");

  // 负零：四舍五入到 0 时不能显示 "-0.0000"（会像是欠了点什么）
  eq("负零不留负号（decimal4）", fmt("decimal", { decimal: 4 }, -1e-9), "0.0000");
  eq("负零不留负号（auto，取整后为 0）", fmt("auto", {}, -0), "0.0000");
  eq("真负值照常带负号", fmt("decimal", { decimal: 2 }, -0.125), "-0.13");

  // 非有限值：统计表无样本时给 "—"，不能是 NaN
  eq("NaN → —", M.formatNumber(NaN), "—");
  eq("Infinity → —", M.formatNumber(Infinity), "—");

  // 脏值收敛：位数越界取端点、模式未知回 auto、缺字段补默认
  eq("clamp decimal 99 → 10", M.clampDigits("decimal", 99), 10);
  eq("clamp significant 0 → 1", M.clampDigits("significant", 0), 1);
  eq("clamp sci -3 → 0", M.clampDigits("sci", -3), 0);
  eq("clamp 非法输入 → 默认", M.clampDigits("decimal", "abc"), 4);
  eq("clamp 小数取整", M.clampDigits("decimal", 2.6), 3);
  eq("normalize 未知模式 → auto", M.normalizeNumFmt({ mode: "bogus" }).mode, "auto");
  eq("normalize 空对象 → 默认", M.normalizeNumFmt({}), M.DEFAULT_NUM_FMT);
  eq("normalize 缺位数补默认", M.normalizeNumFmt({ mode: "significant", digits: {} }).digits.significant, 7);
  eq("normalize 脏位数收敛", M.normalizeNumFmt({ mode: "sci", digits: { sci: 42 } }).digits.sci, 10);
  eq("normalize 数字字符串照收", M.normalizeNumFmt({ mode: "decimal", digits: { decimal: "3" } }).digits.decimal, 3);
  // formatNumber 自己也容错：绕过设置页直接喂脏 NumFmt 也不能崩/出 NaN
  eq("formatNumber 未知模式回退 auto", M.formatNumber(149.976, { mode: "x", digits: {} }), "149.9760");
  eq("formatNumber 缺位数用该模式默认（decimal=4）", M.formatNumber(149.976, { mode: "decimal", digits: {} }), "149.9760");
}

// ───────────────────────── 部分B：设置页 → 统计表 ─────────────────────────
const SETTINGS_KEY = "maxcom.settings";
const readHtml = () => readFileSync(`${DIST}/index.html`, "utf8").replace(/<script[^>]*><\/script>/g, "");
function readBundle() {
  const asset = readdirSync(`${DIST}/assets`).find((f) => f.startsWith("index-") && f.endsWith(".js"));
  return readFileSync(`${DIST}/assets/${asset}`, "utf8")
    .replaceAll("import.meta", "({ url: 'http://localhost/', env: {} })")
    .replace(/export\s*\{[^}]*\}\s*;?/g, "");
}

function boot(seedSettings) {
  const vc = new VirtualConsole();
  const errors = [];
  vc.on("jsdomError", (e) => errors.push(e.detail?.stack || e.message || String(e)));
  vc.on("error", (...a) => errors.push(a.join(" ")));
  const dom = new JSDOM(readHtml(), { url: "http://localhost:1420/", runScripts: "outside-only", pretendToBeVisual: true, virtualConsole: vc });
  const w = dom.window;
  w.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
  w.matchMedia = w.matchMedia || (() => ({ matches: false, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} }));
  const noop = () => {};
  w.HTMLCanvasElement.prototype.getContext = () => new Proxy({}, { get: (t, k) => (k === "canvas" ? { width: 300, height: 150 } : noop) });
  w.navigator.wrappedJSObject = undefined;
  if (seedSettings) w.localStorage.setItem(SETTINGS_KEY, JSON.stringify(seedSettings));
  try { w.eval(readBundle()); } catch (e) { errors.push(e.stack || String(e)); }
  return { w, errors };
}

/** 一条与用户截图同形的快照（R_Ω 通道：149.976 量级） */
const SNAP = {
  channel_count: 1,
  total_points: 61,
  series: [[149.976]],
  metrics: [
    {
      count: 61,
      last: 149.976,
      mean: 149.976,
      std: 0.0000811573,
      variance: 6.58651e-9,
      min: 149.976,
      max: 149.976,
      peak_to_peak: 0.00038,
      rms: 149.976,
    },
  ],
  channel_names: ["R_Ω"],
};

function partB() {
  const { w, errors } = boot();
  if (w.__MAXCOM_READY__ !== true) {
    console.error("✗ 前端初始化未完成(部分B)");
    for (const e of errors) console.error("  ", e);
    fail++;
    return;
  }
  const q = (sel) => w.document.querySelector(`.session-ui ${sel}`);
  const modeSel = q("#set-num-fmt-mode");
  const digitsInput = q("#set-num-fmt-digits");
  const digitsLabel = q("#set-num-fmt-digits-label");
  const digitsField = q("#set-num-fmt-digits-field");
  const preview = q("#set-num-fmt-preview");
  if (!modeSel || !digitsInput || !digitsLabel || !digitsField || !preview) {
    console.error("✗ 设置页缺少数值显示卡片元素");
    fail++;
    return;
  }

  // 默认：自适应；位数无意义 → 输入框禁用（不是留个改了没反应的框）
  eq("默认模式 auto", modeSel.value, "auto");
  check("auto 下位数输入框禁用", digitsInput.disabled === true);
  check("auto 下整行置灰", digitsField.classList.contains("is-disabled"));
  check("auto 预览含 149.9760", preview.textContent.includes("149.9760"), preview.textContent);
  check("auto 预览含 4.5061e+6", preview.textContent.includes("4.5061e+6"), preview.textContent);

  // 切到固定小数位：位数框启用、标签变「小数位数」、默认 4 位
  modeSel.value = "decimal";
  modeSel.dispatchEvent(new w.Event("change", { bubbles: true }));
  check("切 decimal 后位数框启用", digitsInput.disabled === false);
  check("decimal 标签 = 小数位数", digitsLabel.textContent === (OLD ? "小数位数" : "小数位"), digitsLabel.textContent);
  eq("decimal 默认 4 位", digitsInput.value, "4");
  check("decimal4 预览 149.9760", preview.textContent.includes("149.9760"), preview.textContent);

  // 改 2 位 → 预览立刻变，且落库
  digitsInput.value = "2";
  digitsInput.dispatchEvent(new w.Event("change", { bubbles: true }));
  check("decimal2 预览 149.98", preview.textContent.includes("149.98"), preview.textContent);
  check("decimal2 预览不再出现 149.9760", !preview.textContent.includes("149.9760"), preview.textContent);
  let saved = JSON.parse(w.localStorage.getItem(SETTINGS_KEY) ?? "{}");
  eq("持久化 numFmtMode", saved.numFmtMode, "decimal");
  eq("持久化 numFmtDigits.decimal", saved.numFmtDigits?.decimal, 2);

  // 越界输入：拨回合法值，不把脏值写进库
  digitsInput.value = "99";
  digitsInput.dispatchEvent(new w.Event("change", { bubbles: true }));
  eq("越界 99 拨回 10", digitsInput.value, "10");
  saved = JSON.parse(w.localStorage.getItem(SETTINGS_KEY) ?? "{}");
  eq("越界值不落库（存 10）", saved.numFmtDigits?.decimal, 10);
  digitsInput.value = "2";
  digitsInput.dispatchEvent(new w.Event("change", { bubbles: true }));

  // 统计表真的跟着变：喂快照 → 读回单元格
  const probe = w.__MAXCOM_STATS_PROBE__;
  if (typeof probe !== "function") {
    console.error("✗ 缺少 __MAXCOM_STATS_PROBE__ 探针");
    fail++;
    return;
  }
  const rows = probe(SNAP);
  eq("统计表按 decimal2 渲染整行", rows?.[0], ["R_Ω", "149.98", "61", "149.98", "0.00", "0.00", "149.98", "149.98", "0.00", "149.98"]);

  // 切到固定有效位数 7：表格就地重渲染（不等下一轮快照），149.976 → 149.9760
  modeSel.value = "significant";
  modeSel.dispatchEvent(new w.Event("change", { bubbles: true }));
  check("significant 标签 = 有效数字位数", digitsLabel.textContent === (OLD ? "有效数字位数" : "有效位"), digitsLabel.textContent);
  eq("significant 默认 7 位", digitsInput.value, "7");
  const rows2 = probe();
  eq("统计表就地改为 7 位有效数字", rows2?.[0]?.slice(0, 6), ["R_Ω", "149.9760", "61", "149.9760", "0.00008115730", "6.586510e-9"]);

  // 各模式位数各存一份：切回 decimal 仍是刚才调的 2 位（不被 significant 的 7 踩掉）
  modeSel.value = "decimal";
  modeSel.dispatchEvent(new w.Event("change", { bubbles: true }));
  eq("切回 decimal 保留 2 位", digitsInput.value, "2");

  for (const e of errors) console.error("  jsdom error:", e);
  if (errors.length) fail++;

  // 重载后按持久化设置渲染
  const w2 = boot({ numFmtMode: "significant", numFmtDigits: { significant: 5 } });
  if (w2.w.__MAXCOM_READY__ === true) {
    const sel2 = w2.w.document.querySelector(".session-ui #set-num-fmt-mode");
    const dig2 = w2.w.document.querySelector(".session-ui #set-num-fmt-digits");
    const prev2 = w2.w.document.querySelector(".session-ui #set-num-fmt-preview");
    eq("重载后模式 = significant", sel2?.value, "significant");
    eq("重载后位数 = 5", dig2?.value, "5");
    check("重载后预览 = 149.98（5 位有效数字）", prev2?.textContent.includes("149.98"), prev2?.textContent);
  } else {
    console.error("✗ 重载启动失败");
    fail++;
  }
}

await partA();
partB();
console.log(`\n结果: ${pass} 过, ${fail} 挂`);
process.exit(fail ? 1 : 0);
