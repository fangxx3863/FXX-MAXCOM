// 静态检查：界面图标一律用 src/icons.ts 的 SVG，不许 Emoji / 图形符号再混进来
// （各平台长相不一、不随主题变色、撑乱行高）。顺带核对图标名与图标占位的写法。
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join } from "node:path";
import { build } from "esbuild";
import { JSDOM } from "jsdom";

// 正文里确有含义的符号：方向标记、换算、历史键提示、速率。新增请写明用途。
const ALLOW = new Set([
  "←", "→", // 收发方向标记、「dB → 线性」、保存路径提示
  "↑", "↓", // 发送历史键提示、状态栏上下行速率
  "↔", // 工具标题「dBm ↔ Watt」
]);

const BANNED = new RegExp(
  [
    "\\p{Extended_Pictographic}",
    "[\\u2190-\\u21FF]", // 箭头（正文用到的在 ALLOW）
    "[\\u2300-\\u23FF]", // 杂项技术符号
    "[\\u25A0-\\u27BF]", // 几何图形、杂项符号、装饰符号
    "[\\u27C0-\\u27FF\\u2900-\\u297F\\u2B00-\\u2BFF]", // 补充箭头（⟳ 等）
    "\\u{FF0B}", // 全角加号
    "\\uFE0F", // Emoji 变体选择符
    "[\\u{1D300}-\\u{1D35F}\\u{1F000}-\\u{1FAFF}]",
  ].join("|"),
  "gu",
);

const walk = (dir) =>
  readdirSync(dir).flatMap((n) => {
    const p = join(dir, n);
    return statSync(p).isDirectory() ? walk(p) : /\.(ts|css)$/.test(n) ? [p] : [];
  });
const files = ["index.html", "popup.html", ...walk("src")];

const errors = [];
for (const f of files) {
  readFileSync(f, "utf8").split("\n").forEach((line, i) => {
    const bad = [...new Set(line.match(BANNED) ?? [])].filter((ch) => !ALLOW.has(ch));
    if (bad.length)
      errors.push(
        `${f}:${i + 1} 出现图形符号 ${bad.map((ch) => `${ch}(U+${ch.codePointAt(0).toString(16).toUpperCase()})`).join(" ")}，请改用 icons.ts`,
      );
  });
}

// ── 图标名必须存在 ──（TS 侧 tsc 已管住，这里主要兜 HTML 与模板字符串里的 data-icon）
const out = await build({ entryPoints: ["src/icons.ts"], bundle: true, format: "esm", write: false, logLevel: "error" });
const { ICON_NAMES } = await import(`data:text/javascript;base64,${Buffer.from(out.outputFiles[0].contents).toString("base64")}`);
const known = new Set(ICON_NAMES);
const REF = /(?:data-icon="|\bicon(?:El|Text)?\("|\bicon: ")([\w-]+)"/g;
let refs = 0;
for (const f of files) {
  if (f.endsWith("icons.ts")) continue;
  for (const m of readFileSync(f, "utf8").matchAll(REF)) {
    refs++;
    if (!known.has(m[1])) errors.push(`${f} 引用了不存在的图标 "${m[1]}"`);
  }
}

// ── data-i18n 会整体改写 textContent：图标（及任何子元素）放在里面会被冲掉 ──
const { document } = new JSDOM(readFileSync("index.html", "utf8")).window;
for (const el of document.querySelectorAll("[data-i18n]"))
  if (el.children.length) errors.push(`index.html [data-i18n="${el.dataset.i18n}"] 含子元素，翻译时会被冲掉`);

if (errors.length) {
  console.error("✗ 图标检查未通过：");
  for (const e of errors) console.error("  -", e);
  process.exit(1);
}
console.log(`✓ 图标检查通过：${known.size} 个图标，${refs} 处引用，${files.length} 个文件无 Emoji`);
