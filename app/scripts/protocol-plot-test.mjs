// 真正从 conn://raw 到绘图 Canvas，使用打包后的 SessionApp 和它自身的刷新计时器。
// 前端 CI 不要求 Rust 工具链。仅 IPC 边界使用固定的 DBC 解码向量与现有演示绘图后端。
import { build } from "esbuild";
import { check, cur, startApp } from "./app-harness.mjs";

const dbc = 'BO_ 291 Drive: 2 ECU\n SG_ Temp : 4|12@1- (0.5,-40) [-40|180] "degC" Host';
const frames = ["t1232C0FF", "t12320000", "t12328000", "t12324000"];
const values = [-42, -40, -36, -38];

const bundle = await build({
  stdin: { contents: 'export { MockPlot } from "./src/mockplot"; export { DemoAnalysis } from "./src/plot-analysis/demo";', resolveDir: process.cwd() },
  bundle: true, format: "esm", write: false, logLevel: "error",
});
const { MockPlot, DemoAnalysis } = await import("data:text/javascript;base64," + Buffer.from(bundle.outputFiles[0].contents).toString("base64"));

function backend() {
  const plot = new MockPlot(), analysis = new DemoAnalysis();
  plot.manual = true;
  return (cmd, args) => {
    if (cmd === "plot_view") return plot.view(args.query);
    if (cmd === "plot_analysis") return analysis.sample(plot, args.query);
    if (cmd === "can_import_dbc" && args.text === dbc) return 31;
    if (cmd === "can_decode") return args.lines.map((line) => {
      const i = frames.indexOf(line);
      if (i < 0) return null;
      return { id: "123", data: line.slice(5), dlc: 2, remote: false,
        signals: args.rid === 31 ? [{ name: "Temp", unit: "degC", value: values[i] }] : [] };
    });
    throw new Error(cmd);
  };
}

function install() {
  const host = window.__TAURI_INTERNALS__;
  const invoke = host.invoke;
  window.samples = [];
  host.invoke = async (cmd, args) => {
    if (!["can_import_dbc", "can_decode", "plot_view", "plot_analysis"].includes(cmd)) return invoke(cmd, args);
    if (cmd === "plot_analysis" && args.query?.config.external)
      window.samples.push(...args.query.rows.map((r) => r[0]));
    return window.protocolPlot(cmd, args);
  };
}

const app = await startApp("CAN 转发至绘图");
for (const lang of ["zh", "en"]) {
  const page = await app.open({ lang, tauri: true });
  await page.exposeFunction("protocolPlot", backend());
  await page.addInitScript(install);
  await page.evaluate(install);
  const ui = (selector) => page.locator(cur(selector));
  const show = (id) => ui('#sidebar button[data-page="' + id + '"]').click();
  const source = ui('[data-analysis="source"]');
  const canvas = ui(".analysis-canvas canvas");
  const feed = (lines) => page.evaluate((data) => {
    const e = window.__ENG;
    const session = document.querySelector(".tab.active").dataset.sessionId;
    const send = (s) => e.emit("conn://raw", { session, b64: btoa(s) });
    const bytes = data.join("\r") + "\r";
    send(bytes.slice(0, 3));
    send(bytes.slice(3));
  }, lines);
  const waitForSamples = (n) => page.waitForFunction((count) => window.samples.length >= count, n, { timeout: 8000 });

  await show("protocol");
  await ui("[data-proto=can]").click();
  await ui("[data-can-file]").setInputFiles({ name: "drive.dbc", mimeType: "text/plain", buffer: Buffer.from(dbc) });
  await ui("[data-can-db].ok").waitFor();
  await page.waitForFunction(() => window.__ENG.listening("conn://raw"));
  await feed([frames[0]]);
  await page.waitForFunction(() => document.querySelector("[data-can-frames]").value.includes("Temp=-42"));
  check(lang + " 仅导入 DBC 不会自动转发", await source.inputValue() === "stream");
  await ui("[data-can-plot]").check();
  await ui("[data-can-filter]").fill("hidden");
  // 缺口前后各半帧，拼起来恰好是合法帧。不能把它作为第 5 个样本送给绘图。
  await page.evaluate((frame) => {
    const session = document.querySelector(".tab.active").dataset.sessionId;
    window.__ENG.emit("conn://raw", { session, b64: btoa(frame.slice(0, 4)) });
    window.__ENG.emit("conn://raw", { session, b64: btoa(frame.slice(4) + "\r"), skipped: 4096 });
  }, frames[0]);
  await feed(frames);
  await show("plot");
  await waitForSamples(4);
  await canvas.waitFor();
  check(lang + " 过滤不影响信号转发，Plot 收到 4 个有序样本", await page.evaluate(() => window.samples.join()) === values.join());
  check(lang + " 真实绘图页自动选中协议源并显示通道",
    await source.inputValue() === "protocol" &&
    (await source.locator("option:checked").textContent()) === (lang === "zh" ? "协议信号" : "Protocol") &&
    (await ui(".analysis-legend").textContent()).includes("123.Temp"));
  const points = ui("#plot-info .n");
  const total = (n) => (lang === "zh" ? "总点数 " : "Total points ") + n;
  check(lang + " 点数来自协议信号而非原始解析器", await points.textContent() === total(4), await points.textContent());
  const before = await canvas.evaluate((c) => c.toDataURL());
  await feed([...frames].reverse());
  await waitForSamples(8);
  // 第二批没有触发任何按钮或手动 tick，必须由前端定时刷新绘制。
  await page.waitForFunction((old) => document.querySelector(".analysis-canvas canvas").toDataURL() !== old, before, { timeout: 8000 });
  const pixels = await canvas.evaluate((c) => {
    const rgb = c.getContext("2d").getImageData(0, 0, c.width, c.height).data;
    let n = 0;
    for (let i = 0; i < rgb.length; i += 4)
      if (rgb[i + 3] > 150 && rgb[i + 2] - rgb[i] > 100) n++;
    return n;
  });
  check(lang + " 波形有可见曲线，定时刷新追加且不重复", pixels > 100 &&
    await page.evaluate(() => window.samples.join()) === values.concat([...values].reverse()).join(), pixels);
  check(lang + " 新数据更新总点数", await points.textContent() === total(8), await points.textContent());
  await source.selectOption("stream");
  await page.waitForFunction((text) => document.querySelector("#plot-info .n").textContent === text, total(0), { timeout: 8000 });
  check(lang + " 可以切回原始流并恢复计数", await ui("#plot-main").isVisible());
  await source.selectOption("protocol");
  await canvas.waitFor();
  await page.waitForFunction(() => {
    const tabs = JSON.parse(localStorage.getItem("maxcom.tabs.v2"));
    const snap = JSON.parse(tabs.tabs[0].snap.protjson);
    return snap["can:plot"] === "1" && snap["can:filter"] === "hidden";
  });
  await page.reload();
  await page.waitForFunction(() => window.__MAXCOM_READY__ && window.__ENG.listening("conn://raw"));
  await show("protocol");
  await ui("[data-can-db].ok").waitFor();
  check(lang + " 重载恢复 CAN 选中、DBC、过滤和转发开关", await ui("[data-can-plot]").isChecked() &&
    await ui("[data-can-filter]").inputValue() === "hidden" && (await ui("[data-can-db]").textContent()).includes("drive.dbc"));
  await feed(frames);
  await show("plot");
  await waitForSamples(4);
  await canvas.waitFor();
  check(lang + " 恢复后新数据仍走 Plot", await page.evaluate(() => window.samples.join()) === values.join());
  await page.click("#tab-new");
  await show("plot");
  check(lang + " 新标签不显示旧标签的信号", await source.inputValue() === "stream" && !await canvas.isVisible());
  await page.context().close();
}
await app.finish();
