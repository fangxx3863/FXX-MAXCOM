// 回归（真实浏览器）：协议页看不见时不重画接收缓冲，切过来时内容是最新的；大块数据不出错。
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { build } from "esbuild";
import { launch } from "./logview-harness.mjs";

let pass = 0, fail = 0;
const check = (name, cond, detail) => {
  console.log((cond ? "✓ " : "✗ ") + name + (cond || detail === undefined ? "" : `  [${JSON.stringify(detail).slice(0, 300)}]`));
  cond ? pass++ : fail++;
};
const browser = await launch("协议页回归");
const page = await browser.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(e.message));
const code = await build({
  entryPoints: [join(process.cwd(), "src/pages/protocol.ts")],
  bundle: true, format: "iife", globalName: "P", write: false, target: "es2020", logLevel: "silent",
});
await page.setContent("<!DOCTYPE html><html data-theme='dark'><body><div id='page' class='hidden'></div></body></html>");
for (const f of ["colors", "styles"]) await page.addStyleTag({ content: readFileSync(join(process.cwd(), `src/${f}.css`), "utf8") });
await page.addScriptTag({ content: code.outputFiles[0].text });

const r = await page.evaluate(async () => {
  const host = document.getElementById("page");
  const p = new P.ProtocolPage(host, {}, () => true);
  const rx = host.querySelector("#proto-rx");
  const frame = () => new Promise((r) => requestAnimationFrame(() => setTimeout(r, 0)));
  const hex = (b) => [...b].map((x) => x.toString(16).toUpperCase().padStart(2, "0")).join(" ");
  // 数一数重写了几次
  let draws = 0;
  const desc = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value");
  Object.defineProperty(rx, "value", { get: () => desc.get.call(rx), set: (v) => (draws++, desc.set.call(rx, v)) });
  await frame();
  for (let i = 0; i < 300; i++) p.onRaw(Uint8Array.of(i % 256, 1));
  await frame();
  const hidden = draws;
  host.classList.remove("hidden");
  await frame();
  const shown = { draws, text: rx.value, end: rx.scrollHeight - rx.clientHeight - rx.scrollTop };
  p.onRaw(Uint8Array.of(0xab));
  const live = rx.value.endsWith("AB");
  const big = Uint8Array.from({ length: 300000 }, (_, i) => i * 7);
  p.onRaw(big);
  const last = rx.value === hex(big.subarray(-4096));
  // 从别的协议切回来
  host.querySelector("[data-proto=can]").click();
  await frame();
  host.querySelector("[data-proto=modbus]").click();
  await frame();
  const want = hex(Uint8Array.from({ length: 600 }, (_, i) => (i % 2 ? 1 : (i / 2) % 256)));
  return { hidden, draws: shown.draws, same: shown.text === want, end: shown.end, live, last, kept: rx.value === hex(big.subarray(-4096)) };
});
check("看不见时一次都不画", r.hidden === 0, r);
check("切过来时只画一次，内容完整且停在末尾", r.draws === 1 && r.same && r.end <= 2, r);
check("看得见时照常更新", r.live, r);
check("一次来 300 KB 也只留最后 4096 字节", r.last && r.kept, r);
check("全程无页面异常", !errors.length, errors);
await browser.close();
console.log(`\n结果: ${pass} 过, ${fail} 挂`);
process.exit(fail ? 1 : 0);
