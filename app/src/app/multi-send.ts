// 每个会话独立管理发送控件、定时器与多条命令。输入历史按窗口共享。
import { t } from "../i18n";
import { type makeApi, resetWrites } from "../api";
import { createDropdown, type DropdownHandle } from "../dropdown";
import { checkedHex, SEND_CHECKSUMS } from "../send-checksum";
import { clampInput } from "../numinput";
import { iconEl } from "../icons";
import { setBtnLabel } from "./labels";

interface MsRow {
  enabled: boolean;
  content: string;
  hex: boolean;
  delayMs: number;
}

function seededMsRows(): MsRow[] {
  return [
    { enabled: true, content: "13 00 FF 88", hex: true, delayMs: 1000 },
    { enabled: true, content: "output string", hex: false, delayMs: 1000 },
  ];
}

/** 发送历史（全局共享，所有标签页共用一份 ↑↓ 历史） */
const HISTORY: string[] = (() => {
  try {
    const v = JSON.parse(localStorage.getItem("maxcom.sendhist") ?? "[]");
    return Array.isArray(v) ? (v as string[]) : [];
  } catch {
    return [];
  }
})();
function pushHistory(text: string) {
  const trimmed = text.trim();
  if (!trimmed) return;
  const i = HISTORY.indexOf(trimmed);
  if (i >= 0) HISTORY.splice(i, 1);
  HISTORY.unshift(trimmed);
  if (HISTORY.length > 50) HISTORY.pop();
  localStorage.setItem("maxcom.sendhist", JSON.stringify(HISTORY));
}

interface SendHost {
  id: string;
  api: Pick<ReturnType<typeof makeApi>, "send">;
  q<T extends HTMLElement>(selector: string): T;
  blocked(): boolean;
  baud(): string;
  syncDirMark(): void;
  setHint(message: string, isError?: boolean): void;
  saveTabs(): void;
  markSnapDirty(): void;
}

export class MultiSend {
  private peerEpoch = 0;
  private sendingFile = false;
  private timerHandle: number | null = null;
  private msLoopRun = 0;
  private newlineDd!: DropdownHandle;
  private sendModeDd!: DropdownHandle;
  private sendChecksumDd!: DropdownHandle;
  private sendEndianDd!: DropdownHandle;
  private historyIdx = -1;
  private msRows: MsRow[];

  constructor(private readonly host: SendHost, savedRows?: string) {
    this.msRows = savedRows ? this.parseMsRows(savedRows) : seededMsRows();
  }

  wire() {
    this.wireSendArea();
    this.wireMultistr();
  }

  changePeer() {
    this.peerEpoch++;
    resetWrites(this.host.id);
    this.host.q<HTMLInputElement>("#timer-send").checked = false;
    this.applyTimer();
    this.host.q<HTMLInputElement>("#ms-loop").checked = false;
    this.msLoopRun++;
    this.host.q("#ms-status").textContent = "";
  }

  updateAvailability() {
    const blocked = this.host.blocked();
    for (const id of ["#send-btn", "#timer-send", "#ms-loop", "#direct-input"]) {
      this.host.q<HTMLInputElement | HTMLButtonElement>(id).disabled = blocked;
    }
    this.host.q<HTMLButtonElement>("#file-btn").disabled = this.sendingFile || blocked;
    this.host.q("#ms-rows").querySelectorAll<HTMLButtonElement>(".ms-send").forEach((b) => { b.disabled = blocked; });
  }

  destroy() {
    if (this.timerHandle !== null) window.clearInterval(this.timerHandle);
    this.msLoopRun++; // 让循环发送退出
  }

  writeSnapshot(r: Record<string, string>) {
    r["sendmode"] = this.sendModeDd.value;
    r["newline"] = this.newlineDd.value;
    r["send.checksum"] = this.sendChecksumDd.value;
    r["send.endian"] = this.sendEndianDd.value;
    r["timerms"] = (this.host.q("#timer-ms") as HTMLInputElement).value;
    r["direct"] = this.host.q<HTMLInputElement>("#direct-input").checked ? "1" : "";
  }

  rowsJson(): string {
    return JSON.stringify(this.msRows);
  }

  restore(r: Record<string, string>) {
    const g = (key: string) => r[key] ?? "";
    if (g("sendmode")) this.sendModeDd.setValue(g("sendmode"));
    if (g("newline")) this.newlineDd.setValue(g("newline"));
    if (SEND_CHECKSUMS.some((c) => c.value === g("send.checksum"))) this.sendChecksumDd.setValue(g("send.checksum"));
    if (g("send.endian") === "little") this.sendEndianDd.setValue("little");
    this.syncSendEndian();
    if (g("timerms")) (this.host.q("#timer-ms") as HTMLInputElement).value = g("timerms");
    if (g("direct")) this.host.q<HTMLInputElement>("#direct-input").checked = true; // 直通仅恢复勾选态；keydown 常驻，点击即生效
  }

  private parseMsRows(json: string): MsRow[] {
    try {
      const v = JSON.parse(json);
      return Array.isArray(v) ? (v as MsRow[]) : seededMsRows();
    } catch {
      return seededMsRows();
    }
  }

  // ── 发送区 ──
  private wireSendArea() {
    const sendInput = this.host.q<HTMLTextAreaElement>("#send-input");
    this.host.q("#send-btn").addEventListener("click", () => void this.doSend());

    this.newlineDd = createDropdown({
      items: [
        { value: "none", label: t("send.newline.none") },
        { value: "\\n", label: "\\n" },
        { value: "\\r", label: "\\r" },
        { value: "\\r\\n", label: "\\r\\n" },
      ],
      value: "none",
    });
    this.host.q("#send-newline-dd").replaceWith(this.newlineDd.el);

    this.sendChecksumDd = createDropdown({
      items: [{ value: "none", label: t("send.checksum.off") }, ...SEND_CHECKSUMS],
      onChange: () => {
        this.syncSendEndian();
        this.host.saveTabs();
      },
    });
    this.sendEndianDd = createDropdown({
      items: [
        { value: "big", label: t("plot.endian.big") },
        { value: "little", label: t("plot.endian.little") },
      ],
      onChange: this.host.saveTabs,
    });
    this.sendChecksumDd.el.id = "send-checksum-dd";
    this.sendEndianDd.el.id = "send-endian-dd";
    this.host.q("#send-checksum-dd").replaceWith(this.sendChecksumDd.el);
    this.host.q("#send-endian-dd").replaceWith(this.sendEndianDd.el);
    this.syncSendEndian();

    this.sendModeDd = createDropdown({
      items: [
        { value: "text", label: t("send.mode.text") },
        { value: "hex", label: t("send.mode.hex") },
      ],
      value: "text",
    });
    this.host.q("#send-mode-dd").replaceWith(this.sendModeDd.el);

    // Ctrl+Enter 发送；↑↓ 历史（光标在首行末/尾行首时接管）
    sendInput.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
        e.preventDefault();
        void this.doSend();
        return;
      }
      if (!HISTORY.length) return;
      // 单行内容时 ↑↓ 直接翻历史；多行编辑退回边界规则
      const singleLine = !sendInput.value.includes("\n");
      const col0 = sendInput.selectionStart === 0 && sendInput.selectionEnd === 0;
      const colEnd =
        sendInput.selectionStart === sendInput.value.length && sendInput.selectionEnd === sendInput.value.length;
      if (e.key === "ArrowUp" && (singleLine || col0)) {
        e.preventDefault();
        this.historyIdx = Math.min(this.historyIdx + 1, HISTORY.length - 1);
        sendInput.value = HISTORY[this.historyIdx];
        sendInput.selectionStart = sendInput.selectionEnd = sendInput.value.length;
      } else if (e.key === "ArrowDown" && (singleLine || colEnd)) {
        e.preventDefault();
        this.historyIdx = Math.max(this.historyIdx - 1, -1);
        sendInput.value = this.historyIdx >= 0 ? HISTORY[this.historyIdx] : "";
        sendInput.selectionStart = sendInput.selectionEnd = sendInput.value.length;
      }
    });

    // 定时发送：开关切换与间隔值变更都即时生效（改完即重启，无需再开关一次）
    this.host.q("#timer-send").addEventListener("change", () => this.applyTimer());
    this.host.q("#timer-ms").addEventListener("change", () => this.applyTimer());

    // 本地回显：开/关决定日志里有没有发送行，也就决定方向标记有没有意义（见 syncDirMark）
    this.host.q("#local-echo").addEventListener("change", () => this.host.syncDirMark());

    // 直通：点击收发区后键盘直接发送到设备（类似终端/SSCOM）
    const direct = this.host.q<HTMLInputElement>("#direct-input");
    const logView = this.host.q<HTMLElement>("#log-view");
    logView.tabIndex = 0; // 可聚焦，点击后才能接收键盘
    const sendRaw = (text: string) =>
      void this.host.api
        .send({ text, newline: "none", echo: this.localEchoOn() })
        .catch((e) => this.host.setHint(t("log.send.error", { e })));
    const handleDirectKey = (e: KeyboardEvent) => {
      if (!direct.checked || this.host.blocked()) return; // 直通关闭：完全放行，保留浏览器默认行为；常驻挂载不依赖 change 事件
      if (e.ctrlKey || e.metaKey || e.altKey) return; // 保留浏览器快捷键(复制/全选等)
      if (e.key === "Enter") {
        e.preventDefault();
        const nl = this.realNewline();
        sendRaw(nl === "none" ? "\r\n" : nl); // 「无换行」是给整段发送用的；直通里按回车总得发出换行
      } else if (e.key === "Backspace") {
        e.preventDefault();
        sendRaw("\x7f");
      } else if (e.key === "Tab") {
        e.preventDefault();
        sendRaw("\t");
      } else if (e.key.length === 1) {
        e.preventDefault();
        sendRaw(e.key);
      }
      // 其余键(方向键/PgUp等)放行，让收发区正常滚动
    };
    // keydown 常驻挂载：直通关闭时 handleDirectKey 内放行；即使快照恢复勾选态、未触发 change 事件监听也在。
    logView.addEventListener("keydown", handleDirectKey);
    // 直通时点击收发区聚焦，方便直接打字
    logView.addEventListener("mousedown", () => {
      if (direct.checked) logView.focus();
    });

    // 文件发送：读原始字节 → HEX 分块，令牌桶按线速放行（每字节约 10bit @8N1）
    this.host.q("#file-btn").addEventListener("click", () => this.host.q("#file-input").click());
    this.host.q("#file-input").addEventListener("change", async (e) => {
      const input = e.target as HTMLInputElement;
      const file = input.files?.[0];
      if (!file || this.host.blocked()) return;
      const epoch = this.peerEpoch;
      const fileBtn = this.host.q<HTMLButtonElement>("#file-btn");
      const CHUNK = 512;
      const baud = Math.max(1, Number(this.host.baud()) || 115200);
      let sentBytes = 0;
      this.sendingFile = fileBtn.disabled = true;
      try {
        const bytes = new Uint8Array(await file.arrayBuffer()); // 文件选好后被删 / 无权限时会抛
        const t0 = performance.now();
        const totalChunks = Math.ceil(bytes.length / CHUNK);
        for (let i = 0; i < totalChunks; i++) {
          if (epoch !== this.peerEpoch) throw t("tcp.changed");
          const chunk = bytes.subarray(i * CHUNK, (i + 1) * CHUNK);
          const hex = [...chunk].map((b) => b.toString(16).padStart(2, "0")).join("");
          await this.host.api.send({ hex, newline: "none" });
          sentBytes += chunk.length;
          setBtnLabel(fileBtn, t("log.file.progress", { pct: Math.min(99, Math.round((sentBytes / bytes.length) * 100)) }));
          const dueMs = ((sentBytes * 10) / baud) * 1000;
          const wait = dueMs - (performance.now() - t0);
          if (wait > 0) await new Promise((r) => setTimeout(r, Math.ceil(wait)));
        }
        this.host.setHint(t("log.file.done", { name: file.name, size: bytes.length }), false);
      } catch (err) {
        this.host.setHint(t("log.file.error", { e: err }));
      } finally {
        setBtnLabel(fileBtn, t("log.file"));
        this.sendingFile = false;
        fileBtn.disabled = this.host.blocked();
        input.value = "";
      }
    });
  }

  /** 定时发送：按当前开关/间隔启动、停止或重启。开关切换与间隔值变更都会调用，
      间隔值改完立即生效（重启间隔），无需再开关一次。 */
  private applyTimer() {
    const ms = clampInput(this.host.q("#timer-ms"), 1000);
    if (this.timerHandle !== null) {
      window.clearInterval(this.timerHandle);
      this.timerHandle = null;
    }
    if (this.host.q<HTMLInputElement>("#timer-send").checked) {
      // 链路比定时慢时跳过这一拍，不能越积越多：否则取消定时后还会继续发很久
      let sending = false;
      this.timerHandle = window.setInterval(() => {
        if (sending) return;
        sending = true;
        void this.doSend().finally(() => (sending = false));
      }, ms);
    }
  }

  private async doSend(textOverride?: string) {
    const sendInput = this.host.q<HTMLTextAreaElement>("#send-input");
    const content = textOverride ?? sendInput.value;
    if (!content || this.host.blocked()) return;
    try {
      const hex = this.sendModeDd.value === "hex";
      await this.sendFrame(hex ? content.trim() : content, hex, this.realNewline());
      if (!textOverride) {
        pushHistory(content);
        this.historyIdx = -1;
      }
    } catch (e) {
      this.host.setHint(t("log.send.error", { e }));
    }
  }

  private syncSendEndian() {
    const option = SEND_CHECKSUMS.find((c) => c.value === this.sendChecksumDd.value);
    this.sendEndianDd.el.classList.toggle("hidden", !option || option.width === 8);
  }

  /** 只处理成帧发送。直通按键、原始文件、终端和协议页各走原路径。 */
  private async sendFrame(content: string, hex: boolean, newline: string) {
    const echo = this.localEchoOn();
    const option = SEND_CHECKSUMS.find((c) => c.value === this.sendChecksumDd.value);
    if (!option) {
      await this.host.api.send(hex ? { hex: content, newline, echo } : { text: content, newline, echo });
      return;
    }
    const frame = checkedHex(content, hex, option, this.sendEndianDd.value === "little");
    if (!frame) throw t("tools.checksum.badHex");
    await this.host.api.send({ hex: frame, newline, echo });
  }

  /** 收发模式的本地回显开关（终端/发文件/Modbus 另有路径，不受此开关影响） */
  localEchoOn(): boolean {
    return this.host.q<HTMLInputElement>("#local-echo").checked;
  }

  private realNewline(): string {
    return this.newlineDd.value.split("\\r").join(String.fromCharCode(13)).split("\\n").join(String.fromCharCode(10));
  }

  // ── 多字符串面板 ──
  private wireMultistr() {
    this.renderMsRows();

    this.host.q("#ms-add").addEventListener("click", () => {
      this.msRows.push({ enabled: true, content: "", hex: false, delayMs: 1000 });
      this.persistMs();
      this.renderMsRows();
    });
    this.host.q("#ms-clear").addEventListener("click", () => {
      this.msRows.length = 0;
      this.persistMs();
      this.renderMsRows();
    });
    this.host.q("#ms-loop").addEventListener("change", (e) => {
      const on = (e.target as HTMLInputElement).checked;
      const run = ++this.msLoopRun;
      if (on) void this.runMsLoop(run);
      else this.host.q("#ms-status").textContent = "";
    });
  }

  /** 循环发送。编号变了（取消、重新勾选、关闭标签页）就退出，因此任何时候至多一条循环在跑 */
  private async runMsLoop(run: number) {
    const status = this.host.q("#ms-status");
    const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
    // 已提示过失败的行：断线期间每轮都会失败，只在第一次说；发成功后再失败才重新提示
    const failed = new Set<MsRow>();
    while (run === this.msLoopRun) {
      for (const row of this.msRows.filter((r) => r.enabled && r.content)) {
        let error: unknown = null;
        await this.sendMsRow(row).catch((e) => (error = e));
        if (run !== this.msLoopRun) return;
        if (error === null) {
          failed.delete(row);
          status.textContent = t("multistr.sent", { content: row.content.slice(0, 24) });
        } else {
          status.textContent = "";
          if (!failed.has(row)) this.host.setHint(t("log.send.error", { e: error }));
          failed.add(row);
        }
        await sleep(Math.max(10, row.delayMs)); // 失败也照常等待：重连后自动接着发，与定时发送一致
        if (run !== this.msLoopRun) return;
      }
      await sleep(50);
    }
  }

  /** 多字符串行变更 → 随标签快照持久化（轮询比对落盘） */
  private persistMs() {
    this.host.markSnapDirty();
  }

  private renderMsRows() {
    const holder = this.host.q("#ms-rows");
    holder.replaceChildren(
      ...this.msRows.map((row, idx) => {
        const div = document.createElement("div");
        div.className = "ms-row";
        const chk = document.createElement("input");
        chk.type = "checkbox";
        chk.checked = row.enabled;
        chk.addEventListener("change", () => {
          row.enabled = chk.checked;
          this.persistMs();
        });
        const input = document.createElement("input");
        input.className = "ms-content";
        input.value = row.content;
        input.placeholder = row.hex ? t("multistr.hex.placeholder") : t("multistr.text.placeholder");
        input.addEventListener("change", () => {
          row.content = input.value;
          this.persistMs();
        });
        const typeBtn = document.createElement("button");
        typeBtn.className = "ms-type";
        typeBtn.textContent = row.hex ? "HEX" : "TXT";
        typeBtn.addEventListener("click", () => {
          row.hex = !row.hex;
          this.persistMs();
          this.renderMsRows();
        });
        const delay = document.createElement("input");
        delay.type = "number";
        delay.className = "ms-delay";
        delay.value = String(row.delayMs);
        delay.min = "10";
        delay.max = "86400000";
        delay.title = t("multistr.delay.title");
        delay.addEventListener("change", () => {
          row.delayMs = clampInput(delay, 1000);
          this.persistMs();
        });
        const sendOne = document.createElement("button");
        sendOne.className = "ms-send";
        sendOne.disabled = this.host.blocked();
        sendOne.textContent = t("multistr.send");
        sendOne.addEventListener("click", () =>
          void this.sendMsRow(row).catch((e) => this.host.setHint(t("log.send.error", { e }))),
        );
        const del = document.createElement("button");
        del.className = "icon-btn close";
        del.append(iconEl("close"));
        del.title = t("common.deleteRow");
        del.addEventListener("click", () => {
          this.msRows.splice(idx, 1);
          this.persistMs();
          this.renderMsRows();
        });
        div.append(chk, input, typeBtn, delay, sendOne, del);
        return div;
      }),
    );
  }

  private async sendMsRow(row: MsRow) {
    if (this.host.blocked() || (!row.content && this.sendChecksumDd.value !== "none")) return;
    await this.sendFrame(row.content, row.hex, row.hex ? "none" : this.realNewline());
  }
}
