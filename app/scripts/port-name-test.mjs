// 真实串口下拉 + 假 Tauri：端口显示名称可变，但选择、快照和连接标识只能用原始设备名。
import { check, cur } from "./app-harness.mjs";

const ports = [
  { device: "COM3", description: "USB Serial Device (COM3)", usb_product: "Dual Sensor" },
  { device: "COM5", description: "USB 串行设备 (COM5)", usb_product: "Dual Sensor" },
  { device: "COM7", description: "Acme Sensor (COM7)", usb_product: "Acme Board" },
  { device: "COM8", description: "USB Serial Port", usb_product: "Gauge" },
  { device: "COM9", description: "Other generic driver", system_generic: true, usb_product: "Scope (COM9)" },
  { device: "COM1", description: "USB Serial Device (COM1)", usb_product: "Probe COM10" },
  { device: "COM12", description: "Legacy adapter (COM12)" },
  { device: "COM13", description: "" },
];
const id = (port) => new RegExp("\\b" + port + "\\b", "i");
const name = (labels, port) => labels.find((s) => id(port).test(s)) ?? "";
const options = async (p) => (await p.locator(cur("#set-port-name option")).allTextContents()).map((s) => s.trim()).join("|");

export async function testPortNames(app) {
  const page = await app.open({ tauri: { ports }, storage: { "maxcom.settings": JSON.stringify({ theme: "dark" }) } });
  const ui = (sel) => page.locator(cur(sel));
  const dd = ui(".tb-target .dd:not(.hidden)");
  const face = dd.locator(".dd-label");
  const setting = ui("#set-port-name");
  const items = page.locator(".dd-popup:not(.hidden) .dd-item");
  const labels = async () => {
    await dd.locator(".dd-face").click();
    const names = await items.allTextContents();
    await page.keyboard.press("Escape");
    return names;
  };
  const pick = async (port) => {
    await dd.locator(".dd-face").click();
    await items.filter({ hasText: id(port) }).click();
  };
  const connects = () => page.evaluate(() => window.__ENG.calls.filter(([cmd]) => cmd === "connect").map(([, a]) => a.config));
  const refresh = async (list) => {
    await page.evaluate((v) => { window.__ENG.ports = v; }, list);
    await ui("#refresh-ports").click();
  };
  await ui("#sidebar [data-page=settings]").click();
  check("旧设置默认自动模式，中文名称选项齐全", await setting.inputValue() === "auto" &&
    await options(page) === "自动|系统友好名称|USB 产品名 (iProduct)");
  const auto = await labels();
  check("自动模式识别中英文通用名称，同名设备各有端口号", auto.length === ports.length &&
    ["COM3", "COM5"].every((p) => name(auto, p).includes("Dual Sensor")) && name(auto, "COM3") !== name(auto, "COM5"), auto);
  check("自动模式保留具体的系统友好名称", name(auto, "COM7").includes("Acme Sensor") && !name(auto, "COM7").includes("Acme Board"));
  check("识别 USB Serial Port 和后端通用名标记", name(auto, "COM8").includes("Gauge") && name(auto, "COM9").includes("Scope"));
  check("产品名含相同 COM 号时不重复，COM10 不能代替 COM1", (name(auto, "COM9").match(/COM9/gi) ?? []).length === 1 &&
    name(auto, "COM1").includes("Probe COM10"));

  await pick("COM5");
  await ui("#connect-btn").click();
  await ui("#conn-state.on").waitFor();
  await setting.selectOption("system");
  const system = await labels();
  check("系统模式立即更新选中项并保留单个 COM 号", (await face.textContent()).includes("USB 串行设备") &&
    (name(system, "COM5").match(/COM5/gi) ?? []).length === 1 && name(system, "COM3").includes("USB Serial Device"));
  const calls = await connects();
  check("显示偏好不重连，实际连接仍按 COM5", calls.length === 1 && calls[0].type === "serial" && calls[0].port === "COM5" &&
    await ui("#conn-state.on").isVisible());
  await ui("#connect-btn").click();
  await ui("#conn-state.off").waitFor();

  await page.click("#tab-new");
  await pick("COM7");
  await ui("#sidebar [data-page=settings]").click();
  check("新标签继承系统模式", await setting.inputValue() === "system");
  await setting.selectOption("product");
  const product = await labels();
  check("产品优先模式覆盖具体友好名", (await face.textContent()).includes("Acme Board") && !(await face.textContent()).includes("Acme Sensor"));
  check("旧数据缺少产品名时回退到描述或设备名", name(product, "COM12").includes("Legacy adapter") && name(product, "COM13") === "COM13");
  check("后台标签选中项同步重绘", (await page.locator(".session-ui.hidden-session .tb-target .dd:not(.hidden) .dd-label").textContent()).includes("Dual Sensor"));
  await page.locator("#tabstrip .tab").first().click();
  const saved = await page.evaluate(() => ({
    mode: JSON.parse(localStorage.getItem("maxcom.settings")).portName,
    targets: JSON.parse(localStorage.getItem("maxcom.tabs.v2")).tabs.map((tab) => tab.snap["conn.port"]),
  }));
  check("偏好全局保存，标签快照只存各自的端口号", saved.mode === "product" && saved.targets.join() === "COM5,COM7", saved);
  await page.reload();
  await page.waitForFunction(() => window.__MAXCOM_READY__);
  check("重启恢复模式及同名设备中原来选中的那台", await setting.inputValue() === "product" &&
    id("COM5").test(await face.textContent()) && (await face.textContent()).includes("Dual Sensor"));

  await refresh(ports.filter((p) => p.device !== "COM5"));
  check("同名设备仍在也不换端口，标记未接入", /未接入/.test(await face.textContent()) && id("COM5").test(await face.textContent()));
  await ui("#sidebar [data-page=settings]").click();
  await setting.selectOption("system");
  check("未接入时切换仍保留端口并更新名称", /未接入.*USB 串行设备.*COM5/.test(await face.textContent()));
  await setting.selectOption("product");
  await refresh([...ports].reverse().map((p) => p.device === "COM5" ? { ...p, usb_product: "Replacement" } : p));
  const back = await face.textContent();
  check("重新枚举顺序变化后仍选 COM5，并显示新产品名", id("COM5").test(back) && back.includes("Replacement") && !back.includes("未接入"), back);
  await ui("#set-reset").click();
  check("恢复默认重新使用自动模式", await setting.inputValue() === "auto" && id("COM5").test(await face.textContent()));
  await page.context().close();

  const en = await app.open({ lang: "en", tauri: { ports } });
  await en.click(cur("#sidebar [data-page=settings]"));
  check("英文设置显示对应文案", await options(en) === "Auto|System friendly name|USB product name (iProduct)");
  await en.context().close();
}
