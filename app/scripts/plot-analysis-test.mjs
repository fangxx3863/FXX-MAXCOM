// 浏览器中的真实控件、画布与快照。按样本序号推进演示源，触发结果与机器速度无关。
import { check, startApp, cur } from "./app-harness.mjs";

const app = await startApp("绘图分析");
const page = await app.open();
const pick = (key) => page.locator(cur('[data-analysis="' + key + '"]'));
const status = page.locator(cur(".analysis-status"));
const canvas = page.locator(cur(".analysis-canvas canvas"));
const feed = (count) => page.evaluate((n) => window.__MAXCOM_PLOT_PROBE__.feed(n), count);
const wait = (value) => page.waitForFunction((s) =>
  document.querySelector(".session-ui:not(.hidden-session) .analysis-status")?.textContent.includes(s), value, { timeout: 8000 });
const enter = async (key, text) => {
  await pick(key).fill(text);
  await pick(key).press("Tab");
};
const open = () => page.locator(cur('#sidebar button[data-page="plot"]')).click();
await feed(0);
await open();
await page.locator(cur("#plot-clear")).click();
await page.waitForTimeout(120);
await feed(550);
check("默认使用原有时域视图", await page.locator(cur("#plot-main")).isVisible());
await pick("fft").click();
await pick("x").selectOption("2");
await enter("rate", "200");
await wait("50 Hz");
check("CH3 在 200 Hz 采样率下的主频为 50 Hz", await canvas.isVisible(), await status.textContent());
await pick("window").selectOption("hamming");
await pick("unit").selectOption("db");
await wait("50 Hz");
check("幅度单位与窗函数可切换", (await page.locator(cur(".analysis-legend")).innerText()).includes("dB"));
await pick("xy").click();
await pick("style").selectOption("dots");
await wait("实时");
const plotImage = () => canvas.evaluate((c) => c.toDataURL());
const dots = await plotImage();
await pick("style").selectOption("path");
await wait("实时");
check("XY 散点与轨迹均可显示", dots.length > 2000 && dots !== await plotImage());
await pick("time").click();
await pick("math").check();
await enter("formula", "diff(avg(CH2, 3))");
await wait("实时");
check("时域叠加数学通道", (await page.locator(cur(".analysis-legend")).innerText()).includes("diff(avg(CH2, 3))"));
await enter("formula", "bad(CH1)");
await wait("表达式无效");
check("非法表达式清空旧图并提示", !await canvas.isVisible());
await enter("formula", "CH2 - CH1");
await pick("length").selectOption("64");
await pick("trigger").selectOption("single");
await pick("edge").selectOption("falling"); // 演示 CH1 在第 600 点由 1500 跳到 500
await enter("level", "1000");
await wait("等待触发");
await feed(300);
await wait("单次已锁存");
const captured = await plotImage();
await feed(1300);
await page.waitForTimeout(140);
check("再来两个周期，单次触发仍锁存原窗口", captured === await plotImage());
await pick("arm").click();
await wait("等待触发");
check("重新布防时忽略历史越沿", !await canvas.isVisible());
await pick("trigger").selectOption("off");
await pick("fft").click();
await page.waitForFunction(() => {
  const store = JSON.parse(localStorage.getItem("maxcom.tabs.v2"));
  const cfg = JSON.parse(store.tabs[0].snap["plot.analysis"]);
  return cfg.mode === "fft" && cfg.window === "hamming" && cfg.trigger === "off" && cfg.formula === "CH2 - CH1";
});
await page.reload();
await page.waitForFunction(() => window.__MAXCOM_READY__);
await open();
check("重新打开保持 FFT 窗、数学表达式和采样率",
  await pick("window").inputValue() === "hamming" && await pick("formula").inputValue() === "CH2 - CH1" &&
  await pick("rate").inputValue() === "200");
await page.click("#tab-new");
await open();
check("另一标签独立使用默认时域", !await canvas.isVisible() && !await pick("math").isChecked());
await app.finish();
