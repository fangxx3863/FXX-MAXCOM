// Modbus RTU 协议面板（协议注册表中的一项）。参考 MODBUS 调试助手（V1.0）：
// 01/02/03/04 读，05/06/0x10 写，任意指令 HEX/CRC 发送；响应在 onRaw 原始流里匹配消费。
// 传输复用当前标签页顶部栏连接（发送走 api.send），不做二次串口管理。
// 纯前端逻辑（app/src/modbus.ts），浏览器演示模式与桌面端行为一致。
//
// 作为 ProtoController 实现：onRaw/setConnected/snapshot/applySnapshot 由协议页统一调度。

import type { SessionApi } from "../api";
import { t } from "../i18n";
import {
  ModbusRx, buildRead, buildWriteCoil, buildWriteReg, buildWriteMulti,
  hexToBytes, bytesToHex, bytesToHexSpaced, parseNum, parseRegList, pendingOf,
  appendCrc, MAX_READ_BITS, MAX_READ_REGS, MAX_WRITE_REGS, type ModbusResponse,
} from "../modbus";
import type { ModbusView } from "../desk/modbus";
import type { ProtoController, ProtoCtx } from "./protocol";

/** 卡片上的结果文本（一行）。 */
type ResultFmt = (r: ModbusResponse, reqCount: number) => string;

interface ActiveReq {
  el: HTMLElement;
  fmt: ResultFmt;
  count: number;
  start: number;
}

/** Modbus 异常码 → 文案 */
function exceptionText(code: number): string {
  const k = `protocol.ex.${code}`;
  const s = t(k);
  return s === k ? t("protocol.ex.other") : s;
}

const MAX_BUF = 4096; // 收发缓冲区显示字节上限

export class ModbusPanel implements ProtoController {
  private host: HTMLElement;
  private api: SessionApi;
  private getConnected: () => boolean;

  private rxBus = new ModbusRx();
  /** 展示用接收缓冲（不随解析消费） */
  private rxShow: number[] = [];
  /** 有数据还没画出来（面板不可见） */
  private rxStale = false;
  private readonly canWatch = typeof ResizeObserver !== "undefined";
  /** 展示用发送缓冲 */
  private txShow: number[] = [];

  private active: ActiveReq | null = null;
  private reqTimer: number | null = null;

  // 输入引用（wire 时填充）
  private txView!: HTMLTextAreaElement;
  private rxView!: HTMLTextAreaElement;

  constructor(host: HTMLElement, ctx: ProtoCtx) {
    this.host = host;
    this.api = ctx.api;
    this.getConnected = ctx.getConnected;
    this.view = ctx.desk?.modbus;
    this.scope = ctx.desk?.scope ?? host;
    this.build();
  }
  /** 新界面的表格；旧界面没有，用下面的卡片 */
  private view?: ModbusView;
  /** 收发缓冲区所在的范围 */
  private scope!: HTMLElement;

  private q<T extends HTMLElement>(sel: string): T | null {
    return this.host.querySelector<T>(sel);
  }

  // ── DOM 构建 ──
  private build(): void {
    if (this.view) this.host.innerHTML = this.view.html();
    else this.host.innerHTML = `
      <div class="proto-grid">
        ${this.readCard(1, "1")}
        ${this.readCard(2, "0")}
        ${this.readCard(3, "40")}
        ${this.readCard(4, "0x40")}
        ${this.writeCoilCard()}
        ${this.writeRegCard()}
        ${this.writeMultiCard()}
        ${this.arbitraryCard()}
        <div class="proto-card proto-buf">
          <div class="proto-card-head">${t("protocol.txBuf")}</div>
          <textarea id="proto-tx" class="proto-buf-view" readonly spellcheck="false"></textarea>
          <div class="proto-buf-foot"><button class="ghost" id="proto-tx-clear">${t("protocol.clear")}</button></div>
        </div>
        <div class="proto-card proto-buf">
          <div class="proto-card-head">${t("protocol.rxBuf")}</div>
          <textarea id="proto-rx" class="proto-buf-view" readonly spellcheck="false"></textarea>
          <div class="proto-buf-foot"><button class="ghost" id="proto-rx-clear">${t("protocol.clear")}</button></div>
        </div>
      </div>`;

    this.view?.wire(this.host);
    const buf = <T extends HTMLElement>(sel: string) => this.scope.querySelector<T>(sel)!;
    this.txView = buf("#proto-tx");
    this.rxView = buf("#proto-rx");
    // 从隐藏到可见时尺寸从 0 变为有值，此刻补画（在上屏之前）
    if (this.canWatch) new ResizeObserver(() => this.rxStale && this.renderRx()).observe(this.rxView);

    buf("#proto-tx-clear").addEventListener("click", () => {
      this.txShow = [];
      this.txView.value = "";
    });
    buf("#proto-rx-clear").addEventListener("click", () => {
      this.rxShow = [];
      this.rxView.value = "";
      this.rxBus.clearBuf();
    });

    // 读卡
    for (const func of [1, 2, 3, 4] as const) this.wireReadCard(func);
    // 写卡
    this.wireWriteCoil();
    this.wireWriteReg();
    this.wireWriteMulti();
    this.wireArbitrary();
  }

  // ── 卡片模板 ──
  private card(title: string, body: string): string {
    return `<div class="proto-card"><div class="proto-card-head">${title}</div><div class="proto-card-body">${body}</div></div>`;
  }

  private readCard(func: number, startValue: string): string {
    const title =
      func === 1 ? t("protocol.f01")
      : func === 2 ? t("protocol.f02")
      : func === 3 ? t("protocol.f03")
      : t("protocol.f04");
    return this.card(
      title,
      `<span class="proto-lab">${t("protocol.slave")}</span><input class="proto-in" data-slave value="1" />
      <span class="proto-lab">${t("protocol.regAddr")}</span><input class="proto-in" data-start value="${startValue}" title="${t("protocol.regAddr")}" />
      <span class="proto-lab">${t("protocol.regCount")}</span><input class="proto-in" data-count value="1" />
      <button class="primary proto-go" data-read="${func}">${t("protocol.read")}</button>
      <div class="proto-result" data-result>${t("protocol.empty")}</div>`,
    );
  }

  private writeCoilCard(): string {
    return this.card(
      t("protocol.f05"),
      `<span class="proto-lab">${t("protocol.slave")}</span><input class="proto-in" data-slave value="1" />
      <span class="proto-lab">${t("protocol.regAddr")}</span><input class="proto-in" data-addr value="1" />
      <span class="proto-lab">${t("protocol.coilValue")}</span><input class="proto-in" data-value value="0" title="${t("protocol.coilValue.title")}" />
      <button class="primary proto-go" data-write="5">${t("protocol.send")}</button>
      <div class="proto-result" data-result>${t("protocol.empty")}</div>`,
    );
  }

  private writeRegCard(): string {
    return this.card(
      t("protocol.f06"),
      `<span class="proto-lab">${t("protocol.slave")}</span><input class="proto-in" data-slave value="1" />
      <span class="proto-lab">${t("protocol.regAddr")}</span><input class="proto-in" data-addr value="1" />
      <span class="proto-lab">${t("protocol.regValue")}</span><input class="proto-in" data-value value="0" />
      <button class="primary proto-go" data-write="6">${t("protocol.send")}</button>
      <div class="proto-result" data-result>${t("protocol.empty")}</div>`,
    );
  }

  private writeMultiCard(): string {
    return this.card(
      t("protocol.f10"),
      `<span class="proto-lab">${t("protocol.slave")}</span><input class="proto-in" data-slave value="1" />
      <span class="proto-lab">${t("protocol.regAddr")}</span><input class="proto-in" data-addr value="0" />
      <span class="proto-lab">${t("protocol.regValues")}</span><input class="proto-in" data-values value="1 2 3" title="${t("protocol.regValues")}" />
      <button class="primary proto-go" data-write="16">${t("protocol.send")}</button>
      <div class="proto-result" data-result>${t("protocol.empty")}</div>`,
    );
  }

  private arbitraryCard(): string {
    return this.card(
      t("protocol.arbitrary"),
      `<textarea class="proto-in proto-arb-in" data-arb placeholder="${t("protocol.arbitraryPlaceholder")}" rows="1"></textarea>
      <div class="proto-arb-actions">
        <button class="primary proto-go" data-arb-send>${t("protocol.send")}</button>
        <button class="primary proto-go" data-arb-crc>${t("protocol.crcSend")}</button>
      </div>
      <div class="proto-result" data-result>${t("protocol.empty")}</div>`,
    );
  }

  // ── 读卡接线 ──
  private wireReadCard(func: 1 | 2 | 3 | 4): void {
    const btn = this.q<HTMLButtonElement>(`[data-read="${func}"]`)!;
    btn.addEventListener("click", () => {
      const card = btn.closest(".proto-card") as HTMLElement;
      const res = card.querySelector<HTMLElement>("[data-result]")!;
      const slave = this.readSlave(card, res);
      if (slave === null) return;
      const start = this.readInt(card, "start", "protocol.regAddr", 0, 0xffff, res);
      if (start === null) return;
      const count = this.readInt(card, "count", "protocol.regCount", 1, func <= 2 ? MAX_READ_BITS : MAX_READ_REGS, res);
      if (count === null) return;
      if (start + count > 0x10000) return this.showMsg(res, t("protocol.pastEnd"), true);
      const frame = buildRead(slave, func, start, count);
      const fmt: ResultFmt = (r, reqCount) => {
        if (r.kind === "exception") return t("protocol.respErr", { code: `${r.code} ${exceptionText(r.code)}` });
        if (r.kind === "bits") return t("protocol.bitsResult", { n: reqCount, bits: r.bits.slice(0, reqCount).join(" ") });
        if (r.kind === "regs") return t("protocol.regsResult", { n: r.values.length, vals: r.values.join(", ") });
        return t("protocol.unexpected");
      };
      this.doRequest(frame, count, res, fmt, start);
    });
  }

  // ── 写卡接线 ──
  private wireWriteCoil(): void {
    const btn = this.q<HTMLButtonElement>(`[data-write="5"]`)!;
    btn.addEventListener("click", () => {
      const card = btn.closest(".proto-card") as HTMLElement;
      const res = card.querySelector<HTMLElement>("[data-result]")!;
      const slave = this.readSlave(card, res);
      if (slave === null) return;
      const addr = this.readInt(card, "addr", "protocol.regAddr", 0, 0xffff, res);
      if (addr === null) return;
      const val = this.readInt(card, "value", "protocol.coilValue", 0, 0xffff, res);
      if (val === null) return;
      const on = val !== 0;
      const frame = buildWriteCoil(slave, addr, on);
      const fmt: ResultFmt = (r) => {
        if (r.kind === "exception") return t("protocol.respErr", { code: `${r.code} ${exceptionText(r.code)}` });
        if (r.kind !== "write") return t("protocol.unexpected");
        return t("protocol.writeOk", { address: r.address, value: r.value === 0xff00 ? t("protocol.on") : t("protocol.off") });
      };
      this.doRequest(frame, 1, res, fmt);
    });
  }

  private wireWriteReg(): void {
    const btn = this.q<HTMLButtonElement>(`[data-write="6"]`)!;
    btn.addEventListener("click", () => {
      const card = btn.closest(".proto-card") as HTMLElement;
      const res = card.querySelector<HTMLElement>("[data-result]")!;
      const slave = this.readSlave(card, res);
      if (slave === null) return;
      const addr = this.readInt(card, "addr", "protocol.regAddr", 0, 0xffff, res);
      if (addr === null) return;
      const val = this.readInt(card, "value", "protocol.regValue", 0, 0xffff, res);
      if (val === null) return;
      const frame = buildWriteReg(slave, addr, val);
      const fmt: ResultFmt = (r) => {
        if (r.kind === "exception") return t("protocol.respErr", { code: `${r.code} ${exceptionText(r.code)}` });
        if (r.kind !== "write") return t("protocol.unexpected");
        return t("protocol.writeOk", { address: r.address, value: r.value ?? "?" });
      };
      this.doRequest(frame, 1, res, fmt);
    });
  }

  private wireWriteMulti(): void {
    const btn = this.q<HTMLButtonElement>(`[data-write="16"]`)!;
    btn.addEventListener("click", () => {
      const card = btn.closest(".proto-card") as HTMLElement;
      const res = card.querySelector<HTMLElement>("[data-result]")!;
      const slave = this.readSlave(card, res);
      if (slave === null) return;
      const addr = this.readInt(card, "addr", "protocol.regAddr", 0, 0xffff, res);
      if (addr === null) return;
      const raw = card.querySelector<HTMLInputElement>("[data-values]")!.value;
      let values: number[];
      try {
        values = parseRegList(raw);
      } catch {
        return this.showMsg(res, t("protocol.invalidInput"), true);
      }
      if (values.length > MAX_WRITE_REGS)
        return this.showMsg(res, t("protocol.range", { field: t("protocol.regCount"), min: 1, max: MAX_WRITE_REGS }), true);
      if (addr + values.length > 0x10000) return this.showMsg(res, t("protocol.pastEnd"), true);
      const frame = buildWriteMulti(slave, addr, values);
      const fmt: ResultFmt = (r) => {
        if (r.kind === "exception") return t("protocol.respErr", { code: `${r.code} ${exceptionText(r.code)}` });
        if (r.kind !== "write") return t("protocol.unexpected");
        return t("protocol.writeMultiOk", { address: r.address, count: r.count ?? values.length });
      };
      this.doRequest(frame, values.length, res, fmt);
    });
  }

  private wireArbitrary(): void {
    const card = this.q<HTMLElement>("[data-arb]")!.closest(".proto-card") as HTMLElement;
    const send = this.q<HTMLButtonElement>("[data-arb-send]")!;
    const crcSend = this.q<HTMLButtonElement>("[data-arb-crc]")!;
    const onArb = (withCrc: boolean) => {
      const input = card.querySelector<HTMLTextAreaElement>("[data-arb]")!;
      const res = card.querySelector<HTMLElement>("[data-result]");
      if (!this.getConnected()) {
        if (res) this.showMsg(res, t("protocol.notConnected"), true);
        return;
      }
      let bytes: Uint8Array;
      try {
        bytes = hexToBytes(input.value);
      } catch {
        if (res) this.showMsg(res, t("protocol.invalidInput"), true);
        return;
      }
      if (!bytes.length) {
        if (res) this.showMsg(res, t("protocol.invalidInput"), true);
        return;
      }
      const frame = withCrc ? appendCrc(bytes) : bytes;
      if (res?.classList.contains("err")) {
        this.showMsg(res, this.view ? "" : t("protocol.empty"), false); // 上一次的错误说的不是这一次
        res.classList.remove("ok");
      }
      this.txLog(frame);
      // 任意指令不设 pending（只做原始收发，不做帧解析）
      this.rxBus.clearPending();
      this.api.send({ hex: bytesToHex(frame), newline: "none" }).catch((e) => {
        if (res) this.showMsg(res, t("protocol.sendError", { e }), true);
      });
    };
    send.addEventListener("click", () => onArb(false));
    crcSend.addEventListener("click", () => onArb(true));
  }

  // ── 请求 / 响应流水 ──
  private doRequest(frame: Uint8Array, count: number, res: HTMLElement, fmt: ResultFmt, start = 0): void {
    if (!this.getConnected()) return this.showMsg(res, t("protocol.notConnected"), true);
    this.clearReqTimer();
    this.txLog(frame);
    this.rxBus.setPending(pendingOf(frame));
    if (this.active && this.active.el !== res) this.view?.dropped(this.active.el);
    this.active = { el: res, fmt, count, start };
    this.view?.pending(res);
    this.reqTimer = window.setTimeout(() => {
      this.clearReqTimer();
      this.rxBus.clearPending();
      this.active = null;
      this.showMsg(res, t("protocol.timeout"), true);
    }, 1500);
    this.api.send({ hex: bytesToHex(frame), newline: "none" }).catch((e) => {
      this.clearReqTimer();
      this.rxBus.clearPending();
      this.active = null;
      this.showMsg(res, t("protocol.sendError", { e }), true);
    });
  }

  private handleResponse(r: ModbusResponse): void {
    if (!this.active) return;
    const a = this.active;
    this.clearReqTimer();
    this.active = null;
    this.showMsg(a.el, a.fmt(r, a.count), r.kind === "exception");
    this.view?.result(a.el, r, a.start, a.count);
  }

  private clearReqTimer(): void {
    if (this.reqTimer !== null) window.clearTimeout(this.reqTimer);
    this.reqTimer = null;
  }

  // ── ProtoController 实现 ──

  /** 协议页全局路由喂入原始流（仅活动协议消费解析） */
  onRaw(bytes: Uint8Array): void {
    // 展示缓冲（不消费）
    this.rxShow.push(...bytes.subarray(-MAX_BUF));
    if (this.rxShow.length > MAX_BUF) this.rxShow.splice(0, this.rxShow.length - MAX_BUF);
    this.renderRx();
    // 解析缓冲（消费匹配帧）
    const rs = this.rxBus.push(bytes);
    for (const r of rs) this.handleResponse(r);
  }

  setConnected(on: boolean): void {
    this.host.querySelectorAll<HTMLButtonElement>(".proto-go").forEach((b) => (b.disabled = !on));
  }

  snapshot(): Record<string, string> {
    const store: Record<string, string> = {};
    let i = 0;
    for (const input of this.host.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>(".proto-in")) {
      store[`i${i}`] = input.value;
      i++;
    }
    return store;
  }

  applySnapshot(s: Record<string, string>): void {
    const inputs = this.host.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>(".proto-in");
    inputs.forEach((el, i) => {
      const v = s[`i${i}`];
      if (v !== undefined) el.value = v;
    });
    this.view?.filled(this.host);
  }

  // ── 工具 ──
  /** 取一个整数输入；无效或越界时在结果行说明是哪一项、允许什么范围，并返回 null */
  private readInt(card: HTMLElement, key: string, label: string, min: number, max: number, res: HTMLElement): number | null {
    const n = parseNum(card.querySelector<HTMLInputElement>(`[data-${key}]`)!.value);
    if (n !== null && n >= min && n <= max) return n;
    this.showMsg(res, t("protocol.range", { field: t(label), min, max }), true);
    return null;
  }

  private readSlave(card: HTMLElement, res: HTMLElement): number | null {
    return this.readInt(card, "slave", "protocol.slave", 0, 255, res);
  }

  private showMsg(el: HTMLElement, msg: string, err: boolean): void {
    el.textContent = msg;
    if (this.view) el.title = msg;
    el.classList.toggle("err", err);
    el.classList.toggle("ok", !err);
  }

  private txLog(frame: Uint8Array): void {
    this.txShow.push(...Array.from(frame));
    if (this.txShow.length > MAX_BUF) this.txShow.splice(0, this.txShow.length - MAX_BUF);
    this.txView.value = bytesToHexSpaced(Uint8Array.from(this.txShow));
    this.txView.scrollTop = this.txView.scrollHeight;
  }

  /** 面板不可见时只记下，看得见了再画：整块重写几千字节，每来一批都做太贵 */
  private renderRx(): void {
    this.rxStale = this.canWatch && !this.rxView.clientWidth;
    if (this.rxStale) return;
    this.rxView.value = bytesToHexSpaced(Uint8Array.from(this.rxShow));
    this.rxView.scrollTop = this.rxView.scrollHeight;
  }
}
