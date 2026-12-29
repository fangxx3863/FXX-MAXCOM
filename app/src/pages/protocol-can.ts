// Rust 负责帧、位序和 DBC 运算。WebView 负责按批调用、过滤与标签页生命周期。
import { invoke, Resource } from "@tauri-apps/api/core";
import { t } from "../i18n";
import { helpTip } from "../help-tip";
import type { ProtoController, ProtoCtx } from "./protocol";

interface Frame {
  id: string; data: string; dlc: number; remote: boolean;
  signals: { name: string; value: number; unit: string }[];
}

const MAX_FRAMES = 256;
const MAX_PENDING = 2048;
const MAX_FILE = 4 * 1024 * 1024;
// 快照和其他标签共用 localStorage；大的 DBC 仅在本次打开期间持有。
const SNAPSHOT_LIMIT = 65536;

function close(db?: Resource) {
  if (db) void db.close().catch(() => {}); // 窗口销毁时资源表也会一起释放。
}

export class CanPanel implements ProtoController {
  private native = "__TAURI_INTERNALS__" in window;
  private id: HTMLInputElement;
  private extended: HTMLSelectElement;
  private format: HTMLSelectElement;
  private data: HTMLInputElement;
  private remote: HTMLSelectElement;
  private sendButton: HTMLButtonElement;
  private result: HTMLElement;
  private database: HTMLElement;
  private filter: HTMLInputElement;
  private plot: HTMLInputElement;
  private counter: HTMLElement;
  private list: HTMLTextAreaElement;

  private db?: Resource;
  private name = "";
  private source = "";
  private loading = 0;
  private epoch = 0;
  private sending = false;
  private flushing = false;
  private queued: string[] = [];
  private timer?: number;
  private rows: string[] = [];
  private received = 0;
  private dropped = 0;

  constructor(host: HTMLElement, private ctx: ProtoCtx) {
    host.innerHTML = `
      <div class="proto-grid">
        <div class="proto-card">
          <div class="proto-card-head">${t("protocol.can.tx")}</div>
          <div class="proto-card-body">
            <span class="proto-lab">${t("protocol.can.format")}</span>
            <select class="proto-in" data-can-format><option value="slcan">SLCAN · CR</option><option value="text">ID#DATA · LF</option></select>
            <span class="proto-lab">${t("protocol.can.identifier")}</span>
            <div class="tool-inline">
              <select data-can-kind><option value="standard">${t("protocol.can.standard")}</option><option value="extended">${t("protocol.can.extended")}</option></select>
              <input class="proto-in" data-can-id value="123" maxlength="10" spellcheck="false" aria-label="CAN ID" />
            </div>
            <span class="proto-lab">${t("protocol.can.type")}</span>
            <select class="proto-in" data-can-remote>
              <option value="">${t("protocol.can.data")}</option>
              ${Array.from({length: 9}, (_, n) => `<option value="${n}">RTR · DLC ${n}</option>`).join("")}
            </select>
            <span class="proto-lab">HEX</span><input data-can-data class="proto-in" placeholder="01 02 03 04" maxlength="32" spellcheck="false" />
            <button class="primary proto-go" data-can-send>${t("protocol.send")}</button>
            <div class="proto-result" data-can-result role="status"></div>
          </div>
        </div>
        <div class="proto-card">
          <div class="proto-card-head">${t("protocol.can.dbc")}</div>
          <div class="proto-card-body">
            <div class="proto-arb-actions">
              <button data-can-open>${t("protocol.can.import")}</button>
              <input type="file" class="hidden" data-can-file accept=".dbc" />
              <button class="ghost" data-can-remove>${t("protocol.can.remove")}</button>
            </div>
            <div class="proto-result" data-can-db role="status"></div>
            <div class="proto-result head-with-tip"><label><input type="checkbox" data-can-plot /> ${t("protocol.can.plot")}</label>${helpTip(t(ctx.plotSignals ? "protocol.can.hint" : "protocol.can.noPlot"))}</div>
          </div>
        </div>
      </div>
      <div class="proto-card">
        <div class="proto-card-head">${t("protocol.can.rx")}</div>
        <div class="proto-tabs">
          <input class="proto-in" style="flex:1 1 160px" data-can-filter placeholder="${t("protocol.can.filter")}" />
          <button class="ghost" data-can-clear>${t("protocol.clear")}</button>
        </div>
        <div class="proto-result" data-can-count></div>
        <textarea class="proto-buf-view" style="flex:none;height:26vh" data-can-frames readonly spellcheck="false" wrap="off" aria-label="${t("protocol.can.rx")}"></textarea>
      </div>`;
    this.id = host.querySelector("[data-can-id]")!;
    this.extended = host.querySelector("[data-can-kind]")!;
    this.format = host.querySelector("[data-can-format]")!;
    this.data = host.querySelector("[data-can-data]")!;
    this.remote = host.querySelector("[data-can-remote]")!;
    this.sendButton = host.querySelector("[data-can-send]")!;
    this.result = host.querySelector("[data-can-result]")!;
    this.database = host.querySelector("[data-can-db]")!;
    this.filter = host.querySelector("[data-can-filter]")!;
    this.plot = host.querySelector("[data-can-plot]")!;
    this.counter = host.querySelector("[data-can-count]")!;
    this.list = host.querySelector("[data-can-frames]")!;
    this.plot.disabled = !this.ctx.plotSignals || !this.native;
    this.remote.onchange = () => { this.data.disabled = !!this.remote.value; };
    this.sendButton.onclick = () => void this.send();
    this.filter.oninput = () => this.render();
    const file = host.querySelector<HTMLInputElement>("[data-can-file]")!;
    const open = host.querySelector<HTMLButtonElement>("[data-can-open]")!;
    open.disabled = !this.native;
    open.onclick = () => file.click();
    file.onchange = () => {
      const f = file.files?.[0];
      file.value = "";
      if (!f) return;
      if (f.size > MAX_FILE) {
        this.database.textContent = t("protocol.can.tooBig");
        return;
      }
      void this.load(f.name, f.text());
    };
    host.querySelector<HTMLButtonElement>("[data-can-remove]")!.onclick = () => this.remove();
    host.querySelector<HTMLButtonElement>("[data-can-clear]")!.onclick = () => this.clear();
    this.database.textContent = t(this.native ? "protocol.can.noDb" : "protocol.can.native");
    this.render();
  }

  setConnected(on: boolean) {
    this.sendButton.disabled = !this.native || !on || this.sending;
    if (!on) this.deactivate();
  }

  private async send() {
    if (!this.ctx.getConnected() || this.sending) return;
    const epoch = this.epoch;
    this.sending = true;
    this.sendButton.disabled = true;
    this.result.className = "proto-result err";
    try {
      const slcan = this.format.value === "slcan";
      const text = await invoke<string | null>("can_encode", {
        id: this.id.value, extended: this.extended.value === "extended", slcan,
        data: this.remote.value ? "" : this.data.value, remote: this.remote.value ? Number(this.remote.value) : null,
      });
      // 组帧期间断开、换设备或切换协议时，不能把帧发给下一台设备。
      if (epoch !== this.epoch || !this.ctx.getConnected()) return;
      if (!text) {
        this.result.textContent = t("protocol.can.invalid");
        return;
      }
      await this.ctx.api.send({ text, newline: slcan ? "\r" : "\n" });
      this.result.textContent = "TX  " + text;
      this.result.className = "proto-result ok";
    } catch (e) {
      this.result.textContent = t("protocol.sendError", { e });
    } finally {
      this.sending = false;
      this.setConnected(this.ctx.getConnected());
    }
  }

  private async load(name: string, source: Promise<string>) {
    const turn = ++this.loading;
    try {
      const text = await source;
      if (turn !== this.loading) return;
      const db = new Resource(await invoke<number>("can_import_dbc", { text }));
      if (turn !== this.loading) return close(db);
      this.clear();
      close(this.db);
      this.db = db;
      this.name = name;
      this.source = text.length <= SNAPSHOT_LIMIT ? text : "";
      this.database.className = "proto-result ok";
      this.database.textContent = name + (this.source ? "" : " · " + t("protocol.can.large"));
    } catch (e) {
      if (turn !== this.loading) return;
      this.database.className = "proto-result err";
      const error = typeof e === "number" && e > 0 ? t("protocol.can.invalidLine", { n: e }) : t("protocol.can.invalidDb");
      this.database.textContent = this.db ? `${error} · ${t("protocol.can.using", { name: this.name })}` : error;
    }
  }

  private remove() {
    this.loading++;
    this.clear();
    close(this.db);
    this.db = undefined;
    this.name = this.source = "";
    this.database.className = "proto-result";
    this.database.textContent = t(this.native ? "protocol.can.noDb" : "protocol.can.native");
  }

  onLine(line: string) {
    if (!this.native) return;
    if (this.queued.length >= MAX_PENDING || line.length > 256) {
      this.dropped++;
      return;
    }
    this.queued.push(line);
    if (!this.flushing && this.timer === undefined)
      this.timer = window.setTimeout(() => void this.flush(), 16);
  }

  private async flush() {
    this.timer = undefined;
    this.flushing = true;
    try {
      while (this.queued.length) {
        const epoch = this.epoch;
        const lines = this.queued.splice(0, MAX_FRAMES);
        try {
          const batch = await invoke<(Frame | null)[]>("can_decode", { rid: this.db?.rid ?? null, lines });
          if (epoch !== this.epoch) continue;
          for (const frame of batch) {
            if (!frame) { this.dropped++; continue; }
            this.received++;
            const data = frame.remote ? "RTR" : (frame.data.match(/../g) ?? []).join(" ");
            const labels = frame.signals.map((s) => `${s.name}=${s.value}${s.unit}`);
            this.rows.push(`${frame.id}  [${frame.dlc}]  ${data}  ${labels.join("  ")}`);
            if (this.plot.checked && frame.signals.length) {
              this.ctx.plotSignals?.(Object.fromEntries(frame.signals.map((s) => [`${frame.id}.${s.name}`, s.value])));
            }
          }
          this.rows = this.rows.slice(-MAX_FRAMES);
        } catch (e) {
          if (epoch !== this.epoch) continue;
          this.dropped += lines.length;
          this.result.className = "proto-result err";
          this.result.textContent = t("protocol.can.decodeError", { e });
        }
        this.render();
      }
    } finally {
      this.flushing = false;
    }
  }

  private render() {
    const query = this.filter.value.trim().toLowerCase();
    const visible = this.rows.filter((row) => row.toLowerCase().includes(query));
    this.counter.textContent = t("protocol.can.count", { n: this.received, visible: visible.length, dropped: this.dropped });
    this.list.value = visible.join("\n");
    this.list.scrollTop = this.list.scrollHeight;
  }

  deactivate() {
    this.epoch++;
    this.queued = [];
    window.clearTimeout(this.timer);
    this.timer = undefined;
  }

  private clear() {
    this.deactivate();
    this.received = this.dropped = 0;
    this.rows = [];
    this.render();
  }

  destroy() {
    this.deactivate();
    this.loading++;
    close(this.db);
  }

  snapshot() {
    return {
      id: this.id.value, kind: this.extended.value, data: this.data.value, format: this.format.value,
      remote: this.remote.value, filter: this.filter.value, plot: this.plot.checked ? "1" : "0",
      filename: this.name, dbc: this.source,
    };
  }

  applySnapshot(snap: Record<string, string>) {
    this.id.value = snap.id ?? "123";
    this.data.value = snap.data ?? "";
    this.extended.value = snap.kind === "extended" ? "extended" : "standard";
    this.format.value = snap.format === "text" ? "text" : "slcan";
    this.remote.value = /^[0-8]$/.test(snap.remote) ? snap.remote : "";
    this.data.disabled = !!this.remote.value;
    this.filter.value = snap.filter ?? "";
    this.plot.checked = snap.plot === "1" && !this.plot.disabled;
    this.remove();
    if (this.native && snap.filename) {
      this.name = snap.filename;
      this.source = snap.dbc || "";
      if (this.source) void this.load(this.name, Promise.resolve(this.source));
      else this.database.textContent = t("protocol.can.reload", { name: this.name });
    }
    this.render();
  }
}
