// 静态交叉检查：TS 引用的 #id 必须在页面结构里（或由 TS 动态创建的白名单），两种界面各查一遍。
// 背景：replaceWith 消费容器后旧 id 消失，运行时 null.classList 崩掉整个模块（已踩坑）。
import { readFileSync, readdirSync } from "node:fs";
import { buildSync } from "esbuild";
import { JSDOM } from "jsdom";

globalThis.localStorage = { getItem: () => null, setItem: () => {} };
globalThis.document = { documentElement: { dataset: {}, style: {} } };
const { outputFiles } = buildSync({
  stdin: { contents: `export { titleHtml, treeHtml, sessionHtml } from "./src/desk/layout"`, resolveDir: process.cwd(), loader: "ts" },
  bundle: true, format: "esm", write: false, logLevel: "error",
});
const desk = await import("data:text/javascript;base64," + Buffer.from(outputFiles[0].text).toString("base64"));

const old = readFileSync("index.html", "utf8");
/** 与 shell.ts 的 mountDesk 一致：标题栏、会话整块换掉，窗口按钮留用 */
function mounted() {
  const { document } = new JSDOM(old).window;
  const win = document.getElementById("win-controls").outerHTML;
  document.getElementById("titlebar").innerHTML = desk.titleHtml() + win + desk.treeHtml();
  document.getElementById("session-root").innerHTML = desk.sessionHtml();
  return document.documentElement.outerHTML;
}
const pages = {
  旧界面: old,
  新界面: mounted(),
};

// 由 TS 动态创建/替换的合法缺失项（容器被 replaceWith 消费属正常）
const ALLOW_MISSING = new Set(["tcp-host-dd", "d-slave"]);
/** 只在一种界面里有的：代码里都判断过再用 */
const ONLY = {
  旧界面: new Set(["more-serial", "serial-setup", "setup-ok", "log-controls", "toggle-multistr", "multistr-panel", "ms-close", "rules-panel", "toggle-rules", "rules-close", "set-explode-type", "set-explode-layout"]),
  新界面: new Set(["d-term-echo", "d-term-clear", "d-term-find", "d-mcp"]),
};

const shared = ["src/main.ts", "src/pages/rules.ts", "src/pages/flash.ts", "src/pages/plot.ts", "src/plotcontrols.ts"];
const deskFiles = readdirSync("src/desk").filter((f) => f.endsWith(".ts")).map((f) => `src/desk/${f}`);
let bad = 0;
for (const [name, html] of Object.entries(pages)) {
  const all = [...html.matchAll(/\bid="([^"]+)"/g)].map((m) => m[1]);
  const ids = new Set(all);
  const twice = [...new Set(all.filter((id, i) => all.indexOf(id) !== i))];
  if (twice.length) bad++, console.error(`✗ ${name}：id 重复`, twice);
  const refs = new Set();
  for (const f of name === "新界面" ? [...shared, ...deskFiles] : shared) {
    // 提取所有字符串字面量，仅校验"纯 id 选择器"（#xxx 且不含空格/后代关系）
    for (const [, sel] of readFileSync(f, "utf8").matchAll(/"([^"]*)"/g)) {
      if (/^#[0-9a-fA-F]{3,8}$/.test(sel)) continue; // 十六进制颜色
      if (/^#[A-Za-z][\w-]*$/.test(sel)) refs.add(sel.slice(1));
    }
  }
  const missing = [...refs].filter((id) => !ids.has(id) && !ALLOW_MISSING.has(id) && !Object.entries(ONLY).some(([k, s]) => k !== name && s.has(id)));
  if (missing.length) bad++, console.error(`✗ ${name}：以下 #id 在页面结构里不存在（可能已被 replaceWith 消费或拼写错误）\n  - ${missing.join("\n  - ")}`);
  else console.log(`✓ ${name}：${refs.size} 个 #id 引用全部可解析`);
}
process.exit(bad ? 1 : 0);
