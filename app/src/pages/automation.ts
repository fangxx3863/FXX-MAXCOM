import { Channel, invoke } from "@tauri-apps/api/core";
import { IS_TAURI, pickSavePath, saveTextFile } from "../api";
import { downloadTextFile } from "../capture";
import { t } from "../i18n";
import { helpTip } from "../help-tip";
import { icon, type IconName } from "../icons";
import "./automation.css";

const modes = ["text", "regex", "hex"] as const;
const actions = ["text", "hex", "increment", "capture", "alert"] as const;
const kinds = ["text", "hex", "wait", "delay"] as const;
type Mode = (typeof modes)[number];
type Action = (typeof actions)[number];
type Kind = (typeof kinds)[number];
type Rule = { enabled: boolean; mode: Mode; pattern: string; cooldown_ms: number; action: Action; value: string };
type Step = { kind: Kind; mode: Mode; value: string; ms: number };
type Plan = { rules: Rule[]; steps: Step[]; repeat: number };
type Result = { round: number; index: number; pass: boolean; elapsed_ms: number };
type Trigger = { event: "trigger"; index: number; elapsed_ms: number; action: Action; detail: string };
type Update = Trigger | { event: "begin"; round: number; index: number } | { event: "step"; result: Result };
type Report = {
  started: string; ended?: string; status: "running" | "passed" | "failed" | "stopped"; error?: string;
  steps: Kind[]; repeat: number;
  results: Result[]; triggers: Trigger[]; omitted: number;
};
const label = (id: string) => t(`auto.${id}`);
const cmdLabel = (id: string) => label(id === "text" || id === "hex" ? id + "Cmd" : id);
const inRange = (n: number, min: number, max: number) => Number.isInteger(n) && n >= min && n <= max;
const validHex = (s: string) => /^(?:[a-fA-F0-9]{2})+$/.test(s.replace(/\s/g, ""));
const valid = (mode: Mode, value: string) => value.length > 0 && (mode !== "hex" || validHex(value));

/** 只接受可编辑字段，不保留目录、会话、凭据或运行状态。导入后需要重新勾选规则。 */
function decode(text: string): Plan {
  const data = JSON.parse(text);
  const fail = (): never => { throw new Error(label("loadError")); };
  if (data?.version !== 1 || !Array.isArray(data.rules) || !Array.isArray(data.steps)
    || data.rules.length > 32 || data.steps.length > 128 || !inRange(data.repeat, 1, 10000)) fail();
  const rules = data.rules.map((r: Rule): Rule => {
    if (!r || !actions.includes(r.action) || !modes.includes(r.mode) || typeof r.value !== "string"
      || typeof r.pattern !== "string" || !inRange(r.cooldown_ms, 50, 3600000)) fail();
    return { enabled: false, mode: r.mode, pattern: r.pattern, cooldown_ms: r.cooldown_ms,
      action: r.action, value: r.action === "capture" ? "" : r.value };
  });
  const steps = data.steps.map((s: Step): Step => {
    if (!s || !kinds.includes(s.kind) || !modes.includes(s.mode) || typeof s.value !== "string"
      || !inRange(s.ms, 0, 3600000)) fail();
    return { kind: s.kind, mode: s.mode, value: s.kind === "delay" ? "" : s.value, ms: s.ms };
  });
  return { rules, steps, repeat: data.repeat };
}

function button(name: string, glyph: IconName, click: () => void, mini = false) {
  const el = document.createElement("button");
  el.type = "button";
  el.dataset.auto = name;
  el.innerHTML = icon(glyph);
  if (mini) {
    el.className = "ghost";
    el.title = label(name);
    el.setAttribute("aria-label", el.title);
  } else el.append(label(name));
  el.onclick = click;
  return el;
}

function field(name: string, child: HTMLElement, grow = false) {
  const el = document.createElement("label");
  if (grow) el.className = "auto-grow";
  child.dataset.field = name;
  el.append(label(name), child);
  return el;
}

function number(name: string, value: number, min: number, max: number, update: (n: number) => void) {
  const el = document.createElement("input");
  el.type = "number";
  el.min = String(min); el.max = String(max); el.value = String(value);
  el.oninput = () => update(el.valueAsNumber);
  return field(name, el);
}

function text(name: string, value: string, update: (value: string) => void) {
  const el = document.createElement("textarea");
  el.rows = 1;
  el.spellcheck = false;
  el.value = value;
  el.oninput = () => update(el.value);
  return field(name, el, true);
}

function choice<T extends string>(name: string, options: readonly T[], value: T, update: (v: T) => void) {
  const sel = document.createElement("select");
  for (const opt of options) sel.add(new Option(name === "mode" ? label(opt) : cmdLabel(opt), opt));
  sel.value = value;
  sel.onchange = () => update(sel.value as T);
  return field(name, sel);
}

async function saveJson(name: string, value: unknown) {
  const content = JSON.stringify(value, null, 2);
  if (!IS_TAURI) return downloadTextFile(name, content);
  const path = await pickSavePath(name);
  if (path) await saveTextFile(path, content);
}

export class AutomationPage {
  private plan: Plan = { rules: [], steps: [], repeat: 1 };
  private report?: Report;
  private runId = "";
  private preparing = false;
  private cancelled = false;
  private heartbeat?: number;
  private disposed = false;
  private readonly status = document.createElement("span");
  private readonly settings = document.createElement("fieldset");
  private readonly log = document.createElement("ol");
  private readonly loadFile = document.createElement("input");
  private readonly runButton = button("run", "play", () => void this.start(false));
  private readonly watchButton = button("watch", "live", () => void this.start(true));
  private readonly stopButton = button("stop", "stop", () => this.stop());
  private readonly importButton = button("import", "upload", () => this.loadFile.click());
  private readonly reportButton = button("report", "download", () => this.save("report"));

  constructor(private root: HTMLElement, private session: string, private ready: () => boolean) {
    root.innerHTML = `<div class="auto-top"><h3 class="head-with-tip"><span>${label("title")}</span>${helpTip(label("note"))}</h3></div>
      <div class="auto-controls"></div>
      <section class="auto-record"><div class="auto-top"><h4>${label("log")}</h4></div></section>`;
    const top = root.querySelector(".auto-top")!;
    this.status.className = "auto-badge";
    this.status.setAttribute("role", "status");
    this.status.textContent = label("idle");
    this.loadFile.type = "file";
    this.loadFile.accept = ".json,application/json";
    this.loadFile.hidden = true;
    this.loadFile.onchange = () => void this.load();
    const exportButton = button("export", "download", () => this.save("config"));
    exportButton.title = label("unsaved");
    top.append(this.status, this.loadFile, this.importButton, exportButton);
    this.runButton.className = "primary";
    this.stopButton.className = "danger";
    root.querySelector(".auto-controls")!.append(this.runButton, this.watchButton, this.stopButton);
    const record = root.querySelector(".auto-record")!;
    record.before(this.settings);
    record.querySelector(".auto-top")!.append(this.reportButton);
    this.log.dataset.empty = label("noLog");
    record.append(this.log);
    this.render();
    window.addEventListener("pagehide", this.onHide);
  }

  private readonly onHide = () => this.stop();

  private render() {
    this.settings.replaceChildren();
    for (const type of ["rules", "steps"] as const) {
      const rules = type === "rules";
      const rows = this.plan[type];
      const box = document.createElement("section");
      box.innerHTML = `<div class="auto-top"><h4>${label(rules ? "rules" : "sequence")}</h4></div>`;
      box.dataset.section = type;
      const heading = box.firstElementChild!;
      if (!rules) heading.append(number("repeat", this.plan.repeat, 1, 10000, (n) => { this.plan.repeat = n; }));
      const add = button(rules ? "addRule" : "addStep", "add", () => {
        if (rules) this.plan.rules.push({ enabled: false, mode: "text", pattern: "", cooldown_ms: 1000, action: "alert", value: "" });
        else this.plan.steps.push({ kind: "text", value: "", mode: "text", ms: 1000 });
        this.render();
      });
      add.disabled = rows.length >= (rules ? 32 : 128);
      heading.append(add);
      if (!rows.length) {
        const empty = document.createElement("p");
        empty.textContent = label(rules ? "emptyRules" : "emptySequence");
        box.append(empty);
      }
      rows.forEach((item, index) => {
        const row = document.createElement("div");
        row.className = "auto-row";
        row.dataset.index = String(index);
        const indexLabel = document.createElement("b");
        indexLabel.textContent = String(index + 1).padStart(2, "0");
        row.append(indexLabel);
        const mode = () => choice("mode", modes, item.mode, (m) => { item.mode = m; });
        const value = (name: string) => text(name, item.value, (s) => { item.value = s; });
        if ("action" in item) {
          const active = document.createElement("input");
          active.type = "checkbox";
          active.checked = item.enabled;
          active.onchange = () => { item.enabled = active.checked; this.sync(); };
          row.append(field("enabled", active), mode(), text("pattern", item.pattern, (s) => { item.pattern = s; }),
            choice("action", actions, item.action, (act) => { item.action = act; item.value = ""; this.render(); }));
          if (item.action === "capture") {
            const hint = document.createElement("small");
            hint.className = "auto-grow";
            hint.textContent = label("captured");
            row.append(hint);
          } else row.append(value(item.action === "increment" ? "counter" : item.action === "alert" ? "message" : "value"));
          row.append(number("cooldown", item.cooldown_ms, 50, 3600000, (n) => { item.cooldown_ms = n; }));
        } else {
          row.append(choice("kind", kinds, item.kind, (kind) => {
            item.kind = kind;
            item.value = "";
            if (!item.ms) item.ms = 1000;
            this.render();
          }));
          if (item.kind === "wait") row.append(mode());
          if (item.kind !== "delay") row.append(value(item.kind === "wait" ? "pattern" : "value"));
          if (item.kind === "delay" || item.kind === "wait") {
            row.append(number(item.kind === "delay" ? "delay" : "timeout", item.ms, 1, 3600000, (n) => { item.ms = n; }));
          }
        }
        const controls = document.createElement("div");
        controls.className = "auto-actions";
        const swap = (at: number) => { [rows[index], rows[at]] = [rows[at], rows[index]]; this.render(); };
        const up = button("up", "arrow-up", () => swap(index - 1), true);
        const down = button("down", "arrow-down", () => swap(index + 1), true);
        up.disabled = index === 0;
        down.disabled = index === rows.length - 1;
        controls.append(up, down, button("remove", "trash", () => { rows.splice(index, 1); this.render(); }, true));
        row.append(document.createElement("output"), controls);
        box.append(row);
      });
      this.settings.append(box);
    }
    this.sync();
  }

  private sync() {
    const busy = !!this.runId || this.preparing;
    this.settings.disabled = this.importButton.disabled = busy;
    this.runButton.disabled = busy || !this.plan.steps.length;
    this.watchButton.disabled = busy || !this.plan.rules.some((r) => r.enabled);
    this.reportButton.disabled = busy || !this.report;
    this.stopButton.disabled = !this.runId;
    this.root.closest(".session-ui")?.querySelector('[data-page="automation"]')?.classList.toggle("auto-live", !!this.runId);
  }

  private save(which: "report" | "config") {
    const value = which === "report" ? this.report : { version: 1, ...this.plan };
    void saveJson(`maxcom-${which}.json`, value).catch((e) => { this.status.textContent = String(e); });
  }

  private async load() {
    const file = this.loadFile.files?.[0];
    this.loadFile.value = "";
    if (!file || this.runId || this.preparing) return;
    try {
      if (file.size > 1024 * 1024) throw new Error();
      const plan = decode(await file.text());
      if (this.disposed || this.runId || this.preparing) return;
      this.plan = plan;
      this.status.textContent = label("imported");
      this.render();
    } catch {
      this.status.textContent = label("loadError");
    }
  }

  private record(report: Report, update: Update) {
    if (this.disposed || this.report !== report) return;
    if (update.event === "begin") {
      const el = this.row("steps", update.index);
      if (report.status !== "running" || this.cancelled) return;
      if (el) {
        el.dataset.result = "current";
        el.querySelector("output")!.textContent = "";
      }
      this.status.textContent = t("auto.round", { n: update.round }) + " · " + t("auto.step", { n: update.index + 1 });
      return;
    }
    const item = document.createElement("li");
    if (update.event === "step") {
      const r = update.result;
      report.results.push(r);
      const el = this.row("steps", r.index);
      const desc = `${label(r.pass ? "pass" : "fail")} · ${r.elapsed_ms} ms`;
      item.dataset.result = r.pass ? "pass" : "fail";
      if (el) {
        el.dataset.result = item.dataset.result;
        el.querySelector("output")!.textContent = desc;
      }
      item.textContent = `${t("auto.round", { n: r.round })} · ${t("auto.step", { n: r.index + 1 })} · ${desc}`;
    } else {
      // 长时间监听仅保留最近的规则事件，所有序列步骤结果均保留。
      if (report.triggers.length >= 2000) { report.triggers.shift(); report.omitted++; }
      report.triggers.push(update);
      const el = this.row("rules", update.index);
      if (el) el.querySelector("output")!.textContent = update.detail;
      item.textContent = `${t("auto.rule", { n: update.index + 1 })} · ${cmdLabel(update.action)} · ${update.detail} · ${update.elapsed_ms} ms`;
    }
    this.log.prepend(item);
    if (this.log.children.length > 100) this.log.lastElementChild?.remove();
  }

  private row(type: string, index: number) {
    return this.settings.querySelector<HTMLElement>(`[data-section="${type}"] [data-index="${index}"]`);
  }

  private async start(rulesOnly: boolean) {
    if (this.runId || this.preparing || this.disposed) return;
    if (!IS_TAURI || !this.ready()) { this.status.textContent = label("offline"); return; }
    const plan = rulesOnly ? { ...this.plan, steps: [], repeat: 1 } : this.plan;
    const rules = plan.rules.filter((r) => r.enabled);
    if (rules.some((r) => !valid(r.mode, r.pattern) || !inRange(r.cooldown_ms, 50, 3600000)
        || (r.action !== "capture" && !valid(r.action === "hex" ? "hex" : "text", r.value)))
      || plan.steps.some((s) => (s.kind !== "delay" && !valid(s.kind === "wait" ? s.mode : s.kind, s.value))
        || ((s.kind === "wait" || s.kind === "delay") && !inRange(s.ms, 1, 3600000)))
      || !inRange(plan.repeat, 1, 10000) || plan.steps.length * plan.repeat > 100000) {
      this.status.textContent = label("invalid");
      return;
    }
    this.preparing = true;
    this.cancelled = false;
    this.sync();
    const report: Report = {
      started: new Date().toISOString(), status: "running", steps: plan.steps.map((s) => s.kind),
      repeat: plan.repeat, results: [], triggers: [], omitted: 0,
    };
    try {
      let captureDir: string | null = null;
      if (rules.some((r) => r.action === "capture")) {
        const { open } = await import("@tauri-apps/plugin-dialog");
        captureDir = await open({ directory: true, multiple: false });
        if (!captureDir || this.disposed || this.cancelled || !this.ready()) return;
      }
      report.started = new Date().toISOString();
      this.runId = crypto.randomUUID();
      this.report = report;
      this.log.replaceChildren();
      this.status.textContent = label("running");
      this.render();
      const updates = new Channel<Update>((event) => this.record(report, event));
      this.heartbeat = window.setInterval(() => this.control(false), 2000);
      const outcome = await invoke<"passed" | "stopped">("automation_run", {
        session: this.session, runId: this.runId, plan, captureDir, updates,
      });
      report.status = outcome;
      this.status.textContent = label(outcome === "passed" ? "pass" : "stopped");
    } catch (e) {
      report.status = "failed";
      report.error = String(e);
      this.status.textContent = `${label("fail")} · ${String(e)}`;
    } finally {
      report.ended = new Date().toISOString();
      window.clearInterval(this.heartbeat);
      this.preparing = false;
      this.runId = "";
      this.sync();
    }
  }

  private control(stop: boolean) {
    if (this.runId) void invoke("automation_control", { session: this.session, runId: this.runId, stop }).catch(() => {});
  }

  stop() {
    this.cancelled = true;
    if (!this.runId) return;
    this.status.textContent = label("stopping");
    window.clearInterval(this.heartbeat);
    this.control(true);
  }

  destroy() {
    this.disposed = true;
    this.stop();
    window.removeEventListener("pagehide", this.onHide);
  }
}
