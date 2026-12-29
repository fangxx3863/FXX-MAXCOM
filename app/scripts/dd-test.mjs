// 下拉回归：含 label 包裹场景（label 会把点击转发给内部按钮 → 曾导致选完重新弹开）
import { JSDOM } from "jsdom";
import { build } from "esbuild";
const dom = new JSDOM(`<!doctype html><html><body>
<span class="ctl">校验 <div id="host"></div></span>
<!-- 注：曾用 <label> 包裹，浏览器把 item 点击转发给 face 按钮 → 选完重新弹开；已改 span -->
</body></html>`, { url: "http://localhost/", pretendToBeVisual: true });
const w = dom.window;
w.ResizeObserver = class { observe(){} unobserve(){} disconnect(){} };
global.document = w.document;
global.window = w;
global.HTMLElement = w.HTMLElement;
global.HTMLInputElement = w.HTMLInputElement;

global.getComputedStyle = w.getComputedStyle.bind(w);

// 直接打包当前源码，避免依赖本地临时产物 dd.cjs。
const out = await build({ entryPoints: ["src/dropdown.ts"], bundle: true, format: "esm", write: false });
const { createDropdown } = await import(`data:text/javascript;base64,${Buffer.from(out.outputFiles[0].contents).toString("base64")}`);

const dd = createDropdown({
  items: [{ value: "a", label: "选项A" }, { value: "b", label: "选项B" }],
  onChange: () => {},
});
document.querySelector("#host").replaceWith(dd.el);
const face = dd.el.querySelector(".dd-face");
const popup = () => dd.el.querySelector(".dd-popup");
const click = (el) => el.dispatchEvent(new w.MouseEvent("click", { bubbles: true }));

click(face);
click(dd.el.querySelectorAll(".dd-item")[0]);
const closed = popup().className.includes("hidden");
console.log("span 包裹下选中后关闭:", closed);
process.exitCode = closed ? 0 : 1;
