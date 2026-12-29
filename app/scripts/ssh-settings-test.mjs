// SSH 表单、凭据和映射。只查看假 Tauri 收到的参数，不访问密钥文件或网络端口。
import { check, cur } from "./app-harness.mjs";

export async function testSshSettings(app) {
  // 挂起首次握手，检查连接中的状态后再主动完成，避免依赖机器调度速度。
  const page = await app.open({ tauri: { delay: { connect: 0, disconnect: 0, open: 60000 } } });
  const ui = (sel) => page.locator(cur(sel));
  const mode = async () => {
    await ui(".tb-type .dd-face").click();
    await page.locator(".dd-popup:not(.hidden)").getByText("SSH", { exact: true }).click();
  };
  const key = ui("#ssh-key-btn"), map = ui("#ssh-map-btn"), password = ui("#ssh-pass");
  const path = "/fixtures/ssh/identity", phrase = "test-passphrase-only";
  const rows = ui("#ssh-map-rows button");
  const add = async (remote, local) => {
    await ui("#ssh-remote-port").fill(String(remote));
    await ui("#ssh-local-port").fill(String(local));
    await ui("#ssh-map-add").click();
  };
  const last = (name) => page.evaluate((cmd) => window.__ENG.calls.filter(([c]) => c === cmd).at(-1)?.[1], name);
  await page.evaluate((path) => {
    const api = window.__TAURI_INTERNALS__, invoke = api.invoke;
    api.invoke = (cmd, args) => {
      if (cmd === "plugin:dialog|open") return Promise.resolve(path);
      if (cmd === "set_ssh_forwards" && window.__ENG.rejectMap) return Promise.reject("test: port busy");
      return invoke(cmd, args);
    };
  }, path);

  check("串口模式隐藏 SSH 操作", await key.isHidden() && await map.isHidden());
  await mode();
  check("SSH 显示凭据和映射，默认可填密码", await key.isVisible() && await map.isVisible() && await password.isVisible());
  await ui(".tb-target .dd-input:visible").fill("device.invalid");
  await ui("#ssh-user").fill("tester");
  await password.fill("old-password");
  await key.click();
  await ui("#ssh-key-path").fill("/fixtures/cancelled");
  await page.keyboard.press("Escape");
  await key.click();
  check("Esc 丢弃凭据草稿", !(await ui("#ssh-key-path").inputValue()));
  await ui("#ssh-key-passphrase").fill(phrase);
  await ui("#ssh-key-apply").click();
  check("仅填口令不能提交", await ui("#ssh-key-dialog").isVisible() && !!(await ui("#ssh-key-error").innerText()));
  await ui("#ssh-key-browse").click();
  await page.waitForFunction((p) => document.querySelector("#ssh-key-path").value === p, path);
  await ui("#ssh-key-passphrase").fill(phrase);
  await ui("#ssh-key-apply").click();
  check("指定私钥后隐藏普通密码", await password.isHidden());

  await map.click();
  for (const [remote, local] of [[0, 1234], [65536, 1234], [22, 1.5], [22, 0], [22, 65536]]) {
    await add(remote, local);
    check("拒绝非法端口 " + remote + "/" + local, !(await rows.count()) && !!(await ui("#ssh-map-error").innerText()));
  }
  await add(1, 65535);
  check("端口上下界有效", (await rows.count()) === 1);
  await rows.first().click();
  await add(8000, 18000);
  await add(8080, 18000);
  check("拒绝重复本地端口", (await rows.count()) === 1 && !!(await ui("#ssh-map-error").innerText()));
  await ui("#ssh-remote-port").fill("");
  await ui("#ssh-local-port").fill("");
  await ui("#ssh-map-apply").click();
  check("连接前只保存本标签页配置", !(await last("set_ssh_forwards")));

  await page.click("#tab-new");
  const store = await page.evaluate(() => localStorage.getItem("maxcom.tabs.v2"));
  check("快照不记录私钥路径、口令或映射", !!store && !store.includes(path) && !store.includes(phrase) && !store.includes("18000"));
  await mode();
  await map.click();
  check("新标签不继承私钥和映射", await password.isVisible() && !(await rows.count()));
  await page.keyboard.press("Escape");
  await page.locator("#tabstrip .tab").first().click();
  await ui("#connect-btn").click();
  await page.waitForFunction(() => Object.values(window.__ENG.sess).some((s) => s.attempt));
  const first = await last("connect");
  check("私钥连接不混入密码", first.config.type === "ssh" && first.config.host === "device.invalid" &&
    first.config.username === "tester" && !first.config.password && first.sshKey?.path === path && first.sshKey.passphrase === phrase);
  check("连接携带本地端口和远端端口", first.sshForwards?.length === 1 &&
    first.sshForwards[0].local_port === 18000 && first.sshForwards[0].remote_port === 8000);
  check("握手期间禁用映射", await map.isDisabled());
  await page.evaluate(({ session, config }) => {
    const e = window.__ENG, s = e.sess[session];
    s.attempt = 0;
    s.active = config;
    e.delay.open = 0;
    e.emit("conn://state", { session, state: { connected: true, phase: "connected", kind: "ssh", label: "SSH test" } });
  }, first);

  await map.click();
  await add(8080, 18080);
  await ui("#ssh-map-apply").click();
  await ui("#ssh-map-dialog").waitFor({ state: "hidden" });
  const update = await last("set_ssh_forwards");
  check("在线新增映射通过当前会话下发", update?.session === first.session && update.forwards?.length === 2 &&
    update.forwards.some((m) => m.local_port === 18080 && m.remote_port === 8080));
  await map.click();
  await rows.first().click();
  await page.evaluate(() => { window.__ENG.rejectMap = true; });
  await ui("#ssh-map-apply").click();
  check("在线应用失败保留弹窗并提示", await ui("#ssh-map-dialog").isVisible() && !!(await ui("#ssh-map-error").innerText()));
  await page.keyboard.press("Escape");
  await map.click();
  check("失败和 Esc 均不覆盖旧映射", (await rows.count()) === 2);
  await page.evaluate(() => { window.__ENG.rejectMap = false; });
  await rows.first().click();
  await rows.first().click();
  await ui("#ssh-map-apply").click();
  await ui("#ssh-map-dialog").waitFor({ state: "hidden" });
  check("在线清空映射下发空列表", (await last("set_ssh_forwards")).forwards.length === 0);

  await ui("#connect-btn").click();
  await ui("#conn-state.off").waitFor();
  await key.click();
  await ui("#ssh-key-clear").click();
  await ui("#ssh-key-apply").click();
  await password.fill("test-password");
  await ui("#connect-btn").click();
  await ui("#conn-state.on").waitFor();
  const second = await last("connect");
  check("清空私钥后恢复密码登录", !second.sshKey && second.config.password === "test-password");
  await page.context().close();

  // 用先前落盘的快照启动英文版，旧会话恢复为密码/默认身份，不含上次的临时设置。
  const en = await app.open({ lang: "en", tauri: true, storage: { "maxcom.tabs.v2": store } });
  await en.locator("#tabstrip .tab").first().click();
  const mapping = en.locator(cur("#ssh-map-btn"));
  check("恢复后英文操作按钮可用", (await en.locator(cur("#ssh-key-btn")).innerText()) === "Credentials" &&
    (await mapping.innerText()) === "Mapping");
  await mapping.click();
  check("重启不恢复密钥和映射", await en.locator(cur("#ssh-pass")).isVisible() &&
    !(await en.locator(cur("#ssh-map-rows button")).count()));
  await en.context().close();
}
