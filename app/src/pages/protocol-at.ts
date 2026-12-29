// AT 面板只复用本会话的 send / 原始行，不主动连接，不在恢复快照时执行命令。
import { t } from "../i18n";
import type { ProtoController, ProtoCtx } from "./protocol";

const templates = new Map([
  ["ESP", ["AT", "AT+GMR", "AT+CWMODE?", "AT+CWJAP?", "AT+CIFSR"]],
  ["4G", ["AT", "ATI", "AT+CPIN?", "AT+CSQ", "AT+CEREG?", "AT+COPS?"]],
  ["BLE", ["AT", "AT+VERSION?", "AT+NAME?", "AT+ADDR?", "AT+ROLE?"]],
  ["GNSS", ["AT", "AT+CGNSPWR?", "AT+CGNSINF", "AT+CGPSINFO", "AT+QGPS?"]],
]);
const endings = new Map([["CRLF", "\r\n"], ["CR", "\r"], ["LF", "\n"]]);

export class AtPanel implements ProtoController {
  private models: HTMLSelectElement;
  private ending: HTMLSelectElement;
  private input: HTMLInputElement;
  private sendButton: HTMLButtonElement;
  private shortcuts: HTMLElement;
  private status: HTMLElement;
  private log: HTMLElement;
  private lines: { kind: string; text: string }[] = [];
  private draw?: number;
  private pending?: { start: number; command: string; timer: number };

  constructor(host: HTMLElement, private ctx: ProtoCtx) {
    host.innerHTML = `
      <div class="proto-card">
        <div class="proto-card-head">${t("protocol.at.templates")}</div>
        <div class="proto-tabs">
          <select data-at-model aria-label="${t("protocol.at.model")}">
            ${[...templates.keys()].map((key) => `<option>${key}</option>`).join("")}
          </select>
          <div class="proto-tabs" data-at-templates></div>
        </div>
      </div>
      <div class="proto-card">
        <div class="proto-card-head">${t("protocol.at.command")}</div>
        <div class="proto-tabs">
          <input class="proto-in" style="flex:1 1 160px" data-at-command value="AT" spellcheck="false" maxlength="1024"
            aria-label="${t("protocol.at.command")}" />
          <select data-at-ending aria-label="${t("protocol.at.ending")}">
            ${[...endings.keys()].map((key) => `<option>${key}</option>`).join("")}
          </select>
          <button class="primary" data-at-send>${t("protocol.send")}</button>
        </div>
        <div class="proto-result" data-at-status role="status"></div>
      </div>
      <div class="proto-card">
        <div class="proto-card-head">${t("protocol.at.responses")}
          <button class="ghost" data-at-clear>${t("protocol.clear")}</button>
        </div>
        <div data-at-log class="proto-buf-view" role="log" style="max-height:40vh;overflow:auto;user-select:text"></div>
      </div>`;
    this.models = host.querySelector("[data-at-model]")!;
    this.ending = host.querySelector("[data-at-ending]")!;
    this.input = host.querySelector("[data-at-command]")!;
    this.sendButton = host.querySelector("[data-at-send]")!;
    this.shortcuts = host.querySelector("[data-at-templates]")!;
    this.status = host.querySelector("[data-at-status]")!;
    this.log = host.querySelector("[data-at-log]")!;
    this.models.onchange = () => this.populate();
    this.populate();
    this.sendButton.onclick = () => void this.send();
    this.input.onkeydown = (e) => {
      if (e.key === "Enter" && !e.isComposing) {
        e.preventDefault();
        void this.send();
      }
    };
    host.querySelector<HTMLButtonElement>("[data-at-clear]")!.onclick = () => {
      this.lines = [];
      this.log.replaceChildren();
    };
  }

  private populate() {
    this.shortcuts.replaceChildren();
    for (const command of templates.get(this.models.value) ?? []) {
      const btn = document.createElement("button");
      btn.textContent = command;
      btn.onclick = () => {
        this.input.value = command;
        void this.send();
      };
      this.shortcuts.append(btn);
    }
    this.setConnected(this.ctx.getConnected());
  }

  setConnected(on: boolean) {
    if (!on) this.cancel();
    this.sendButton.disabled = !on || !!this.pending;
    for (const btn of this.shortcuts.querySelectorAll("button")) btn.disabled = this.sendButton.disabled;
  }

  private line(kind: string, text: string) {
    // 大批 URC 一帧只做一次布局与滚动，隐藏时也限制待画行数。
    this.lines.push({ kind, text });
    if (this.lines.length >= 400) this.lines = this.lines.slice(-200);
    if (this.draw !== undefined) return;
    this.draw = requestAnimationFrame(() => {
      this.draw = undefined;
      const batch = document.createDocumentFragment();
      for (const { kind, text } of this.lines.slice(-200)) {
        const row = document.createElement("div");
        row.dataset.kind = kind;
        row.className = "proto-result" + (kind === "OK" ? " ok" : kind === "ERROR" ? " err" : "");
        if (kind === "URC") row.style.color = "var(--accent-text)";
        row.textContent = `${kind}  ${text}`;
        batch.append(row);
      }
      this.lines = [];
      this.log.append(batch);
      while (this.log.childElementCount > 200) this.log.firstChild!.remove();
      this.log.scrollTop = this.log.scrollHeight;
    });
  }

  private async send() {
    if (!this.ctx.getConnected() || this.pending) return;
    const command = this.input.value.trim();
    if (!command || /[\r\n\0]/.test(command)) {
      this.status.textContent = t("protocol.invalidInput");
      return;
    }
    const request = {
      start: performance.now(), command,
      timer: window.setTimeout(() => this.finish("ERROR", t("protocol.timeout")), 10000),
    };
    this.pending = request;
    this.setConnected(true);
    this.line("TX", command);
    this.status.className = "proto-result";
    this.status.textContent = t("protocol.at.wait");
    try {
      await this.ctx.api.send({ text: command, newline: endings.get(this.ending.value)! });
    } catch (e) {
      if (this.pending === request) this.finish("ERROR", t("protocol.sendError", { e }));
    }
  }

  private finish(kind: "OK" | "ERROR", line: string) {
    if (this.pending) {
      const ms = Math.round(performance.now() - this.pending.start);
      window.clearTimeout(this.pending.timer);
      this.pending = undefined;
      this.setConnected(this.ctx.getConnected());
      line += `  ·  ${ms} ms`;
      this.status.className = `proto-result ${kind === "OK" ? "ok" : "err"}`;
      this.status.textContent = line;
    }
    this.line(kind, line);
  }

  onLine(line: string) {
    if (/^OK$/i.test(line)) return this.finish("OK", line);
    if (/^(?:ERROR|FAIL|NO CARRIER|BUSY|NO ANSWER|NO DIALTONE|(?:\+CME|\+CMS) ERROR(?::.*)?)$/i.test(line))
      return this.finish("ERROR", line);
    // +CSQ: ... 是 AT+CSQ 的数据行，其他异步通知不结束当前请求。
    const prefix = this.pending?.command.match(/^AT([+#^%][\w]+)/i)?.[1];
    const reply = prefix && line.toUpperCase().startsWith(prefix.toUpperCase() + ":");
    const urc = !reply && /^(?:[+#^%]|\$G[A-Z]|RING\b|RDY\b|ready\b|WIFI |CONNECT\b|CLOSED\b)/i.test(line);
    this.line(urc ? "URC" : "RX", line);
  }

  private cancel() {
    if (!this.pending) return;
    window.clearTimeout(this.pending.timer);
    this.pending = undefined;
    this.status.textContent = "";
  }

  deactivate() {
    this.cancel();
    this.setConnected(this.ctx.getConnected());
  }

  destroy() {
    this.cancel();
    if (this.draw !== undefined) cancelAnimationFrame(this.draw);
  }

  snapshot() {
    return { model: this.models.value, command: this.input.value, ending: this.ending.value };
  }

  applySnapshot(snap: Record<string, string>) {
    if (templates.has(snap.model)) this.models.value = snap.model;
    if (endings.has(snap.ending)) this.ending.value = snap.ending;
    if (typeof snap.command === "string") this.input.value = snap.command.slice(0, 1024);
    this.populate();
  }
}
