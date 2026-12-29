// 工程文件只携带当前标签页快照。导入总是新建标签，不断开或启动任何设备。
import { invoke } from "@tauri-apps/api/core";
import { IS_TAURI } from "../api";
import { getLang } from "../i18n";
import type { SessionApp } from "./session-controller";
import "./project.css";

type Snapshot = Record<string, string>;
interface Project { name: string; snapshot: Snapshot }
interface Progress {
  duration_ms: number; position_ms: number; speed: number;
  playing: boolean; timed: boolean; finished: boolean;
}
const projectFilter = [{ name: "MAXCOM", extensions: ["maxcomprj"] }];
const admitted = new Set(["serial", "tcp_client", "tcp_server", "udp_client", "ssh", "telnet", "rtt", "winusb", "hid"]);

function validate(snapshot: Snapshot) {
  delete snapshot["conn.sshpass"];
  if (snapshot["conn.kind"] && !admitted.has(snapshot["conn.kind"])) throw new Error("Invalid transport");
  // 先校验嵌套快照。构造标签会挂载 DOM、注册全局监听并把规则发给引擎，不能到那一步才报错。
  if (snapshot.msjson) {
    const rows = JSON.parse(snapshot.msjson);
    if (!Array.isArray(rows)) throw new Error("Invalid commands");
    snapshot.msjson = JSON.stringify(rows.map((row) => {
      if (typeof (row?.content ?? row?.text) !== "string") throw new Error("Invalid command");
      return { content: row.content ?? row.text, enabled: row.enabled ?? true, hex: row.hex ?? false, delayMs: row.delayMs ?? 1000 };
    }));
  }
  if (snapshot.rulesjson) {
    const rules = JSON.parse(snapshot.rulesjson);
    if (!rules || Array.isArray(rules) || typeof rules !== "object") throw new Error("Invalid rules");
    for (const key of ["filters", "colors"]) {
      const list = rules[key] ?? [];
      if (!Array.isArray(list) || list.length > 10000) throw new Error("Invalid rules");
      for (const rule of list) {
        if (typeof rule?.pattern !== "string" || typeof rule.enabled !== "boolean" ||
            !["regex", "string"].includes(rule.mode ?? "regex")) throw new Error("Invalid rule");
        if (key === "filters" && !["show", "hide"].includes(rule.action)) throw new Error("Invalid filter");
        if (key === "colors" && (!["match", "line"].includes(rule.target) ||
            typeof rule.color !== "string" || typeof rule.bold !== "boolean")) throw new Error("Invalid color");
      }
    }
    for (const key of ["master", "builtins", "ansiYield"]) {
      if (key in rules && typeof rules[key] !== "boolean") throw new Error("Invalid rules");
    }
  }
}

export function wireProject(s: SessionApp, restore: (project: Project) => void): () => void {
  if (!IS_TAURI) return () => {};
  const en = getLang() === "en";
  const tr = (zh: string, english: string) => en ? english : zh;
  const card = document.createElement("div");
  card.className = "set-card wide project-files";
  const heading = document.createElement("div");
  heading.className = "set-card-head";
  heading.textContent = tr("工程与离线回放", "Projects and offline replay");
  const actions = document.createElement("div");
  actions.className = "project-actions";
  const note = document.createElement("div");
  note.className = "set-note";
  note.textContent = tr("工程保存本页配置和命令，不含 SSH 密码。回放只读，最大 64 MiB。", "Projects include this tab’s settings and commands, excluding SSH passwords. Replay is read-only, up to 64 MiB.");
  card.append(heading, actions, note);
  s.el.querySelector(".settings-grid")!.prepend(card);

  const bar = document.createElement("div");
  bar.className = "replay-bar hidden";
  s.el.querySelector("#topbar")!.after(bar);
  let closed = false, timer = 0, revision = 0;
  let playing = false, dragging = false;
  const fail = (e: unknown) => { if (!closed) s.setHint(String(e)); };
  const button = (parent: HTMLElement, text: string, run: () => Promise<void>) => {
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = text;
    b.addEventListener("click", async () => {
      b.disabled = true;
      try { await run(); } catch (e) { fail(e); } finally { b.disabled = false; }
    });
    parent.append(b);
    return b;
  };
  button(actions, tr("打开工程", "Open project"), async () => {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const path = await open({ filters: projectFilter, multiple: false });
    if (!path || closed) return;
    const project = await invoke<Project>("project_open", { path });
    validate(project.snapshot);
    if (!closed) restore(project);
  });
  button(actions, tr("导出工程", "Export project"), async () => {
    const { save } = await import("@tauri-apps/plugin-dialog");
    const path = await save({ defaultPath: "MAXCOM.maxcomprj", filters: projectFilter });
    if (!path || closed) return;
    const snapshot = s.snapshot();
    delete snapshot["conn.sshpass"];
    const name = path.split(/[\\/]/).pop()!.replace(/\.maxcomprj$/i,"");
    await invoke("project_export", { path, project: { name, snapshot } });
    if (!closed) s.setHint(tr("工程已保存", "Project saved"), false);
  });

  const format = document.createElement("select");
  format.setAttribute("aria-label", tr("回放格式", "Replay format"));
  format.add(new Option(tr("文本日志", "Text log"), "log"));
  format.add(new Option(tr("HEX 日志", "HEX log"), "hex_log"));
  format.add(new Option(tr("二进制", "Binary"), "binary"));
  actions.append(format);

  const label = document.createElement("span");
  const time = document.createElement("output");
  const slider = document.createElement("input");
  slider.type = "range";
  slider.min = "0";
  slider.setAttribute("aria-label", tr("回放进度", "Replay position"));
  const speed = document.createElement("select");
  speed.setAttribute("aria-label", tr("回放速度", "Replay speed"));
  for (const n of [0.5, 1, 2, 5]) speed.add(new Option(n + "×", String(n)));
  const hide = () => {
    revision++;
    window.clearTimeout(timer);
    bar.classList.add("hidden");
    playing = false;
    dragging = false;
  };
  const display = (p: Progress) => {
    bar.classList.remove("hidden");
    label.textContent = p.timed ? tr("离线回放", "Offline replay") : tr("固定节拍 · 10 ms", "Untimed · 10 ms");
    playing = p.playing;
    play.textContent = playing ? tr("暂停", "Pause") : p.finished ? tr("重播", "Restart") : tr("播放", "Play");
    speed.value = String(p.speed);
    if (!dragging) {
      slider.max = String(p.duration_ms);
      slider.value = String(p.position_ms);
      time.textContent = (p.position_ms / 1000).toFixed(2) + " / " + (p.duration_ms / 1000).toFixed(2) + " s";
    }
    window.clearTimeout(timer);
    timer = window.setTimeout(() => void control("status").catch(() => {}), playing ? 150 : 800);
  };
  const control = async (action: string, value?: number) => {
    window.clearTimeout(timer);
    const turn = ++revision;
    const p = await invoke<Progress>("replay_control", { session: s.id, control: { action, value } })
      .catch((error) => {
        if (turn === revision) hide();
        throw error;
      });
    if (!closed && turn === revision) display(p);
  };
  bar.append(label);
  const play = button(bar, tr("播放", "Play"), () => control(playing ? "pause" : "play"));
  speed.onchange = () => void control("speed", Number(speed.value)).catch(fail);
  slider.oninput = () => { dragging = true; time.textContent = (Number(slider.value) / 1000).toFixed(2) + " s"; };
  slider.onchange = () => { dragging = false; void control("seek", Number(slider.value)).catch(fail); };
  slider.onblur = () => { dragging = false; };
  bar.append(speed, slider, time);
  button(bar, tr("停止", "Stop"), async () => {
    await invoke("replay_stop", { session: s.id });
    if (!closed) await s.checkConnState();
    hide();
  });
  button(actions, tr("回放抓包文件", "Replay capture"), async () => {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const path = await open({ multiple: false, filters: [{ name: "MAXCOM", extensions: format.value === "binary" ? ["bin","raw"] : ["log","txt"] }] });
    if (!path || closed) return;
    const p = await s.openReplay(() => invoke<Progress>("replay_open", { session: s.id, path, format: format.value }));
    if (!closed) display(p);
  });
  return () => { closed = true; hide(); };
}
