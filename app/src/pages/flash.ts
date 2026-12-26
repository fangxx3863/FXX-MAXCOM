// 烧录页：probe-rs 固件烧录 + 一键“烧录并打开 RTT”。
// 探针/芯片/格式使用与顶栏一致的自绘下拉；浏览器演示模式可正常点击（模拟成功）。
// 芯片候选来自 probe-rs 内置 target 列表（list_chips），并支持“自动检测”由探针识别目标。

import { parseHexAddress } from "../connform";
import { createDropdown, type DropdownHandle } from "../dropdown";
import { IS_TAURI, flashFirmware, listChips, listProbes, onFlashProgress, pickFirmwarePath } from "../api";
import type { SessionApi } from "../api";
import { flattenChips, withAuto } from "../chips";
import { setDeviceItems } from "../devicelist";
import type { FlashConfig, FlashProgressDto, ModemProtocol, ConnState } from "../types";
import { engineText } from "../enginetext";
import { DESK } from "../skin";
import { t } from "../i18n";

export interface RttDefaults {
  up_channel: number;
  down_channel: number;
  rtt_address: number | null;
}

export interface FlashRunConfig {
  probe_selector: string;
  chip: string;
  up_channel: number;
  down_channel: number;
  rtt_address: number | null;
}

export class FlashPage {
  /** 一次烧录 / 传输收尾时调用，text 是结果 */
  onDone: ((kind: "flash" | "modem", ok: boolean, text: string) => void) | null = null;
  /** 正在做的事：没有时为 null；pct < 0 表示进度未知 */
  running: { kind: "flash" | "modem"; pct: number } | null = null;

  /** 选的是 BIN：里面没有地址，要另外填 */
  get needsBase(): boolean {
    const f = this.formatDd.value;
    return f === "bin" || (f === "auto" && /\.bin$/i.test(this.filePathEl.value.trim()));
  }

  private onRun: (cfg: FlashRunConfig) => void;
  private getRttDefaults: () => RttDefaults;

  private probeDd!: DropdownHandle;
  private chipDd!: DropdownHandle;
  private formatDd!: DropdownHandle;
  private filePathEl!: HTMLInputElement;
  private fileInput!: HTMLInputElement;
  private statusEl!: HTMLElement;
  private doBtn!: HTMLButtonElement;
  private doRunBtn!: HTMLButtonElement;
  private progressWrapEl!: HTMLElement;
  private progressBarEl!: HTMLElement;
  private progressLabelEl!: HTMLElement;
  private progressTimer: number | null = null;
  private busy = false;
  private offProgress: () => void;

  private api: SessionApi;
  private protoDd!: DropdownHandle;
  private modemSendBtn!: HTMLButtonElement;
  private modemStopBtn!: HTMLButtonElement;
  private modemStatusEl!: HTMLElement;

  constructor(
    root: HTMLElement,
    onRun: (cfg: FlashRunConfig) => void,
    getRttDefaults: () => RttDefaults,
    api: SessionApi,
    /** 控件所在的范围：新界面的烧录选项在右栏，不在烧录页里 */
    private host: HTMLElement = root,
  ) {
    this.onRun = onRun;
    this.getRttDefaults = getRttDefaults;
    this.api = api;

    const probeDd = createDropdown({ items: [], placeholder: t("conn.probe.placeholder"), width: 220 });
    this.probeDd = probeDd;
    this.q<HTMLElement>("#flash-probe-dd").replaceWith(probeDd.el);

    const chipDd = createDropdown({
      items: withAuto([]),
      value: "auto",
      editable: true,
      placeholder: t("conn.chip.placeholder"),
      width: 220,
    });
    this.chipDd = chipDd;
    this.q<HTMLElement>("#flash-chip-dd").replaceWith(chipDd.el);
    // 默认即“自动检测”；用 setValue 让输入框显示“自动检测”标签而非原始值 "auto"
    chipDd.setValue("auto");
    void this.loadChips();

    const formatDd = createDropdown({
      items: [
        { value: "auto", label: t("format.auto") },
        { value: "elf", label: "ELF" },
        { value: "hex", label: t("format.hex") },
        { value: "bin", label: "BIN" },
        { value: "uf2", label: "UF2" },
      ],
      value: "auto",
      width: 120,
    });
    this.formatDd = formatDd;
    this.q<HTMLElement>("#flash-format-dd").replaceWith(formatDd.el);

    this.filePathEl = this.q("#flash-file-path");
    this.fileInput = this.q("#flash-file-input");
    this.statusEl = this.q("#flash-status");
    this.doBtn = this.q("#flash-do");
    this.doRunBtn = this.q("#flash-do-run");
    this.progressWrapEl = this.q("#flash-progress");
    this.progressBarEl = this.q("#flash-progress-bar");
    this.progressLabelEl = this.q("#flash-progress-label");
    this.offProgress = onFlashProgress((e) => this.handleProgress(e.progress));

    this.q("#flash-refresh-probes").addEventListener("click", () => void this.refreshProbes());
    this.q("#flash-browse").addEventListener("click", () => void this.browse());
    this.fileInput.addEventListener("change", () => {
      const f = this.fileInput.files?.[0];
      if (f) this.filePathEl.value = IS_TAURI ? f.name : f.name;
    });
    this.doBtn.addEventListener("click", () => void this.flash(false));
    this.doRunBtn.addEventListener("click", () => void this.flash(true));

    const protoDd = createDropdown({
      items: [
        { value: "ymodem", label: "YMODEM" },
        { value: "xmodem", label: "XMODEM" },
        { value: "zmodem", label: "ZMODEM" },
      ],
      value: "ymodem",
      width: 180,
    });
    this.protoDd = protoDd;
    this.q<HTMLElement>("#modem-proto-dd").replaceWith(protoDd.el);
    this.modemSendBtn = this.q("#modem-send");
    this.modemStopBtn = this.q("#modem-stop");
    this.modemStatusEl = this.q("#modem-status");
    this.modemSendBtn.addEventListener("click", () => void this.sendModem());
    this.modemStopBtn.addEventListener("click", () => void this.stopModem());
  }

  private q<T extends HTMLElement>(sel: string): T {
    return this.host.querySelector<T>(sel)!;
  }

  /** 从 probe-rs 拉取内置目标芯片候选（浏览器演示模式用少量内置列表）。 */
  private async loadChips() {
    try {
      const items = withAuto(flattenChips(await listChips()));
      const cur = this.chipDd.value;
      this.chipDd.setItems(items);
      // setItems 在“当前值不在候选”时会重置为第一项（auto）；这里回填保持用户手输芯片不被清空
      if (cur) this.chipDd.setValue(cur);
    } catch {
      /* 拉取失败时保留“自动检测”候选，仍可手动输入芯片名 */
    }
  }

  /** 关闭标签页：进度事件是全局的，不退订整页都会被它留住 */
  dispose() {
    this.offProgress();
  }

  async refreshProbes() {
    try {
      const probes = await listProbes();
      setDeviceItems(this.probeDd, "probe", probes.map((p) => ({
        value: p.selector,
        label: `${p.identifier} [${p.selector}]`,
      })));
    } catch (e) {
      this.status(t("probe.enumerate.error", { e }), true);
    }
  }

  private async browse() {
    const path = await pickFirmwarePath();
    if (path) {
      this.filePathEl.value = path;
      return;
    }
    // 浏览器演示/降级：用 file input 拿文件名。
    this.fileInput.click();
  }

  private config(): FlashConfig {
    const base = parseHexAddress(this.q<HTMLInputElement>("#flash-bin-base").value);
    return {
      probe_selector: this.probeDd.value,
      chip: this.chipDd.value.trim(),
      path: this.filePathEl.value.trim(),
      format: this.formatDd.value,
      bin_base_address: base.ok ? base.value : null,
      verify: this.q<HTMLInputElement>("#flash-verify").checked,
      reset: this.q<HTMLInputElement>("#flash-reset").checked,
      chip_erase: this.q<HTMLInputElement>("#flash-chip-erase").checked,
    };
  }

  private status(text: string, err = false) {
    this.statusEl.textContent = text;
    if (DESK) this.statusEl.title = text;
    this.statusEl.style.color = err ? "var(--err)" : "var(--ok)";
  }

  private setBusy(b: boolean, kind: "flash" | "modem" = "flash") {
    this.busy = b;
    this.running = b ? { kind, pct: -1 } : null;
    this.doBtn.disabled = b;
    this.doRunBtn.disabled = b;
    this.modemSendBtn.disabled = b;
  }

  /** 「烧录并运行」烧完在等 RTT 连上：这时状态里写着「正在连接 RTT…」 */
  private waitRtt: string | null = null;
  /** 连上了或没连上，都不再写着「正在连接」 */
  linkSettled() {
    if (this.waitRtt === null) return;
    this.status(this.waitRtt);
    this.waitRtt = null;
  }

  /** 操作阶段 → 本地化文案（未知阶段回退到 flash.stage.prepare） */
  private opLabel(op: string): string {
    if (!op) return t("flash.stage.prepare");
    const key = `flash.stage.${op}`;
    const val = t(key);
    return val && val !== key ? val : t("flash.stage.prepare");
  }

  /** 显示/隐藏进度条；indeterminate = 总量未知（擦除/连接阶段） */
  private showProgress(show: boolean, indeterminate = false) {
    if (DESK && this.running?.kind === "modem") show = false; // 新界面里传输的进度写在它自己那一行
    this.progressWrapEl.classList.toggle("hidden", !show);
    if (!show) {
      this.progressBarEl.style.width = "0%";
      this.progressBarEl.classList.remove("indeterminate");
      this.progressLabelEl.textContent = "";
      return;
    }
    this.progressBarEl.classList.toggle("indeterminate", indeterminate);
    if (!indeterminate) this.progressBarEl.style.width = "0%";
  }

  /** 后端 flash://progress 事件 → 更新进度条与阶段文案（仅当前烧录中的页面响应） */
  private handleProgress(p: FlashProgressDto) {
    if (!this.busy) return;
    if (DESK && this.running?.kind === "modem") {
      if (p.kind !== "started" && p.kind !== "progress") return; // 完成、失败由 sendModem 收尾
      this.running.pct = p.total > 0 ? Math.min(100, Math.floor((p.size / p.total) * 100)) : -1;
      return this.modemStatus(this.running.pct < 0 ? t("flash.modemSending", { proto: this.protoDd.value.toUpperCase() }) : t("desk.modem.pct", { pct: this.running.pct }));
    }
    const op = this.opLabel(p.operation);
    if (p.kind === "add") {
      this.showProgress(true, p.total <= 0);
      this.progressLabelEl.textContent = op;
      this.status(op);
    } else if (p.kind === "started" || p.kind === "progress") {
      if (p.kind === "started") this.showProgress(true, p.total <= 0);
      if (p.total > 0) {
        const pct = Math.min(100, Math.floor((p.size / p.total) * 100));
        this.progressBarEl.classList.remove("indeterminate");
        this.progressBarEl.style.width = pct + "%";
        if (this.running) this.running.pct = pct;
        this.progressLabelEl.textContent = `${op} ${pct}%`;
        this.status(`${op} ${pct}%`);
      } else {
        this.progressBarEl.classList.add("indeterminate");
        this.progressLabelEl.textContent = op;
        this.status(op);
      }
    } else if (p.kind === "message") {
      this.progressLabelEl.textContent = p.message || op;
      if (DESK) this.status(p.message || op); // 新界面只有状态这一处文字
    } else if (p.kind === "finished") {
      this.progressBarEl.classList.remove("indeterminate");
      this.progressBarEl.style.width = "100%";
      this.progressLabelEl.textContent = t("flash.stage.done");
      if (this.progressTimer !== null) window.clearTimeout(this.progressTimer);
      this.progressTimer = window.setTimeout(() => this.showProgress(false), 1200);
    } else if (p.kind === "failed") {
      this.progressBarEl.classList.remove("indeterminate");
      this.progressBarEl.style.width = "100%";
      this.progressBarEl.style.background = "var(--err)";
      this.progressLabelEl.textContent = t("flash.stage.failed", { op });
      this.status(t("flash.stage.failed", { op }), true);
      if (this.progressTimer !== null) window.clearTimeout(this.progressTimer);
      this.progressTimer = window.setTimeout(() => {
        this.showProgress(false);
        this.progressBarEl.style.background = "";
      }, 2000);
    }
  }

  async flash(runAfter: boolean) {
    if (this.busy) return;
    const cfg = this.config();
    if (!cfg.path) return this.status(t("flash.noFile"), true);
    // 地址填错绝不能当成「默认地址」烧下去
    const base = this.q<HTMLInputElement>("#flash-bin-base").value;
    if ((!DESK || this.needsBase) && !parseHexAddress(base).ok) return this.status(t("flash.badBase", { v: base }), true);

    this.setBusy(true);
    this.progressBarEl.style.background = "";
    this.showProgress(true, true); // 先不确定进度（连接探针/擦除阶段）
    this.status(t("flash.flashing", { path: cfg.path }));
    try {
      const msg = engineText(await flashFirmware(cfg));
      this.showProgress(false);
      this.status(runAfter ? t("flash.connectingRtt", { msg }) : msg);
      this.waitRtt = runAfter ? msg : null;
      this.onDone?.("flash", true, msg);
      if (runAfter) {
        const d = this.getRttDefaults();
        this.onRun({
          probe_selector: cfg.probe_selector,
          chip: cfg.chip,
          up_channel: d.up_channel,
          down_channel: d.down_channel,
          rtt_address: d.rtt_address,
        });
      }
    } catch (e) {
      this.showProgress(false);
      this.progressBarEl.style.background = "";
      this.status(t("flash.error", { e }), true);
      this.onDone?.("flash", false, t("flash.error", { e }));
    } finally {
      this.setBusy(false);
    }
  }

  private modemStatus(text: string, err = false) {
    this.modemStatusEl.textContent = text;
    if (DESK) this.modemStatusEl.title = text;
    this.modemStatusEl.style.color = err ? "var(--err)" : "var(--ok)";
  }

  /** 强制停止：置位后端取消位，协议层在下一轮轮询/读取时退出；传输命令随即以 "cancelled" 拒绝 */
  private async stopModem() {
    try {
      await this.api.cancelModemTransfer();
    } catch {
      // 会话已关闭等边缘情况：忽略，传输自身的 catch 会兜底
    }
  }

  /** 串口 BL 传输：复用当前会话连接做 X/Y/ZMODEM 文件发送（传输期间独占链路） */
  async sendModem() {
    if (this.busy) return;
    const path = this.filePathEl.value.trim();
    if (!path) return this.modemStatus(t("flash.noFile"), true);
    const proto = this.protoDd.value as ModemProtocol;

    let st: ConnState;
    try {
      st = await this.api.connState();
    } catch {
      return this.modemStatus(t("flash.modemConnCheckFail"), true);
    }
    if (!st.connected) return this.modemStatus(t("flash.modemNotConnected"), true);

    this.setBusy(true, "modem");
    this.modemStopBtn.classList.remove("hidden"); // 传输期间显示“停止”，随时可强制中断
    this.progressBarEl.style.background = "";
    this.showProgress(true, true); // 等接收端应答期间进度未知
    this.modemStatus(t("flash.modemSending", { proto: proto.toUpperCase() }));
    try {
      await this.api.modemTransfer(proto, path);
      this.modemStatus(t("flash.modemDone"));
      this.onDone?.("modem", true, t("flash.modemDone"));
    } catch (e) {
      // 后端错误路径：兜底关闭进度条（正常 finished/failed 事件已由 handleProgress 处理）
      this.showProgress(false);
      const cancelled = String(e) === "cancelled";
      const text = cancelled ? t("flash.modemCancelled") : t("flash.modemError", { e });
      this.modemStatus(text, !cancelled);
      this.onDone?.("modem", false, text);
    } finally {
      this.modemStopBtn.classList.add("hidden");
      this.setBusy(false);
    }
  }
}
