// 真实页面 + 内存后端。测试不访问物理端口，不写入导出文件。
import { startApp, check, cur } from "./app-harness.mjs";

const app = await startApp("自动化回归");
const page = await app.open({ tauri: true });
const ui = (q) => page.locator(cur(q));
const panel = ui("#page-automation");
const btn = (name) => panel.locator(`[data-auto="${name}"]`);
const steps = panel.locator('[data-section="steps"] .auto-row');
const rules = panel.locator('[data-section="rules"] .auto-row');
const open = ui('#sidebar [data-page="automation"]');
const load = (config) => panel.locator('[type="file"]').setInputFiles({
  name: "automation.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify(config)),
});
await page.evaluate(() => {
  const api = window.__TAURI_INTERNALS__;
  const original = api.invoke;
  const engine = window.__ENG;
  engine.runs = [];
  api.invoke = async (command, args) => {
    if (command === "automation_run") {
      engine.runs.push(args);
      return new Promise((resolve) => { engine.done = resolve; });
    }
    if (command === "automation_control" && args.stop) engine.done("stopped");
    if (command === "plugin:dialog|save") return "memory.json";
    if (command === "save_text_file") {
      engine.saved = JSON.parse(args.contents);
      return args.contents.length;
    }
    return original(command, args);
  };
});
await open.click();
check("默认不启动", await btn("run").isDisabled() && await btn("watch").isDisabled());
await btn("addStep").click();
await steps.nth(0).locator("textarea").fill("AT");
await btn("addStep").click();
await steps.nth(1).locator("select").selectOption("wait");
await steps.nth(1).locator("textarea").fill("OK");
await steps.nth(1).locator('[data-auto="up"]').click();
check("可调整步骤顺序", await steps.first().locator("textarea").inputValue() === "OK");
await btn("run").click();
check("未连接时不发起调用", await page.evaluate(() => !window.__ENG.runs.length));
const config = {
  version: 1, repeat: 2,
  rules: [{ enabled: true, mode: "regex", pattern: "ERR.*", cooldown_ms: 500, action: "alert", value: "<b>alarm</b>" }],
  steps: [{ kind: "text", mode: "text", value: "AT", ms: 0 }, { kind: "wait", mode: "text", value: "OK", ms: 1500 }],
  captureDir: "ignored", password: "ignored",
};
await load(config);
await rules.first().waitFor();
check("导入后不重启规则", !await rules.locator("input[type=checkbox]").isChecked() && await btn("watch").isDisabled());
await load({ version: 1, rules: [], steps: [{ kind: "invalid" }] });
await panel.getByText(/配置文件无效/).waitFor();
check("无效导入不覆盖现有配置", await steps.count() === 2 && await rules.count() === 1);
await btn("export").click();
await page.waitForFunction(() => !!window.__ENG.saved);
const saved = await page.evaluate(() => window.__ENG.saved);
check("导出仅保留可编辑配置", saved.repeat === 2 && saved.rules[0].enabled === false && !saved.password && !saved.captureDir);
await rules.locator("input[type=checkbox]").check();
await ui("#connect-btn").click();
await page.waitForFunction(() => Object.values(window.__ENG.sess).some((s) => s.active));
await btn("run").click();
await page.waitForFunction(() => window.__ENG.runs.length === 1);
check("运行期间锁定编辑", await btn("addStep").isDisabled() && await btn("import").isDisabled());
const emit = (update) => page.evaluate((update) => window.__ENG.runs[0].updates.onmessage(update), update);
await emit({ event: "begin", index: 0, round: 1 });
check("当前步骤实时高亮", await steps.first().getAttribute("data-result") === "current");
await emit({ event: "step", result: { round: 1, index: 0, elapsed_ms: 7, pass: true } });
await emit({ event: "trigger", index: 0, action: "alert", elapsed_ms: 15, detail: "<b>alarm</b>" });
check("显示通过及耗时", (await steps.first().textContent()).includes("7 ms"));
check("告警以纯文本显示", (await panel.locator("li").first().textContent()).includes("<b>alarm</b>") && !await panel.locator("li b").count());
await emit({ event: "step", result: { round: 1, index: 1, elapsed_ms: 1500, pass: false } });
check("失败步骤高亮", await steps.nth(1).getAttribute("data-result") === "fail");
await btn("stop").click();
await btn("report").click();
await page.waitForFunction(() => !!window.__ENG.saved.results);
const report = await page.evaluate(() => window.__ENG.saved);
check("报告含步骤与规则结果", report.status === "stopped" && report.results.length === 2 && report.triggers.length === 1
  && report.steps.join(",") === "text,wait" && report.repeat === 2);
await btn("watch").click();
await page.waitForFunction(() => window.__ENG.runs.length === 2);
check("规则模式不执行序列", await page.evaluate(() => !window.__ENG.runs[1].plan.steps.length));
await ui("#connect-btn").click();
await page.waitForFunction(() => window.__ENG.calls.filter(([cmd, args]) => cmd === "automation_control" && args.stop).length >= 2);
check("断开连接同时停止自动化", await btn("stop").isDisabled());
await page.evaluate(() => {
  const session = window.__ENG.runs[0].session;
  window.__ENG.emit("conn://state", { session, state: { connected: true, phase: "connected", label: "Offline replay" } });
});
await btn("run").click();
check("离线回放拒绝运行", await page.evaluate(() => window.__ENG.runs.length === 2));
await page.setViewportSize({ width: 720, height: 540 });
check("窄窗口不横向溢出", await panel.evaluate((el) => el.scrollWidth <= el.clientWidth + 1));
await app.finish();
