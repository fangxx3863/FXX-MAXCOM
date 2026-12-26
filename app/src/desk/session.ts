// 一个会话在新界面里的样子：顶条写着连谁、左栏的提示和重连、右栏各组、发送条、日志角上的按钮。
// 功能本身都在 main.ts 的 SessionApp 和 pages/ 里，这里只决定显示什么、按钮接到哪个功能。
// 显示统一由 paint() 刷新：只有内容变了才动 DOM，所以可以随时多叫几次。
import { t } from "../i18n";
import type { SessionApp } from "../main";
import type { StatsSnapshot } from "../types";
import type { CtxItem } from "../contextmenu";
import { writeClipboard } from "../contextmenu";
import { engineText } from "../enginetext";
import { dragBar, menuAt, setText, setTitle, show } from "./kit";
import { hooks, RIGHT_W, rightOpen, saveUi, setRight, ui, VIEWS, type View } from "./state";
import { tip, undoTip, type TipOpts } from "./tips";

/** 每种画面的右栏里有哪些组 */
const SECS: Record<View, readonly string[]> = {
  logview: ["disp", "ms", "flt", "color", "save"],
  terminal: ["ms", "save"],
  plot: ["chan", "ms", "pdisp", "parse", "xaxis", "exp", "num", "disp", "flt", "color", "help"],
  protocol: ["mbtx", "mbrx", "ms", "disp", "flt", "color", "save"],
  flash: ["fopt", "ms", "disp", "flt", "color", "save"],
};
/** 没动过时折叠着的组：和这个画面关系不大的 */
const FOLDED: Partial<Record<View, readonly string[]>> = {
  plot: ["parse", "xaxis", "exp", "num", "disp", "flt", "color", "help"],
  protocol: ["disp", "flt", "color", "save"],
  flash: ["disp", "flt", "color", "save"],
};
/** 各种连接用到哪些参数；连着的时候改了这些要重连才生效 */
const PARAMS: Record<string, readonly string[]> = {
  serial: ["port", "baud", "databits", "parity", "stopbits", "flowctl"],
  tcp_client: ["tcphost", "tcpport"],
  udp_client: ["tcphost", "tcpport"],
  telnet: ["tcphost", "tcpport"],
  ssh: ["tcphost", "tcpport", "sshuser", "sshpass"],
  rtt: ["probe", "chip", "rttup", "rttdown", "rttaddr"],
  winusb: ["usbdev", "usbiface"],
  hid: ["hiddev", "hidreportid", "hidstrip"],
};
/** 参数在左栏的哪一行 */
const ROWS: Record<string, string> = {
  kind: "f-kind", port: "f-port", baud: "f-baud", databits: "f-fmt", parity: "f-fmt", stopbits: "f-fmt", flowctl: "f-flow", tcphost: "f-host", tcpport: "f-netport",
  sshuser: "f-user", sshpass: "f-pass", probe: "f-probe", chip: "f-chip", rttup: "f-chan", rttdown: "f-chan", rttaddr: "f-addr", usbdev: "f-usb", usbiface: "f-iface", hiddev: "f-hid", hidreportid: "f-report", hidstrip: "f-strip",
};
/** 决定连到哪一台、哪个口的那些参数 */
const TARGET = new Set(["kind", "port", "baud", "tcphost", "tcpport", "sshuser", "chip", "probe", "usbdev", "hiddev"]);
type Form = Record<string, string>;
const viewName = (v: View) => t(v === "protocol" ? "desk.modbus" : `page.${v}`);

/** 正在自己运行的东西：定时、循环、捕获点一下就停；烧录、发文件点一下去看 */
export interface Run {
  key: string;
  mark: string;
  title: string;
  run: () => void;
}

export const hexBad = (text: string) => !/^([0-9a-f]{2})+$/i.test(text.replace(/\s+/g, ""));
const oneLine = (s: string, n = 40) => (s.length > n ? `${s.slice(0, n)}…` : s).replace(/\n/g, "\\n");
const shortCount = (n: number) => (n < 1000 ? String(n) : n < 1e6 ? `${(n / 1000).toFixed(n < 1e4 ? 1 : 0)}k` : `${(n / 1e6).toFixed(1)}M`);
export const fmtSize = (n: number) => (n < 1024 ? `${Math.round(n)} B` : n < 1048576 ? `${(n / 1024).toFixed(1)} KB` : `${(n / 1048576).toFixed(2)} MB`);

export class Desk {
  /** 波形下面显示日志 / 数值表；终端下面显示发送条 */
  plotLog = true;
  table = false;
  sendBar = true;

  /** 正在用的连接参数；null = 没连着 */
  private used: Form | null = null;
  /** 点了连接、还没连上时用的那一份 */
  private asked: Form | null = null;
  /** 日志里最近记过的连接情况 */
  private noted: "" | "up" | "down" | "lost" = "";
  private upLabel = "";
  /** 左栏第二行的临时提示（终端画面里不能盖住字） */
  private leftHint = { text: "", err: false, until: 0 };
  /** 离开底部时的行数，用来算新增了多少 */
  private backBase = 0;
  private wasFollowing = true;
  /** 引擎里按规则丢掉的行数 */
  private ruleHidden = 0;
  private expKey = "";

  constructor(private s: SessionApp) {
    this.wireTop();
    this.wireLeft();
    this.wireRight();
    this.wireLog();
    this.wireSend();
  }

  private q<T extends HTMLElement>(sel: string): T {
    return this.s.q<T>(sel);
  }
  private on(sel: string, fn: (el: HTMLElement) => void) {
    const el = this.q(sel);
    el.addEventListener("click", () => {
      fn(el);
      this.paint();
    });
  }
  private chk(sel: string): HTMLInputElement {
    return this.q<HTMLInputElement>(sel);
  }

  get view(): View {
    if (ui.tiled) return ui.tileType;
    const p = this.s.currentPage as View;
    return VIEWS.includes(p) ? p : "logview";
  }
  /** 日志此刻看得见（绘图、Modbus、烧录画面里日志在下面） */
  get logShown(): boolean {
    return this.view !== "terminal" && (this.view !== "plot" || this.plotLog);
  }
  /** 看得见并且有通道数值表 */
  get tableShown(): boolean {
    return this.view === "plot" && this.table;
  }

  snapshot(): Form {
    return { "desk.page": this.s.currentPage, "desk.plotlog": this.plotLog ? "1" : "", "desk.table": this.table ? "1" : "", "desk.sendbar": this.sendBar ? "1" : "" };
  }
  restore(r: Form) {
    if (VIEWS.includes(r["desk.page"] as View)) this.s.currentPage = r["desk.page"] as View;
    if (this.view === "flash") void this.s.flashPage.refreshProbes();
    if (r["desk.plotlog"] !== undefined) this.plotLog = !!r["desk.plotlog"];
    if (r["desk.table"] !== undefined) this.table = !!r["desk.table"];
    if (r["desk.sendbar"] !== undefined) this.sendBar = !!r["desk.sendbar"];
    this.showPages();
    this.grow();
    this.paint();
  }

  // ── 画面 ──

  /** 按当前画面显示中间各块，并把日志那组按钮放到它们该在的那一条上 */
  showPages() {
    const v = this.view;
    show(this.q("#page-logview"), this.logShown);
    show(this.q("#page-terminal"), v === "terminal");
    show(this.q("#page-plot"), v === "plot");
    show(this.q("#page-stats"), this.tableShown);
    show(this.q("#page-protocol"), v === "protocol");
    show(this.q("#page-flash"), v === "flash");
    show(this.q(".d-strip"), v === "plot" && this.plotLog);
    show(this.q("#send-panel"), v !== "terminal" || this.sendBar);
    this.q(".d-top").dataset.kind = v === "terminal" || v === "plot" ? v : "log";
    const strip = this.q(".d-strip");
    const part = (k: string) => this.q(`[data-part="${k}"]`);
    if (v === "plot") {
      if (part("follow").parentElement !== strip) strip.prepend(part("follow"), part("clear"), part("filter"), part("find"));
    } else if (part("follow").parentElement === strip) {
      this.q(".slot-a").prepend(part("follow"));
      this.q(".slot-c").prepend(part("clear"));
      this.q(".slot-b").prepend(part("filter"), part("find"));
    }
  }

  // ── 顶条 ──
  private wireTop() {
    this.on("#d-term-copy", () => {
      const text = this.s.terminalPage.getSelectionText();
      if (!text) return this.tip(t("desk.copy.none"), true);
      void writeClipboard(text).then((ok) => (ok ? this.tip(t("desk.copied", { n: text.length }), false) : this.tip(t("ctx.copy.fail"), true)));
    });
    this.on("#d-term-paste", () => {
      void navigator.clipboard
        .readText()
        .then((text) => this.s.terminalPage.pasteTerm(text))
        .catch(() => this.tip(t("ctx.paste.failTerm"), true));
      this.s.terminalPage.focus();
    });
    this.on("#d-view", (b) => this.pickView(b));
    this.on("#d-sendbar", () => {
      this.sendBar = !this.sendBar;
      this.showPages();
    });
    this.on("#d-plotlog", () => {
      this.plotLog = !this.plotLog;
      this.showPages();
      if (this.plotLog) this.s.logViewPage.resync();
    });
    this.on("#d-filter-x", () => {
      const f = this.chk("#quick-filter");
      f.value = "";
      f.dispatchEvent(new Event("input"));
      f.focus();
    });
    this.on("#d-findopen", () => {
      if (ui.finding) ui.finding = false;
      else this.focusFind();
    });
    this.on("#d-cap-drop", (b) => menuAt(b, this.dropItems()));
    this.on("#d-cap", (b) => {
      const { capLog, capBin } = this.s;
      const drop = this.dropItems();
      menuAt(b, [
        { label: capLog === null ? t("desk.capLog") : t("desk.cap.stopLog", { n: Math.max(0, capLog) }), action: () => this.q("#capture-log-btn").click() },
        { label: capBin === null ? t("desk.capBin") : t("desk.cap.stopBin", { n: fmtSize(Math.max(0, capBin)) }), action: () => this.q("#capture-bin-btn").click() },
        ...(drop.length ? [{ sep: true }, ...drop] : []),
      ]);
    });
  }
  dropItems(): CtxItem[] {
    const one = (bin: boolean) => ({ label: t(bin ? "desk.capDropped.bin" : "desk.capDropped.log"), danger: true, action: () => void this.s.discardCapture(bin).catch(this.s.saveFailed) });
    return [...(this.s.capLog !== null ? [one(false)] : []), ...(this.s.capBin !== null ? [one(true)] : [])];
  }

  /** 光标进查找框；窄窗口里先把它露出来 */
  focusFind() {
    ui.finding = true;
    document.body.dataset.find = "on";
    const i = this.q<HTMLInputElement>(this.view === "terminal" ? "#d-term-find input" : "#find-input");
    i.focus();
    i.select();
  }

  private get stage(): "on" | "retry" | "busy" | "err" | "off" {
    const s = this.s;
    return s.connected ? "on" : s.phase === "reconnecting" ? "retry" : s.phase === "connecting" ? "busy" : s.phase === "failed" || s.lastError ? "err" : "off";
  }
  /** 「没连上：端口被占用」这样一句话 */
  statusText(): string {
    const e = !this.s.connected && this.s.lastError ? engineText(this.s.lastError) : "";
    return t(`desk.st.${this.stage}`) + (e ? `${t("desk.colon")}${e}` : "");
  }

  private paintTop() {
    const s = this.s;
    const st = this.stage;
    const to = this.target();
    setText(this.q("#d-name"), s.customName ? s.title : s.title.replace(/ @ .*/, "")); // 地方窄，波特率左栏里有
    setText(this.q("#d-phase"), st === "retry" ? `${t("desk.st.retry")} ${s.reconnectAttempt || ""}`.trim() : t(`desk.st.${st}`));
    this.q(".d-word").classList.toggle("keep", st === "retry" || st === "busy");
    setTitle(this.q(".d-word"), [s.title, to, t(`desk.st.${st}`)].filter((x, i, a) => x && a.indexOf(x) === i).join("　"));
    const btn = this.q("#connect-btn");
    btn.dataset.act = s.isBusy() ? "busy" : s.connected ? "stop" : "go";
    setTitle(btn, s.isBusy() ? t("conn.cancelHint") : t(s.connected ? "desk.cutFrom" : "desk.connTo", { to }));
    const term = this.q("#page-terminal");
    const off = s.connected || s.isBusy() ? "" : t("desk.term.off");
    if (term.dataset.off !== off) term.dataset.off = off;
    const view = this.q("#d-view");
    setText(view.querySelector("span")!, viewName(this.view));
    setTitle(view, t("desk.view.pick"));
    this.q("#d-sendbar").classList.toggle("on", this.sendBar);
    this.q("#d-plotlog").classList.toggle("on", this.plotLog);
    this.q("#d-findopen").classList.toggle("on", ui.finding);
    const bad = s.logViewPage.filterInvalid;
    this.q(".filter").classList.toggle("bad", bad);
    setTitle(this.q("#quick-filter"), t(bad ? "desk.filter.bad" : "desk.filter.title"));
    this.paintCaps();
  }

  /** 捕获按钮：正在录时写停止和已录多少；中等窗口用短字，再窄合成一个 */
  paintCaps() {
    const { capLog, capBin } = this.s;
    const wide = ui.size === "wide";
    const label = (sel: string, text: string, title: string) => {
      const b = this.q(sel);
      setText(b.querySelector(".btn-label")!, text);
      setTitle(b, title);
    };
    const lines = capLog === null ? "" : shortCount(Math.max(0, capLog));
    const size = capBin === null ? "" : fmtSize(Math.max(0, capBin)).replace(".00", "");
    label("#capture-log-btn", capLog === null ? t(wide ? "log.captureLog" : "desk.capLog.s") : t(wide ? "desk.capLog.on" : "desk.capLog.onS", { n: lines }), capLog === null ? t("desk.capLog") : t("desk.cap.stopLog", { n: lines }));
    label("#capture-bin-btn", capBin === null ? t(wide ? "log.captureBin" : "desk.capBin.s") : t(wide ? "desk.capBin.on" : "desk.capBin.onS", { n: size }), capBin === null ? t("desk.capBin") : t("desk.cap.stopBin", { n: size }));
    const any = capLog !== null || capBin !== null;
    this.q("#d-cap-drop").classList.toggle("show", any);
    this.q("#d-cap").classList.toggle("recording", any);
    label("#d-cap", capLog !== null ? t("desk.capLog.onS", { n: lines }) : capBin !== null ? t("desk.capBin.onS", { n: size }) : t("desk.cap"), t(any ? "desk.cap.stop" : "desk.cap.title"));
  }

  // ── 左栏：连接 ──
  private wireLeft() {
    this.on("#d-reconn", () => void this.s.toggleConnect(true));
    this.on("#d-undo", () => {
      if (this.used) this.s.applyConnForm(this.used);
    });
    setTitle(this.q("#d-reconn"), t("desk.reconn.title"));
    setTitle(this.q("#d-undo"), t("desk.undoForm.title"));
    // 改了要重连才生效的，马上标出来，不等下一次定时刷新
    for (const ev of ["input", "change"]) this.q(".conn-form").addEventListener(ev, () => this.paintLeft());
  }

  /** 点了连接：记下这次用的是哪一份参数 */
  connecting() {
    this.asked = this.s.connForm();
  }

  /** 填的参数里和正在用的不一样的那些 */
  private changed(): string[] {
    if (!this.used || !(this.s.connected || this.s.phase === "reconnecting")) return [];
    const now = this.s.connForm();
    if (now.kind !== this.used.kind) return ["kind"];
    return (PARAMS[now.kind] ?? []).filter((k) => now[k] !== this.used![k]);
  }
  /** 重连后会换成什么；改的不是连到哪（密码、接口、校验位…）时为空。串口只改了波特率就只写波特率 */
  get nextTarget(): string {
    const diff = this.changed().filter((k) => TARGET.has(k));
    if (!diff.length) return "";
    return diff.length === 1 && diff[0] === "baud" ? this.s.connForm().baud : this.s.formTarget();
  }
  /** 正在用（或正要用）的那一份参数里的一项；没连着时为 undefined */
  inUse(k: string): string | undefined {
    return (this.asked ?? this.used)?.[k];
  }
  /** 发起连接的一整套动作做完了：没有在连，就不再记着那一份 */
  settled() {
    if (!this.s.connected && !this.s.isBusy()) this.asked = null;
  }
  /** 连着谁；没连着时是填的那个 */
  target(): string {
    return this.s.connected && this.s.connText ? this.s.connText : this.s.formTarget();
  }

  /** 连接情况变了：记住在用的参数，并在日志里记一行 */
  linkChanged() {
    const s = this.s;
    if (s.connected) {
      // 断开的通知可能被合并掉，直接就是另一条连接（例如 AI 那边换了设备）
      const other = this.noted === "up" && s.connText !== this.upLabel;
      if (this.noted !== "up" || other) {
        this.used = this.asked ?? (other ? null : this.used) ?? s.connForm();
        this.asked = null;
        this.upLabel = s.connText;
        s.logViewPage.note(t(this.noted === "lost" ? "desk.note.again" : "desk.note.up", { to: this.upLabel }));
        this.noted = "up";
        this.focusTerminal();
      }
    } else if (this.noted === "up") {
      const lost = s.phase === "failed" || s.phase === "reconnecting";
      s.logViewPage.noteAfterTail(lost ? t("desk.note.lost", { e: engineText(s.lastError ?? "") || this.upLabel }) : t("desk.note.down", { to: this.upLabel }));
      this.noted = lost ? "lost" : "down";
    }
    if (!s.connected && s.phase !== "reconnecting") {
      this.used = null;
      if (s.phase !== "connecting") {
        if (!s.opening) this.asked = null; // 正在重连：这是旧连接断开的通知
        this.noted = this.noted === "" ? "" : "down";
      }
    }
    this.paint();
  }
  /** 在终端画面里连上了，光标直接进终端；正在别的框里打字就不抢 */
  private focusTerminal() {
    if (this.view !== "terminal" || this.s.el.classList.contains("hidden-session")) return;
    if (document.activeElement?.matches("input, textarea:not(.xterm-helper-textarea)")) return;
    requestAnimationFrame(() => this.s.terminalPage.focus());
  }

  private paintLeft() {
    const s = this.s;
    const diff = this.changed();
    const rows = new Set(diff.map((k) => ROWS[k]));
    for (const r of this.q(".conn-form").querySelectorAll<HTMLElement>(".row")) {
      const on = [...rows].some((c) => c && r.classList.contains(c));
      if (r.classList.contains("pend") !== on) r.classList.toggle("pend", on);
    }
    const retry = s.phase === "reconnecting";
    const bad = !s.connected && (s.lastError !== null || retry);
    const label = this.q("#conn-label");
    if (!s.connected && !bad && !s.isBusy()) setText(label, ""); // 已经断开了，不留着上一次连的是谁
    const hint = this.leftHint.until > Date.now() ? this.leftHint : null;
    const two = hint ? hint.text : diff.length ? t("desk.pending") : retry && s.lastError ? engineText(s.lastError) : "";
    const line = this.q("#d-msg2").querySelector("span")!;
    setText(line, two);
    setTitle(line, two);
    line.classList.toggle("bad", !!hint?.err);
    show(this.q("#d-reconn"), diff.length > 0);
    show(this.q("#d-undo"), diff.length > 0);
    const msg = this.q(".msg");
    msg.classList.toggle("bad", bad);
    msg.classList.toggle("wrap", bad && !two);
    msg.classList.toggle("two", !!hint && !label.textContent && !diff.length);
    // DTR / RTS 只对连着的串口有意义
    for (const k of ["dtr", "rts"]) {
      const c = this.chk(`#${k}-chk`);
      c.disabled = !s.connected;
      setTitle(c.closest("label")!, s.connected ? t("desk.line.on", { n: k.toUpperCase() }) : t("desk.line.off"));
    }
    const flash = this.q("#d-fopt");
    const opts = [this.chk("#flash-verify").checked && t("desk.fopt.verify"), this.chk("#flash-reset").checked && t("desk.fopt.reset"), this.chk("#flash-chip-erase").checked && t("desk.fopt.erase")].filter(Boolean);
    if (s.flashPage.needsBase) opts.unshift(t("desk.fopt.base", { a: this.chk("#flash-bin-base").value.trim() || t("desk.base.ph") }));
    setText(flash, opts.length ? opts.join(t("desk.sep")) : t("desk.fopt.none"));
    this.q("#flash-do").classList.toggle("prim", !!this.chk("#flash-file-path").value.trim());
    for (const b of this.q("#sidebar").querySelectorAll<HTMLElement>("button")) b.classList.toggle("active", !ui.tiled && b.dataset.page === this.view);
  }

  /** 收发读数（轮询，只有当前会话） */
  stats(st: StatsSnapshot) {
    setText(this.q("#sb-rx"), fmtSize(st.rx_bytes));
    setText(this.q("#sb-tx"), fmtSize(st.tx_bytes));
    setText(this.q("#d-rxrate"), `${fmtSize(st.rx_rate_kbs * 1024)}/s`);
    setText(this.q("#d-txrate"), `${fmtSize(st.tx_rate_kbs * 1024)}/s`);
    const crc = this.q("#d-crc");
    const frame = this.q("#d-frame");
    setText(crc, `CRC ${st.crc_errors}`);
    setText(frame, `${t("desk.frame")} ${st.frame_errors}`);
    crc.classList.toggle("bad", st.crc_errors > 0);
    frame.classList.toggle("bad", st.frame_errors > 0);
    this.ruleHidden = st.filtered_lines ?? 0;
  }

  // ── 提示 ──

  /** 轻提示。终端画面里不压在字上，写到左栏 */
  tip(text: string, err: boolean, o: TipOpts = {}) {
    // 新提示顶掉旧的，不管那一条在上边还是下边；能撤销的留着
    if (!o.act) for (const old of [".tips.at-top", ".tips.at-bottom"].flatMap((k) => [...this.q(k).querySelectorAll(".tip:not(.act)")])) old.remove();
    if (this.view === "terminal" && ui.left && ui.size !== "slim" && !o.act) {
      this.leftHint = { text, err, until: Date.now() + 4000 };
      this.paintLeft();
      return;
    }
    tip(this.q(err ? ".tips.at-bottom" : ".tips.at-top"), text, { err, ...o });
  }
  /** 提示放在被清空的那一块：波形在上面，其余都在底边（刚清空，底边没有字可挡） */
  undoable(text: string, undo: () => void, top = false) {
    undoTip(this.q(top ? ".tips.at-top" : ".tips.at-bottom"), text, () => {
      undo();
      this.paint();
    });
  }

  // ── 右栏 ──
  private isOpen(id: string): boolean {
    return ui.sec[`${this.view}.${id}`] ?? !FOLDED[this.view]?.includes(id);
  }
  /** 打开右栏并展开某一组，闪一下标题 */
  openSec(id: string) {
    setRight(this.view, true);
    ui.sec[`${this.view}.${id}`] = true;
    saveUi();
    hooks.layout();
    this.paint();
    const el = this.sec(id);
    el.scrollIntoView?.({ block: "nearest" });
    el.classList.add("flash");
    window.setTimeout(() => el.classList.remove("flash"), 900);
  }
  private sec(id: string): HTMLElement {
    return this.q(`.sec[data-sec="${id}"]`);
  }

  private wireRight() {
    for (const el of this.q(".d-right").querySelectorAll<HTMLElement>(".sec")) {
      const id = el.dataset.sec!;
      el.querySelector(".sec-h")!.addEventListener("click", () => {
        ui.sec[`${this.view}.${id}`] = !this.isOpen(id);
        saveUi();
        this.paintRight();
      });
    }
    // 加一行：展开这一组，光标进新行的内容框
    for (const [btn, id, rows] of [["#ms-add", "ms", "#ms-rows"], ["#flt-add", "flt", "#flt-rows"], ["#color-add", "color", "#color-rows"]]) {
      this.on(btn, () => {
        ui.sec[`${this.view}.${id}`] = true;
        this.paintRight();
        const box = this.q(rows).lastElementChild?.querySelector<HTMLElement>(".ms-content");
        box?.scrollIntoView?.({ block: "nearest" });
        box?.focus();
      });
    }
    dragBar(this.q(".vbar.r"), "x", () => ui.rightW, (v) => {
      ui.rightW = Math.round(Math.max(RIGHT_W[0], Math.min(RIGHT_W[1], v)));
      hooks.layout();
    }, saveUi, -1);
    dragBar(this.q(".d-strip"), "y", () => hooks.logH(), (v) => {
      ui.logH = hooks.fitLog(v);
      hooks.layout();
    }, saveUi, -1);
    this.on("#d-gain0", () => this.s.plotPage.resetScale());
    this.on("#d-table", () => {
      this.table = !this.table;
      this.showPages();
    });
    this.on("#d-fopt", () => this.openSec("fopt"));
    this.on("#d-term-all", () => this.s.terminalPage.selectAllTerm());
    const ch = () => {
      const v = this.q<HTMLSelectElement>("#d-exp-ch").value;
      return v === "" ? null : Number(v);
    };
    this.on("#d-png", () => void this.s.plotPage.copyImage(ch()));
    this.s.plotPage.keysOn = () => ui.pane === "plot";
    this.s.statsPage.look = (i) => this.s.plotPage.lookOf(i);
    this.s.flashPage.onDone = (kind, _ok, text) => this.s.logViewPage.note(kind === "flash" ? text : t("desk.note.modem", { e: text }));
    this.on("#d-csv", () => void this.s.plotPage.exportCsv(ch()));
    this.on("#d-csv-view", () => void this.s.plotPage.exportCsv(ch(), true));
  }

  private paintRight() {
    const v = this.view;
    const s = this.s;
    const words = (id: string) => [...this.sec(id).querySelectorAll<HTMLElement>(".sec-b .row:not(.hidden) .dd-label")].map((e) => e.textContent ?? "");
    const pick = (sel: string) => this.q<HTMLSelectElement>(sel).selectedOptions?.[0]?.textContent ?? "";
    const rules = s.rulesPanel.snapshot();
    const n = (k: number) => t("desk.sum.n", { n: k });
    const loop = this.chk("#ms-loop").checked;
    const sum: Record<string, () => string> = {
      disp: () => words("disp").join(" · "),
      ms: () => n(s.msRows.length),
      flt: () => n(rules.filters.length),
      color: () => (rules.master ? n(rules.colors.length) : t("desk.sum.off")),
      pdisp: () => words("pdisp").slice(0, 2).join(" · "),
      parse: () => `${words("parse")[0] ?? ""} · ${t("desk.bad")} ${this.q("#plot-bad").classList.contains("hidden") ? 0 : this.q("#plot-bad").textContent}`,
      xaxis: () => this.q("#plot-info").querySelector(".n")?.textContent ?? "",
      num: () => pick("#set-num-fmt-mode"),
    };
    for (const el of this.q(".d-right").querySelectorAll<HTMLElement>(".sec")) {
      const id = el.dataset.sec!;
      const has = SECS[v].includes(id);
      show(el, has);
      if (!has) continue;
      const open = this.isOpen(id);
      el.classList.toggle("open", open);
      el.querySelector(".sec-h")!.setAttribute("aria-expanded", String(open));
      const box = el.querySelector<HTMLElement>(".sum")!;
      const text = id === "flt" && this.ruleHidden ? t("desk.hid.rule", { n: this.ruleHidden }) : id === "ms" && loop ? (this.q("#ms-status").textContent ?? "") : open ? "" : (sum[id]?.() ?? "");
      setText(box, text);
      setTitle(box, text);
    }
    s.plotPage.statChars = Math.floor((ui.rightW - 54) / 4 / 6.7); // 四列等宽数字，11px 一个字最宽 6.6px
    show(this.q("#d-gain0"), s.plotPage.scaled);
    this.q("#d-table").classList.toggle("on", this.table);
    show(this.q("#d-term-all"), v === "terminal");
    show(this.q("#d-hexsplit"), this.chk("#hex-display").checked);
    show(this.q(".f-base"), s.flashPage.needsBase);
    // 导出哪个通道：通道变了才重建
    const labels = s.plotPage.channelLabels;
    const key = labels.join("\n");
    if (key !== this.expKey) {
      this.expKey = key;
      const sel = this.q<HTMLSelectElement>("#d-exp-ch");
      const was = sel.value;
      sel.replaceChildren(new Option(t("desk.exp.all"), ""), ...labels.map((l, i) => new Option(l, String(i))));
      sel.value = was && Number(was) < labels.length ? was : "";
    }
  }

  // ── 日志角上的按钮 ──
  private wireLog() {
    this.on("#d-hid-box", () => {
      const f = this.chk("#quick-filter");
      f.focus();
      f.select();
    });
    this.on("#d-hid-rule", () => this.openSec("flt"));
    this.on("#d-back", () => this.follow());
    this.on("#d-pick-copy", () => this.copyPicked());
    this.on("#d-pick-cancel", () => {
      window.getSelection()?.removeAllRanges();
      this.follow();
    });
  }
  private follow() {
    const c = this.chk("#autoscroll");
    c.checked = true;
    c.dispatchEvent(new Event("change", { bubbles: true }));
  }
  /** 日志里选中的字 */
  picked(): string {
    const sel = window.getSelection?.();
    if (!sel || sel.isCollapsed || !sel.anchorNode || !this.q("#log-view").contains(sel.anchorNode)) return "";
    return sel.toString();
  }
  copyPicked() {
    const text = this.picked();
    if (!text) return this.tip(t("desk.copy.none"), true);
    void writeClipboard(text).then((ok) => (ok ? this.tip(t("desk.copied", { n: text.length }), false) : this.tip(t("ctx.copy.fail"), true)));
  }
  /** 日志上的右键菜单 */
  logMenu(): CtxItem[] {
    return [
      { label: t("ctx.copy"), enabled: !!this.picked(), action: () => this.copyPicked() },
      { label: t("desk.selVisible"), action: () => window.getSelection()?.selectAllChildren(this.q("#log-view")) },
      { sep: true },
      { label: t("desk.popout.menu"), enabled: this.s.connected, action: () => this.s.popout("logview") },
      { label: t("desk.saveNow"), action: () => this.q("#save-history-btn").click() },
    ];
  }

  /** 撤销清空日志；放回来的行不算「新增」 */
  restoreLog(undo: () => void) {
    const lv = this.s.logViewPage;
    const was = lv.total;
    undo();
    this.backBase += lv.total - was;
  }

  private paintLog() {
    if (!this.logShown) return;
    const lv = this.s.logViewPage;
    const box = this.q("#d-hid-box");
    const hid = lv.filteredCount;
    const bad = lv.filterInvalid;
    setText(box, [bad ? t("desk.filter.bad") : "", hid ? t("desk.hid.box", { n: hid }) : ""].filter(Boolean).join(t("desk.sep")));
    box.classList.toggle("show", bad || hid > 0);
    box.classList.toggle("err", bad);
    const rule = this.q("#d-hid-rule");
    setText(rule, t("desk.hid.rule", { n: this.ruleHidden }));
    rule.classList.toggle("show", this.ruleHidden > 0);
    const following = this.chk("#autoscroll").checked;
    if (this.wasFollowing && !following) this.backBase = lv.total;
    else if (lv.total < this.backBase) this.backBase = 0; // 清空过
    this.wasFollowing = following;
    const picked = !!this.picked();
    const more = Math.max(0, lv.total - this.backBase);
    const back = this.q("#d-back");
    setText(back, more ? t("desk.back.n", { n: more }) : t("desk.back"));
    back.classList.toggle("show", !following && !picked && !lv.fits);
    this.q(".picked").classList.toggle("show", picked);
  }

  // ── 发送条 ──
  private get box(): HTMLTextAreaElement {
    return this.q<HTMLTextAreaElement>("#send-input");
  }
  /** 输入框随内容变高，最多六行 */
  grow() {
    const b = this.box;
    b.style.height = "18px";
    if (b.scrollHeight > 20) b.style.height = `${Math.min(108, b.scrollHeight)}px`;
  }
  private put(v: string) {
    this.box.value = v;
    this.grow();
    this.box.focus();
    this.box.setSelectionRange(v.length, v.length);
  }

  private wireSend() {
    this.box.addEventListener("input", () => {
      this.grow();
      this.paintSend();
    });
    this.on("#d-swap", () => {
      this.s.retime();
      this.box.focus();
    });
    this.on("#d-hist", (b) => {
      const list = this.s.sendHistory().slice(0, 20);
      menuAt(b.closest<HTMLElement>(".in-w")!, list.length ? list.map((v) => ({ label: oneLine(v, 80), action: () => this.put(v) })) : [{ label: t("desk.hist.none"), enabled: false }], true);
    });
    this.on("#d-how", (b) => {
      const set = (v: boolean) => () => {
        ui.enterSends = v;
        saveUi();
        this.paintSend();
      };
      menuAt(b, [{ label: t("desk.how.enter"), ticked: ui.enterSends, action: set(true) }, { label: t("desk.how.ctrl"), ticked: !ui.enterSends, action: set(false) }], true);
    });
    this.on("#d-send-more", (b) => {
      const nl = this.s.newlineDd;
      const flip = (sel: string) => () => this.chk(sel).click();
      const job = this.s.fileJob;
      menuAt(b, [
        ...["none", "\\n", "\\r", "\\r\\n"].map((v) => ({ label: v === "none" ? t("desk.nl.none") : t("desk.nl.add", { v }), ticked: nl.value === v, action: () => nl.setValue(v) })),
        { sep: true },
        ...(this.s.sendModeDd.el.offsetWidth ? [] : [{ label: t("desk.more.hex"), ticked: this.s.sendModeDd.value === "hex", action: () => this.s.sendModeDd.setValue(this.s.sendModeDd.value === "hex" ? "text" : "hex") }]),
        ...(this.q(".timer").offsetWidth ? [] : [{ label: t("log.timer"), ticked: this.chk("#timer-send").checked, action: flip("#timer-send") }]), // 很窄的格子里放不下
        { label: t("desk.more.direct"), ticked: this.chk("#direct-input").checked, action: flip("#direct-input") },
        { label: t("desk.more.echo"), ticked: this.chk("#local-echo").checked, action: flip("#local-echo") },
        { sep: true },
        { label: t(job ? "desk.more.fileStop" : "desk.more.file"), danger: !!job, action: () => this.q("#file-btn").click() },
      ], true);
    });
    setTitle(this.s.newlineDd.el, t("desk.nl.title"));
  }

  private paintSend() {
    const s = this.s;
    const b = this.box;
    const to = s.customName ? s.title : s.title.replace(/ @ .*/, "");
    const w = b.clientWidth;
    const ph = !s.connected ? t(w < 190 ? "desk.box.offS" : "desk.box.off") : t("desk.box.to", { name: to }) + (w < 340 ? "" : `　${t(ui.enterSends ? "desk.box.enter" : "desk.box.ctrl")}`);
    if (b.placeholder !== ph) b.placeholder = ph;
    const hex = s.sendModeDd.value === "hex";
    const bad = hex && !!b.value.trim() && hexBad(b.value);
    b.classList.toggle("bad", bad);
    if (b.title !== (bad ? t("desk.badHex") : "")) b.title = bad ? t("desk.badHex") : "";
    const timed = s.timed;
    const swap = this.q("#d-swap");
    show(swap, !!timed && !!b.value && !bad && (timed.content !== b.value || timed.mode !== s.sendModeDd.value));
    if (timed) setTitle(swap, t("desk.swap.title", { v: oneLine(timed.content) }));
    setTitle(this.chk("#timer-send").closest("label")!, timed ? t("desk.timer.on", { v: oneLine(timed.content) }) : t("desk.timer.title"));
    const send = this.q("#send-btn");
    send.classList.toggle("prim", s.connected);
    setTitle(send, s.connected ? t("desk.send.title", { name: to }) : t("desk.send.off"));
    const file = this.q("#file-btn");
    const job = s.fileJob;
    file.classList.toggle("rec", !!job);
    setText(file.querySelector(".btn-label")!, job ? t("desk.file.on", { pct: job.pct }) : t("desk.file"));
    setTitle(file, job ? t("desk.file.stop", { name: job.name }) : t("desk.file.title"));
    // 左栏收起时，发送条上写着发给谁
    const who = this.q(".who");
    who.querySelector(".dot")!.className = this.q("#conn-state").className;
    setText(who.querySelector("b")!, to);
    setText(who.querySelector("span")!, `↓${this.q("#d-rxrate").textContent}`);
  }

  // ── 正在运行的 ──
  runs(): Run[] {
    const s = this.s;
    const out: Run[] = [];
    const f = s.flashPage.running;
    const pct = (n: number) => (n < 0 ? "" : ` ${n}%`);
    if (f) out.push({ key: "p", mark: t(f.kind === "flash" ? "desk.mark.flash" : "desk.mark.file") + pct(f.pct), title: t(f.kind === "flash" ? "desk.run.flash" : "desk.run.modem"), run: () => s.goTo("flash") });
    const job = s.fileJob;
    if (job) out.push({ key: "f", mark: `${t("desk.mark.file")}${pct(job.pct)}`, title: t("desk.run.file", { name: job.name, pct: job.pct }), run: () => s.goTo(null) });
    if (s.timed) out.push({ key: "t", mark: t("desk.mark.timer"), title: t("desk.run.timer", { ms: this.chk("#timer-ms").value, v: oneLine(s.timed.content) }), run: () => this.chk("#timer-send").click() });
    if (this.chk("#ms-loop").checked) out.push({ key: "l", mark: t("desk.mark.loop"), title: t("desk.run.loop"), run: () => this.chk("#ms-loop").click() });
    if (s.capLog !== null || s.capBin !== null)
      out.push({ key: "c", mark: t("desk.mark.cap"), title: t("desk.run.cap"), run: () => this.q(s.capLog !== null ? "#capture-log-btn" : "#capture-bin-btn").click() });
    return out;
  }

  /** 右栏收着时，里面有要让人知道的事（规则在藏行、有坏行、跳过了数据）：参数按钮上点个红点。没有时为空 */
  get warning(): string {
    if (rightOpen(this.view)) return "";
    const plot = this.view === "plot";
    const bad = this.q("#plot-bad");
    if (plot && !bad.classList.contains("hidden")) return t("desk.warn.bad", { n: bad.textContent ?? "" });
    if (plot && this.s.plotPage.skipped) return t("desk.warn.skip");
    return this.logShown && this.ruleHidden > 0 ? t("desk.hid.rule", { n: this.ruleHidden }) : "";
  }

  /** 左栏收着时，在顶条上换画面 */
  private pickView(b: HTMLElement) {
    menuAt(b, VIEWS.map((v) => ({ label: viewName(v), ticked: !ui.tiled && v === this.view, action: () => this.q(`#sidebar [data-page="${v}"]`).click() })));
  }

  paint() {
    this.paintTop();
    this.paintLeft();
    this.paintRight();
    this.paintLog();
    this.paintSend();
  }
}
