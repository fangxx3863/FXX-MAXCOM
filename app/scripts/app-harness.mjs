// 整个前端跑在真实浏览器里的公共件：起静态服务、开页面，可带一个最小的 Tauri 假后端
// （连接 / 断开的先后语义与 crates/maxcom-engine/src/session.rs 一致，延迟可调）。
import { createServer } from "node:http";
import { readFileSync, existsSync, statSync } from "node:fs";
import { join, extname } from "node:path";
import { launch } from "./logview-harness.mjs";

let pass = 0, fail = 0;
export const check = (name, cond, detail) => {
  console.log((cond ? "✓ " : "✗ ") + name + (cond || detail === undefined ? "" : `  [${JSON.stringify(detail)}]`));
  cond ? pass++ : fail++;
};
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
/** 当前标签页里的选择器 */
export const cur = (sel) => `.session-ui:not(.hidden-session) ${sel}`;

const ROOT = join(process.cwd(), "dist");
const MIME = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml" };

/** 页内假后端。window.__ENG：ports/probes/usb/hid 列表、delay（各命令耗时）、calls、sess、emit() */
export function fakeTauri() {
  const cbs = new Map(), listeners = new Map();
  let id = 0;
  const E = (window.__ENG = {
    ports: ["COM3", "COM7"], probes: [], usb: [], hid: [], calls: [], sess: {},
    delay: { connect: 0, disconnect: 0, open: 5 },
    emit: (ev, payload) => (listeners.get(ev) ?? []).forEach((h) => cbs.get(h)?.({ payload })),
  });
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  const S = (s) => (E.sess[s] ??= { active: null, attempt: 0, gen: 0 });
  const st = (phase, a) => {
    const s = { connected: phase === "connected", label: String(a?.port ?? a?.type ?? ""), error: null, phase, attempt: 0 };
    if (s.connected) s.kind = a.type;
    if (s.connected && a.type === "tcp_server") {
      s.label = `TCP Server ${a.host}:${a.port}`;
      s.tcp_peer = a.tcp_peer;
    }
    return s;
  };
  const state = (session, s) => E.emit("conn://state", { session, state: s });
  // 与 conn_state 共用状态源，可单独模拟某次客户端变更事件丢失。
  E.tcpPeer = (session, peer, notify = true) => {
    const s = S(session);
    if (s.active?.type !== "tcp_server") throw new Error("TCP listener is not active");
    s.active = { ...s.active, tcp_peer: peer };
    if (notify) state(session, st("connected", s.active));
  };
  const cmds = {
    list_ports: () => E.ports.map((port) => typeof port === "string" ? { device: port, description: "" } : port),
    list_probes: () => E.probes, list_usb_devices: () => E.usb, list_hid_devices: () => E.hid, list_chips: () => [],
    check_patterns: ({ patterns }) => patterns.map(() => true),
    conn_state: ({ session }) => { const s = S(session); return s.active ? st("connected", s.active) : st(s.attempt ? "connecting" : "disconnected"); },
    connect: async ({ session, config }) => {
      await wait(E.delay.connect);
      const s = S(session);
      if (s.active) throw "已有活动连接（单连接设计，先断开再连）";
      const gen = (s.attempt = ++s.gen);
      state(session, st("connecting"));
      setTimeout(() => {
        if (s.attempt !== gen) return;
        s.attempt = 0;
        s.active = config;
        state(session, st("connected", s.active));
      }, E.delay.open);
    },
    disconnect: async ({ session }) => {
      const s = S(session), was = s.active;
      s.active = null;
      if (s.attempt) { s.attempt = 0; state(session, st("cancelled")); }
      await wait(E.delay.disconnect);
      if (was && !s.active && !s.attempt) state(session, st("disconnected", was));
    },
  };
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback: (fn) => (cbs.set(++id, fn), id),
    unregisterCallback: (h) => cbs.delete(h),
    invoke: async (cmd, args = {}) => {
      E.calls.push([cmd, args]);
      if (cmd === "plugin:event|listen") {
        listeners.set(args.event, [...(listeners.get(args.event) ?? []), args.handler]);
        return args.handler;
      }
      if (cmd === "plugin:event|unlisten") listeners.set(args.event, (listeners.get(args.event) ?? []).filter((h) => h !== args.eventId));
      return (await cmds[cmd]?.(args)) ?? null;
    },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: (_, h) => cbs.delete(h) };
  E.listening = (ev) => (listeners.get(ev) ?? []).length;
}

export async function startApp(what) {
  const server = createServer((req, res) => {
    const p = decodeURIComponent((req.url || "/").split("?")[0]);
    const f = join(ROOT, p === "/" ? "/index.html" : p);
    if (!f.startsWith(ROOT) || !existsSync(f) || !statSync(f).isFile()) return res.writeHead(404).end();
    res.writeHead(200, { "content-type": MIME[extname(f)] || "application/octet-stream" });
    res.end(readFileSync(f));
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const url = `http://127.0.0.1:${server.address().port}/`;
  const browser = await launch(what);
  const errors = [];
  /** tauri：用假后端（可给初始数据）；storage：预置 localStorage */
  const open = async ({ size = [1280, 820], lang = "zh", tauri, storage = {}, ...ctx } = {}) => {
    const context = await browser.newContext({ viewport: { width: size[0], height: size[1] }, ...ctx });
    const page = await context.newPage();
    page.on("pageerror", (e) => errors.push(e.stack || String(e)));
    if (tauri) {
      await page.addInitScript(fakeTauri);
      await page.addInitScript((o) => Object.assign(window.__ENG, o), tauri === true ? {} : tauri);
    }
    await page.addInitScript((o) => {
      if (sessionStorage.seeded) return; // 重载时保留页面自己存下的
      sessionStorage.seeded = "1";
      for (const [k, v] of Object.entries(o)) localStorage.setItem(k, v);
    }, { "maxcom.lang": lang, ...storage });
    await page.goto(url);
    await page.waitForFunction(() => window.__MAXCOM_READY__ === true, null, { timeout: 20000 });
    return page;
  };
  const finish = async () => {
    check("全程无异常", errors.length === 0, errors.slice(0, 3));
    await browser.close();
    server.close();
    console.log(`\n结果: ${pass} 过, ${fail} 挂`);
    process.exit(fail ? 1 : 0);
  };
  return { browser, url, open, finish };
}
