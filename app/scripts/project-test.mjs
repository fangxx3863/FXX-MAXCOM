// 通过桌面 IPC 边界检查工程、回放和标签隔离，磁盘格式与真实接收流水线另有 Rust 测试。
import { startApp, check, cur } from "./app-harness.mjs";

const app = await startApp("工程与离线回放");
const page = await app.open({tauri: {ports:["COM3","COM7"]}});
page.setDefaultTimeout(8000);
const ui = (sel) => page.locator(cur(sel));
await page.evaluate(() => {
  const api = window.__TAURI_INTERNALS__;
  const original = api.invoke;
  const progress = { playing:false, finished:false, position_ms:0, duration_ms:2000, speed:1, timed:true };
  api.invoke = async (cmd, args) => {
    if (cmd === "plugin:dialog|save") return "C:/tests/串口.maxcomprj";
    if (cmd === "plugin:dialog|open") return "C:/tests/input";
    if (cmd === "project_export") { window.saved = args.project; return; }
    if (cmd === "project_open") return { name:"恢复工程",snapshot: {...window.saved.snapshot,"conn.port":"COM7","conn.sshpass":"ignored"} };
    if (cmd === "replay_open") {
      window.format = args.format;
      // 刻意不发推送，检验回放开始后的主动状态核对。
      window.__ENG.sess[args.session] = { active: {type:"replay"}, attempt:0, gen:0 };
      return progress;
    }
    if (cmd === "replay_stop") {
      window.stopped = true;
      window.__ENG.sess[args.session].active = null;
      return;
    }
    if (cmd === "replay_control") {
      const {action, value} = args.control;
      if (action === "play" || action === "pause") progress.playing = action === "play";
      if (action === "speed") progress.speed = value;
      if (action === "seek") progress.position_ms=value;
      window.progress=progress;
      return progress;
    }
    return original(cmd,args);
  };
});
const settings = () => ui('[data-page="settings"]').click();
const project = (name) => ui(".project-files").getByRole("button", {name});
const bar = ui(".replay-bar");
const replayButton = (name) => bar.getByRole("button",{name});
await settings();
await ui("#ssh-pass").evaluate(el=>el.value="must-not-export");
await project("导出工程").click();
await page.waitForFunction(()=>!!window.saved);
const saved=await page.evaluate(()=>window.saved);
check("工程保留连接、命令、绘图及规则",saved.name==="串口" && ["conn.baud","msjson","plot.ch","rulesjson"].every(k=>k in saved.snapshot));
check("导出不带 SSH 密码",!("conn.sshpass" in saved.snapshot));
await project("打开工程").click();
await page.waitForFunction(()=>document.querySelectorAll(".session-ui").length===2);
check("独立标签恢复端口",(await ui(".tb-target .dd:not(.hidden) .dd-label").first().textContent()).includes("COM7"));
check("忽略导入密码",await ui("#ssh-pass").inputValue()==="");
check("不自动连接或发送",await page.evaluate(()=>!window.__ENG.calls.some(([cmd])=>["connect","send"].includes(cmd))));
// 离线时就能预先勾上循环和定时发送。进入回放必须使旧任务全部失效。
await ui("#send-input").fill("timer");
await ui("#timer-ms").fill("50");
await ui("#timer-send").check();
await ui("#ms-loop").evaluate(el => { el.checked = true; el.dispatchEvent(new Event("change")); });
await settings();
await ui(".project-actions select").selectOption("hex_log");
await project("回放抓包文件").click();
await bar.waitFor({state:"visible"});
check("加载后只读待播放",await page.evaluate(()=>window.format==="hex_log") && await replayButton("播放").isVisible());
const sent = () => page.evaluate(() => window.__ENG.calls.filter(([cmd]) => cmd === "send").length);
const count = await sent();
check("回放停止原有定时和多条发送", !(await ui("#timer-send").isChecked()) && !(await ui("#ms-loop").isChecked()));
check("回放时禁用发送、定时、循环和文件", (await Promise.all(
  ["#send-btn", "#timer-send", "#ms-loop", "#direct-input", "#file-btn"].map(id => ui(id).isDisabled()),
)).every(Boolean));
await ui("#topbar .tb-params input.dd-input").fill("9600");
await page.keyboard.press("Tab");
await page.waitForTimeout(160);
check("回放期间改波特率不启动物理连接", await page.evaluate(() =>
  !window.__ENG.calls.some(([cmd]) => cmd === "connect" || cmd === "disconnect")));
await replayButton("播放").click();
await replayButton("暂停").click();
await bar.locator("select").selectOption("2");
await bar.locator("input").evaluate(el=>{el.value="560";el.dispatchEvent(new Event("change"));});
await page.waitForFunction(()=>window.progress?.position_ms===560);
check("暂停后变速定位",await page.evaluate(()=>!window.progress.playing && window.progress.speed===2));
await ui('[data-page="plot"]').click();
check("切换到绘图页面仍可控制回放",await bar.isVisible());
await replayButton("停止").click();
check("停止回放",await page.evaluate(()=>window.stopped) && !(await bar.isVisible()));
await ui('[data-page="logview"]').click();
await ui("#connect-btn").click();
await page.waitForFunction(() => window.__ENG.calls.some(([cmd]) => cmd === "connect"));
await page.waitForTimeout(200);
check("回放停止后重连不会误发", await sent() === count && !(await ui("#timer-send").isChecked()));
await ui("#send-btn").click();
await page.waitForFunction((n) => window.__ENG.calls.filter(([cmd]) => cmd === "send").length > n, count);
check("恢复实时连接后仍可手动发送", await sent() === count + 1);
await settings();
await page.evaluate(() => { window.saved.snapshot.rulesjson = JSON.stringify({ filters: [{mode:"string",pattern:7}] }); });
await project("打开工程").click();
await page.waitForFunction(() => document.body.textContent.includes("Invalid rule"));
check("不把损坏的规则装进新标签", await page.locator(".session-ui").count() === 2);
await app.finish();
