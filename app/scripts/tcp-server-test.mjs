// 真实浏览器 + 假 Tauri：只模拟本会话的监听和客户端变化，不打开网络端口。
import { check, cur } from "./app-harness.mjs";

async function mode(page, name) {
  await page.click(cur(".tb-type .dd-face"));
  await page.locator(".dd-popup:not(.hidden)").getByText(name, { exact: true }).click();
}

export async function testTcpServer(app) {
  const page = await app.open({ tauri: true });
  const ui = (sel) => page.locator(cur(sel));
  const bind = ui("#tcp-bind"), port = ui("#tcp-port"), connect = ui("#connect-btn");
  const input = ui("#send-input"), send = ui("#send-btn"), label = ui("#conn-label");
  const host = ui(".tb-target .dd-input:visible");
  const calls = (cmd) => page.evaluate((name) =>
    window.__ENG.calls.filter(([c]) => c === name).map(([, args]) => args), cmd);

  await mode(page, "TCP 客户端");
  await host.fill("client.invalid");
  await mode(page, "TCP 服务器");
  check("监听默认使用本机和端口 8888", await bind.inputValue() === "127.0.0.1" && await port.inputValue() === "8888");
  check("服务器未启动时不自动重连、不能发送", await ui("#auto-reconnect").isHidden() &&
    await connect.innerText() === "开始监听" && await send.isDisabled());
  await bind.fill("127.0.0.2");
  await port.fill("9100");
  await mode(page, "TCP 客户端");
  check("切回客户端保留远端目标和手填端口", await bind.isHidden() && await host.inputValue() === "client.invalid" &&
    await port.inputValue() === "9100" && await ui("#auto-reconnect").isVisible());
  await mode(page, "TCP 服务器");
  await page.click("#tab-new");
  await page.locator("#tabstrip .tab").first().click();
  await page.reload();
  await page.waitForFunction(() => window.__MAXCOM_READY__);
  check("恢复本地地址和端口，重启不自动监听", await bind.isVisible() && await bind.inputValue() === "127.0.0.2" &&
    await port.inputValue() === "9100" && !(await calls("connect")).length);

  await connect.click();
  await ui("#conn-state.listening").waitFor();
  const { session, config } = (await calls("connect")).at(-1);
  const peer = (address, notify = true) => page.evaluate(([sid, value, emit]) =>
    window.__ENG.tcpPeer(sid, value, emit), [session, address, notify]);
  check("启动使用本地绑定配置", config.type === "tcp_server" && config.host === "127.0.0.2" && config.port === 9100);
  check("等待时显示监听地址、停止按钮和标签圆点", /等待客户端/.test(await label.textContent()) &&
    (await label.textContent()).includes("127.0.0.2:9100") && await connect.innerText() === "停止监听" &&
    await page.isVisible(".tab.active .tab-dot.listening"));
  await input.fill("server reply");
  await input.press("Control+Enter");
  check("等待中禁止普通、快捷键、定时和循环发送", await send.isDisabled() && await ui("#timer-send").isDisabled() &&
    await ui("#ms-loop").isDisabled() && !(await calls("send")).length);

  await page.click(".tb-drag", { button: "right" });
  await page.click(".ctx-menu .ctx-item");
  check("爆炸视图区分等待和已连接", await page.isVisible(".explode-tile-live.listening"));
  const first = "127.0.0.1:49001", second = "127.0.0.1:49002";
  await peer(first);
  check("接入后爆炸视图圆点点亮", await page.isVisible(".explode-tile-live.on"));
  await page.keyboard.press("Escape");
  check("客户端接入后显示两端地址并允许发送", (await label.textContent()).includes(first) &&
    (await label.textContent()).includes("127.0.0.2:9100") && await send.isEnabled());
  await send.click();
  const sent = await calls("send");
  check("回复发送到当前会话", sent.length === 1 && sent[0].session === session && sent[0].payload.text === "server reply");
  await page.evaluate((session) => window.__ENG.emit("conn://entries", {
    session, epoch_anchor_ms: Date.now(),
    items: [{ ts_ms: 0, text: "client hello", segments: [{ text: "client hello" }], raw_hex: "", partial: false, dir: "rx" }],
  }), session);
  await page.waitForFunction((s) => document.querySelector(s).textContent.includes("client hello"), cur("#log-view"));
  check("客户端数据进入本标签页", (await ui("#log-view .log-content").allTextContents()).includes("client hello"));

  // 客户端状态可能早于上一批日志。只在收到引擎的有序封行条目时结束上一位的半行。
  const log = (items) => page.evaluate(([session, entries]) => window.__ENG.emit("conn://entries", {
    session, epoch_anchor_ms: Date.now(),
    items: entries.map(([text, partial]) => ({ ts_ms: 1, text, segments: text ? [{ text }] : [], raw_hex: "", partial, dir: "rx" })),
  }), [session, items]);
  await log([["old", true]]);

  // 暂扣一条旧连接快照，在相同监听地址上更换客户端，旧查询不能把界面切回去。
  await page.evaluate((sid) => {
    const api = window.__TAURI_INTERNALS__, invoke = api.invoke;
    api.invoke = (cmd, args) => {
      const result = invoke(cmd, args);
      if (cmd === "send" && args.payload.hex?.length === 1024 && !window.__ENG.finishChunk) {
        return new Promise((resolve) => { window.__ENG.finishChunk = () => resolve(result); });
      }
      if (cmd !== "conn_state" || args.session !== sid || window.__ENG.replyOld) return result;
      return new Promise((resolve) => { window.__ENG.replyOld = () => resolve(result); });
    };
  }, session);
  await page.waitForFunction(() => !!window.__ENG.replyOld, null, { timeout: 5000 });
  await ui("#timer-ms").fill("50");
  await ui("#timer-send").check();
  await ui("#toggle-multistr").click();
  await ui("#ms-loop").check();
  await page.waitForFunction(() => window.__ENG.calls.filter(([c]) => c === "send").length >= 3);
  // 暂扣第一个文件块，再排队一条手动发送。更换客户端后两条路径都不能继续。
  await ui("#file-input").setInputFiles({ name: "test.bin", mimeType: "application/octet-stream", buffer: Buffer.alloc(513, 1) });
  await page.waitForFunction(() => !!window.__ENG.finishChunk);
  await input.fill("old peer only");
  await input.press("Control+Enter");
  await peer(second);
  await page.evaluate(() => {
    window.__ENG.replyOld();
    window.__ENG.finishChunk();
  });
  check("晚到的查询不会覆盖新客户端", (await label.textContent()).includes(second) && !(await label.textContent()).includes(first));
  check("客户端更换时不续发定时与循环任务", !(await ui("#timer-send").isChecked()) && !(await ui("#ms-loop").isChecked()));
  await page.waitForFunction((s) => !document.querySelector(s).disabled, cur("#file-btn"));
  const afterSwitch = await calls("send");
  check("不向新客户端续传剩余文件或排队消息", afterSwitch.at(-1).payload.hex?.length === 1024 &&
    !afterSwitch.some((a) => a.payload.text === "old peer only"));
  await log([[" tail", true], ["", false], ["new", false]]);
  await page.waitForFunction((s) => document.querySelector(s).textContent.includes("new"), cur("#log-view"));
  const lines = await ui("#log-view .log-content").allTextContents();
  check("先收到换客事件也能完整显示旧半行，新客户端不串行", lines.slice(-2).join("|") === "old tail|new", lines);
  const stopped = afterSwitch.length;
  await peer("", false); // 刻意漏掉离开事件，只让后台查询发现客户端变化
  await ui("#conn-state.listening").waitFor({ timeout: 5000 });
  check("掉线后回到等待，旧任务没有发给下一个客户端", (await calls("send")).length === stopped &&
    await send.isDisabled() && (await label.textContent()).includes("等待客户端") && (await calls("connect")).length === 1);

  // 在停止命令尚未返回时，最后一条客户端接入事件不得把指示灯重新点亮。
  const ignored = await page.evaluate((sid) => {
    const root = document.querySelector(".session-ui:not(.hidden-session)");
    root.querySelector("#connect-btn").click();
    window.__ENG.emit("conn://state", { session: sid, state: {
      connected: true, kind: "tcp_server", phase: "connected", label: "TCP Server 127.0.0.2:9100", tcp_peer: "127.0.0.1:49003",
    } });
    return !!root.querySelector("#conn-state.off") && root.querySelector("#send-btn").disabled;
  }, session);
  check("停止期间忽略迟到的接入事件", ignored && await connect.innerText() === "开始监听");
  await page.context().close();

  // 真正的浏览器演示后端：只演示，不监听端口。确认英文文案和等待 → 接入 → 停止。
  const demo = await app.open({ lang: "en" });
  await mode(demo, "TCP Server");
  await demo.fill(cur("#tcp-bind"), "");
  const button = demo.locator(cur("#connect-btn"));
  check("英文启动监听", await button.innerText() === "Start listening");
  await button.click();
  await demo.waitForSelector(cur("#conn-state.listening"));
  const waiting = await demo.textContent(cur("#conn-label"));
  check("演示标注且空地址仍限本机", waiting.includes("[demo]") && waiting.includes("Waiting for client") &&
    waiting.includes("127.0.0.1:8888") && await button.innerText() === "Stop listening");
  await demo.waitForSelector(cur("#conn-state.on"));
  check("演示客户端接入后可以收发", (await demo.textContent(cur("#conn-label"))).includes("127.0.0.1:49152") &&
    await demo.isEnabled(cur("#send-btn")));
  await button.click();
  check("停止后不再显示在线客户端", await demo.isDisabled(cur("#send-btn")) &&
    !(await demo.textContent(cur("#conn-label"))).includes("49152"));
  await demo.context().close();
}
