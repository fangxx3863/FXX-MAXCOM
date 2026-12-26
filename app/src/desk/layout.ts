// 新界面的页面结构：左栏管连谁，右栏管怎么看，中间只有数据，发送条在最底下（ADR-0029）。
// 控件的 id 和旧界面（index.html）相同，功能代码因此只有一份；新增的控件以 d- 开头。
// 每个会话一份 SESSION；窗口级的（标题行、会话列表）只有一份。scripts/check-selectors.mjs 会核对两边的 id。
import { t } from "../i18n";
import type { IconName } from "../icons";

const esc = (s: string) => s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!);
const T = (key: string) => esc(t(key));
const tip = (key?: string) => (key ? ` title="${T(key)}"` : "");
const ico = (name: IconName) => `<i data-icon="${name}" aria-hidden="true"></i>`;
const dd = (id: string) => `<div id="${id}"></div>`;
const DRAG = "data-tauri-drag-region";

interface Opt { cls?: string; icon?: IconName; title?: string; attr?: string }
/** 带字的按钮；文字放在 .btn-label 里，换字时图标不受影响 */
const btn = (id: string, text: string, o: Opt = {}) =>
  `<button type="button" id="${id}"${o.cls ? ` class="${o.cls}"` : ""}${tip(o.title)} ${o.attr ?? ""}>${o.icon ? ico(o.icon) : ""}<span class="btn-label">${T(text)}</span></button>`;
/** 只有图标的按钮 */
const ib = (id: string, icon: IconName, title: string, cls = "", attr = "") =>
  `<button type="button" id="${id}" class="only-i ${cls}"${tip(title)} aria-label="${T(title)}" ${attr}>${ico(icon)}</button>`;
/** 勾选框 */
const check = (id: string, text: string, o: Opt & { on?: boolean } = {}) =>
  `<label class="ck ${o.cls ?? ""}"${tip(o.title)}><input id="${id}" type="checkbox"${o.on ? " checked" : ""} />${text ? `<span>${T(text)}</span>` : ""}</label>`;
/** 样子是按钮的勾选框：按下时变深 */
const toggle = (id: string, text: string, o: Opt & { on?: boolean } = {}) =>
  `<label class="tgl ${o.cls ?? ""}"${tip(o.title)}><input id="${id}" type="checkbox"${o.on ? " checked" : ""} />${o.icon ? ico(o.icon) : ""}<span class="btn-label">${T(text)}</span></label>`;
const input = (id: string, attr = "", title?: string) => `<input id="${id}" type="text" spellcheck="false" autocomplete="off" ${attr}${tip(title)} />`;
const num = (id: string, attr = "", title?: string) => `<input id="${id}" type="number" ${attr}${tip(title)} />`;
const ph = (key: string) => `placeholder="${T(key)}"`;
const unit = (key: string) => `<span class="u">${T(key)}</span>`;
/** 参数行：右对齐的标签 + 控件 */
const row = (label: string, inner: string, o: { cls?: string; id?: string; title?: string } = {}) =>
  `<div class="row ${o.cls ?? ""}"${o.id ? ` id="${o.id}"` : ""}${tip(o.title)}><span class="lb">${label ? T(label) : ""}</span>${inner}</div>`;
/** 右栏的一组：标题行常驻，点标题折叠；折叠时右边写摘要 */
const sec = (id: string, title: string, body: string, o: { tools?: string; bodyId?: string; bodyCls?: string } = {}) =>
  `<section class="sec" data-sec="${id}"><div class="sec-t"><button type="button" class="sec-h"><i class="tri-i"></i><b>${T(title)}</b><span class="sum"></span></button>${o.tools ?? ""}</div>` +
  `<div class="sec-b ${o.bodyCls ?? ""}"${o.bodyId ? ` id="${o.bodyId}"` : ""}>${body}</div></section>`;
const options = (list: [string, string][]) => list.map(([v, k]) => `<option value='${v}'>${T(k)}</option>`).join("");

// ── 标题行：窗口级的按钮。会话那一段（.d-top）盖在中间 ──
export const titleHtml = () => `
  <div class="tb-bg" ${DRAG}></div>
  ${ib("d-left", "panel", "desk.left", "flat")}
  <div class="d-tr" ${DRAG}>
    ${ib("d-popout", "external", "desk.popout", "flat")}
    ${ib("theme-btn", "palette", "theme.switch", "flat")}
    ${btn("d-params", "desk.params", { icon: "sliders", cls: "s-ico", title: "desk.params.title" })}
  </div>`;

// ── 会话列表 ──
export const treeHtml = () => `
  <h3><span>${T("desk.sessions")}</span><span class="sp"></span>
    ${ib("d-tile", "tiles", "desk.tile", "flat")}${ib("d-more-sess", "more", "desk.sessMenu", "flat")}${ib("tab-new", "add", "desk.sessNew", "flat")}</h3>
  <div id="d-tilerow" class="hidden">
    <span class="seg" role="group"><button type="button" data-tile="logview">${T("page.logview")}</button><button type="button" data-tile="terminal">${T("page.terminal")}</button></span>
    <select id="d-tilelayout" title="${T("desk.tileLayout")}">${options([["grid", "desk.tile.grid"], ["master", "desk.tile.master"], ["dwindle", "desk.tile.dwindle"]])}</select>
    <button type="button" id="d-untile" title="${T("desk.untile.title")}">${T("desk.untile")}</button>
  </div>
  <div class="tree-w"><div id="tabstrip" role="list"></div></div>`;

// ── 顶条里属于会话的一段：左边管连接，右边是当前画面的常用动作（位置固定，内容随画面换） ──
const top = () => `
<div class="d-top" ${DRAG}>
  <div class="d-tl" ${DRAG}>
    <button type="button" id="connect-btn"></button>
    <i id="conn-state" class="dot off"></i>
    <div class="d-word" ${DRAG}><b id="d-name" ${DRAG}></b><span id="d-phase" ${DRAG}></span></div>
    <span id="d-topmarks" class="marks"></span>
  </div>
  <button type="button" id="d-view"><span></span></button>
  <div class="d-tm" ${DRAG}>
    <div class="slot-a">
      <span class="seg lt" data-part="follow" role="group">${toggle("autoscroll", "log.autoscroll", { on: true, icon: "arrow-down", cls: "s-ico", title: "desk.follow.title" })}${toggle("hex-display", "desk.hex", { title: "desk.hex.title" })}</span>
      <span class="seg tt" role="group">${btn("d-term-copy", "ctx.copy", { icon: "copy", cls: "s-ico", title: "desk.termCopy" })}${btn("d-term-paste", "ctx.paste", { icon: "paste", cls: "s-ico", title: "desk.termPaste" })}</span>
      <span class="seg pt" role="group">${btn("plot-hold", "desk.hold", { icon: "pause", cls: "s-ico", title: "desk.hold.title" }).replace("</button>", `${ico("play")}</button>`)}${btn("plot-fit", "desk.fit", { icon: "fit", cls: "s-ico", title: "desk.fit.title" })}${btn("plot-measure-btn", "desk.measure", { icon: "measure", cls: "s-ico", title: "desk.measure.title" })}</span>
    </div>
    <div class="slot-c">
      ${btn("clear-log", "common.clear", { icon: "trash", cls: "lt s-ico clr", title: "desk.clearLog", attr: `data-part="clear"` })}
      <span class="tt" id="d-term-clear"></span>
      ${btn("plot-clear", "common.clear", { icon: "trash", cls: "pt s-ico clr", title: "desk.clearPlot" })}
    </div>
    <div class="slot-b">
      <div class="lt box filter" data-part="filter">${ico("filter")}${input("quick-filter", ph("desk.filter.ph"), "desk.filter.title")}${ib("d-filter-x", "close", "desk.filter.clear", "flat")}</div>
      <div class="lt find" id="find-bar" data-part="find">
        <div class="box">${ico("search")}${input("find-input", ph("desk.find.ph"), "find.title")}<span id="find-count" class="count empty"></span>${ib("find-close", "close", "desk.find.clear", "flat")}</div>
        <span class="seg">${ib("find-prev", "chevron-up", "find.prev")}${ib("find-next", "chevron-down", "find.next")}</span>
      </div>
      <div class="tt opts"><span id="d-term-echo"></span>${btn("d-sendbar", "desk.sendbar", { title: "desk.sendbar.title" })}</div>
      <div class="tt find" id="d-term-find"></div>
      <span class="pt seg" id="plot-mode" role="group"><button type="button" data-split="channel"${tip("desk.stream.title")}>${T("desk.stream")}</button><button type="button" data-split="package"${tip("desk.package.title")}>${T("desk.package")}</button></span>
      <span class="pt inl" id="plot-span-ctl"${tip("plot.span.title")}><span class="lb">${T("plot.span")}</span>${dd("plot-span-dd")}</span>
      ${btn("d-plotlog", "desk.plotLog", { cls: "pt", title: "desk.plotLog.title" })}
    </div>
    ${ib("d-findopen", "search", "desk.find.open")}
    <div class="caps">
      <span class="seg cap-two">${btn("capture-log-btn", "log.captureLog", { title: "desk.capLog" })}${btn("capture-bin-btn", "log.captureBin", { title: "desk.capBin" })}</span>
      ${ib("d-cap-drop", "close", "desk.capDrop", "flat cap-two")}
      ${btn("d-cap", "desk.cap", { title: "desk.cap.title" })}
    </div>
  </div>
  <div class="d-drag" ${DRAG}><span ${DRAG}>MAXCOM</span></div>
</div>`;

// ── 左栏上段：连接参数（高度固定，换类型时下面不动）和五个画面 ──
const conn = () => `
<section class="d-conn">
  <h3>${T("desk.conn")}</h3>
  <div class="conn-box">
    <div class="conn-form">
      ${row("desk.type", dd("conn-type-dd"), { cls: "f-kind" })}
      ${row("desk.port", dd("serial-port-dd") + ib("refresh-ports", "refresh", "refresh.ports", "sq"), { cls: "serial-only f-port" })}
      ${row("desk.baud", dd("baud-dd"), { cls: "serial-only f-baud" })}
      ${row("desk.format", dd("databits-dd") + dd("parity-dd") + dd("stopbits-dd"), { cls: "serial-only tiny f-fmt" })}
      ${row("desk.flow", dd("flowctl-dd"), { cls: "serial-only f-flow" })}
      ${row("desk.host", dd("tcp-host-dd"), { cls: "net-only f-host" })}
      ${row("desk.netport", num("tcp-port", `value="8888" ${ph("tcp.port.placeholder")}`), { cls: "net-only f-netport" })}
      ${row("desk.user", input("ssh-user"), { cls: "ssh-only f-user" })}
      ${row("desk.pass", `<input id="ssh-pass" type="password" ${ph("desk.pass.ph")} />`, { cls: "ssh-only f-pass" })}
      ${row("desk.probe", dd("probe-dd") + ib("refresh-probes", "refresh", "refresh.probes", "sq"), { cls: "rtt-only f-probe" })}
      ${row("desk.chip", dd("rtt-chip-dd"), { cls: "rtt-only f-chip" })}
      ${row("desk.chan", unit("desk.chan.up") + num("rtt-up", `min="0" value="0"`, "rtt.up.title") + unit("desk.chan.down") + num("rtt-down", `min="0" value="0"`, "rtt.down.title"), { cls: "rtt-only f-chan" })}
      ${row("desk.addr", input("rtt-addr", ph("desk.addr.ph"), "rtt.addr.title"), { cls: "rtt-only f-addr" })}
      ${row("desk.device", dd("usb-device-dd") + ib("refresh-usb", "refresh", "refresh.usb", "sq"), { cls: "usb-only f-usb" })}
      ${row("desk.iface", dd("usb-iface-dd"), { cls: "usb-only f-iface" })}
      ${row("desk.device", dd("hid-device-dd") + ib("refresh-hid", "refresh", "refresh.hid", "sq"), { cls: "hid-only f-hid" })}
      ${row("desk.report", num("hid-report-id", `min="0" max="255" value="0"`, "hid.reportId.title"), { cls: "hid-only f-report" })}
      ${row("", check("hid-strip", "desk.strip", { on: true, title: "hid.strip.title" }), { cls: "hid-only f-strip" })}
      ${row("", `<label class="ck serial-only"><input id="dtr-chk" type="checkbox" /><span>DTR</span></label><label class="ck serial-only"><input id="rts-chk" type="checkbox" /><span>RTS</span></label>` + check("auto-reconnect", "desk.auto", { on: true, title: "desk.auto.title" }), { cls: "opts" })}
    </div>
    <div class="msg"><p id="conn-label"></p><p id="d-msg2"><span></span><button type="button" id="d-reconn">${T("desk.reconn")}</button><button type="button" id="d-undo" class="link">${T("desk.undoForm")}</button></p></div>
  </div>
  <nav id="sidebar">
    ${(["logview:transfer", "terminal:terminal", "plot:plot", "protocol:protocol", "flash:flash"] as const).map((p) => {
      const [id, icon] = p.split(":") as [string, IconName];
      return `<button type="button" class="sub" data-page="${id}">${ico(icon)}<span>${T(id === "protocol" ? "desk.modbus" : `page.${id}`)}</span></button>`;
    }).join("")}
  </nav>
</section>`;

// ── 左栏下段：工具、设置和收发读数 ──
const foot = () => `
<section class="d-foot">
  <div class="apps">
    <button type="button" class="sub" data-page="tools">${ico("tools")}<span>${T("desk.tools")}</span></button>
    <button type="button" class="sub" data-page="settings">${ico("settings")}<span>${T("page.settings")}</span><span id="d-mcp" class="ok"></span></button>
  </div>
  <div class="reads">
    <div class="rd"><span class="lb">${T("desk.rx")}</span><span id="sb-rx">0 B</span><span id="d-rxrate">0 B/s</span></div>
    <div class="rd"><span class="lb">${T("desk.tx")}</span><span id="sb-tx">0 B</span><span id="d-txrate">0 B/s</span></div>
    <div class="rd"><span class="lb">${T("desk.errs")}</span><span id="d-crc">CRC 0</span><span id="d-frame">${T("desk.frame")} 0</span></div>
  </div>
  <span id="sb-state" class="sr"></span><span id="sb-rate" class="sr"></span>
</section>`;

// ── 中间 ──
const flash = () => `
<section id="page-flash" class="page ops hidden">
  <div class="fl-r"><span class="lb">${T("flash.probe")}</span>${dd("flash-probe-dd")}${ib("flash-refresh-probes", "refresh", "refresh.probes", "sq")}
    <span class="lb">${T("flash.chip")}</span>${dd("flash-chip-dd")}
    <span class="fw"><span class="lb">${T("flash.firmware")}</span>${input("flash-file-path", `readonly ${ph("flash.file.placeholder")}`)}${btn("flash-browse", "flash.browse")}</span>
    <input id="flash-file-input" type="file" class="hidden" accept=".elf,.hex,.ihx,.bin,.uf2,.out,.axf" /></div>
  <div class="fl-r"><span class="lb"></span><button type="button" id="flash-do" class="prim">${T("flash.do")}</button><button type="button" id="flash-do-run">${T("flash.doRun")}</button><button type="button" id="d-fopt" class="link"${tip("desk.fopt.title")}></button>
    <span id="flash-progress" class="hidden"><span class="prog"><i id="flash-progress-bar"></i></span><span id="flash-progress-label"></span></span><span id="flash-status" class="st"></span></div>
  <div class="fl-r"><span class="lb">${T("desk.modem")}</span>${dd("modem-proto-dd")}<button type="button" id="modem-send"${tip("desk.modem.title")}>${T("desk.modem.send")}</button><button type="button" id="modem-stop" class="rec hidden">${T("flash.modemStop")}</button><span id="modem-status" class="st"></span></div>
</section>`;

const main = () => `
<div id="pages">
  <section id="page-protocol" class="page ops hidden"></section>
  ${flash()}
  <div class="tips at-top"></div>
  <section id="page-plot" class="page hidden">
    <div id="plot-main"><div id="plot-stage" tabindex="-1">
      <div id="plot-bars" class="hidden"></div><div id="plot-holder"></div>
      <div id="plot-empty"><div class="msg"></div><code class="raw"></code></div>
      <button type="button" id="plot-live" class="prim hidden"><span></span></button><span id="plot-cursor"></span>
    </div></div>
    <div id="plot-measure" class="hidden"></div>
  </section>
  <section id="page-stats" class="page hidden"><table id="ch-metrics"><thead><tr></tr></thead><tbody></tbody></table></section>
  <div class="d-strip hidden"><div class="grip"${tip("desk.grip")}></div></div>
  <section id="page-logview" class="page">
    <div id="log-view-wrap">
      <div id="log-view" tabindex="0" data-empty="${T("desk.logEmpty")}"></div><div id="find-marks" class="hidden"></div>
      <div class="hids"><button type="button" id="d-hid-box"${tip("desk.hid.box.title")}></button><button type="button" id="d-hid-rule"${tip("desk.hid.rule.title")}></button></div>
      <div class="corner"><button type="button" id="d-back"></button><span class="picked"><button type="button" id="d-pick-copy">${T("ctx.copy")}</button><button type="button" id="d-pick-cancel">${T("common.cancel")}</button></span></div>
    </div>
  </section>
  <section id="page-terminal" class="page hidden"></section>
  <div class="tips at-bottom"></div>
</div>`;

const right = () => `
<div class="vbar r"${tip("desk.resize")}></div>
<aside class="d-right">
  ${sec("chan", "desk.sec.chan", `<div class="ch-th"${tip("desk.chan.scope")}><span>${T("plot.min")}</span><span>${T("plot.max")}</span><span>${T("plot.mean")}</span><span>${T("desk.pp")}</span></div><div id="plot-chbar"></div>`, { tools: `<button type="button" id="d-gain0" class="link"${tip("desk.gain0.title")}>${T("desk.gain0")}</button><button type="button" id="d-table"${tip("desk.table.title")}>${T("desk.table")}</button>` })}
  ${sec("mbtx", "desk.sec.mbtx", `<textarea id="proto-tx" class="buf" readonly></textarea>`, { tools: ib("proto-tx-clear", "trash", "common.clear", "flat") })}
  ${sec("mbrx", "desk.sec.mbrx", `<textarea id="proto-rx" class="buf" readonly></textarea>`, { tools: ib("proto-rx-clear", "trash", "common.clear", "flat") })}
  ${sec("fopt", "desk.sec.fopt", row("flash.format", dd("flash-format-dd")) + row("desk.base", input("flash-bin-base", ph("desk.base.ph"), "flash.binBase.placeholder"), { cls: "f-base" }) +
    `<div class="col">${check("flash-verify", "desk.verify", { on: true })}${check("flash-reset", "desk.reset", { on: true })}${check("flash-chip-erase", "flash.chipErase", { cls: "hot", title: "flash.chipErase.title" })}</div>`)}
  ${sec("ms", "log.multistr", `<div class="ms-th"><span></span><span>${T("desk.ms.content")}</span><span></span><span class="r">${T("desk.ms.delay")}</span></div><div id="ms-rows" data-empty="${T("desk.ms.empty")}"></div><span id="ms-status" class="hidden"></span>`,
    { tools: toggle("ms-loop", "desk.ms.loop", { cls: "rec", title: "desk.ms.loop.title" }) + ib("ms-add", "add", "desk.addRow", "flat") + ib("ms-clear", "trash", "desk.ms.clear", "flat") })}
  ${sec("pdisp", "desk.sec.pdisp", row("plot.layout", dd("plot-layout-dd")) + row("desk.view", dd("plot-view-dd")) + row("desk.yaxis", dd("plot-yrange-dd")) +
    row("desk.range", num("plot-ymin", `value="-100"`, "plot.ymin.title") + unit("desk.to") + num("plot-ymax", `value="100"`, "plot.ymax.title"), { id: "plot-ycustom-ctl", cls: "hidden" }))}
  ${sec("parse", "desk.sec.parse", [
    row("plot.format", dd("plot-fmt-dd")),
    row("plot.delimiter", dd("plot-delimiter-dd"), { id: "plot-ascii-ctl", title: "plot.delimiter.title" }),
    row("plot.prefix", input("plot-prefix", ph("desk.prefix.ph")), { id: "plot-prefix-ctl", title: "plot.prefix.title" }),
    row("plot.channels", num("plot-channels", `min="1" max="32" value="1"`), { id: "plot-channels-ctl" }),
    `<div id="plot-bin-ctl">${row("plot.dtype", dd("plot-dtype-dd") + dd("plot-endian-dd"))}<div class="row end"><button type="button" id="plot-skip"${tip("plot.skip.title")}>${T("plot.skip")}</button></div></div>`,
    `<div id="plot-custom-ctl">${row("desk.header", input("plot-frame-header", `value="AA BB"`, "plot.frameHeader.title"))}${row("plot.frameLen", dd("plot-framelen-dd"))}${row("plot.fixed", num("plot-frame-size", `min="1" max="65535" value="2"`) + unit("desk.bytes"), { id: "plot-framelen-fixed", title: "plot.fixed.title" })}${row("", check("plot-checksum", "desk.checksum", { title: "plot.checksum.title" }))}</div>`,
    row("desk.bad", `<span id="plot-bad" class="hidden"></span><span id="d-nobad">0</span>`),
    `<div id="plot-preview"></div>`,
  ].join(""), { bodyId: "plot-settings" })}
  ${sec("xaxis", "desk.sec.xaxis", [
    row("desk.got", `<span id="plot-info"><span class="n"></span><button type="button" class="rate link hidden"${tip("plot.rate.title")}></button></span>`),
    `<div id="plot-xstream-ctl">${row("plot.fs", num("plot-fs", `min="0" step="any"`) + `<span class="u">Hz</span>`, { title: "plot.fs.title" })}${row("desk.buffer", num("plot-buffer", `min="100" max="1000000" step="1000" value="100000"`) + unit("desk.points"), { title: "plot.buffer.title" })}</div>`,
    `<div id="plot-xpack-ctl">${row("desk.xstart", num("plot-xstart", `step="any" value="0"`), { title: "plot.xstart.title" })}${row("plot.xstep", input("plot-xstep", `value="1"`), { title: "plot.xstep.title" })}${row("plot.xunit", input("plot-xunit", `placeholder="Hz"`))}</div>`,
  ].join(""))}
  ${sec("exp", "desk.sec.exp", row("desk.exp.scope", `<select id="d-exp-ch"></select>`) + row("desk.exp.style", `<select id="set-chart-style">${options([["theme", "chartstyle.theme"], ["paper", "chartstyle.paper"]])}</select>`) +
    `<div class="row end"><button type="button" id="d-png">${T("desk.exp.png")}</button><button type="button" id="d-csv"${tip("desk.exp.csv.title")}>CSV</button><button type="button" id="d-csv-view">${T("desk.exp.csvView")}</button></div>`)}
  ${sec("num", "desk.sec.num", row("plot.format", `<select id="set-num-fmt-mode">${options([["auto", "desk.num.auto"], ["decimal", "desk.num.decimal"], ["significant", "desk.num.sig"], ["sci", "desk.num.sci"]])}</select>`) +
    `<div class="row" id="set-num-fmt-digits-field"><span class="lb" id="set-num-fmt-digits-label"></span>${num("set-num-fmt-digits", `min="0" max="10" step="1" value="4"`)}</div><div class="note" id="set-num-fmt-preview"></div>`)}
  ${sec("disp", "desk.sec.disp", row("log.timestamp", dd("ts-mode-dd")) + row("log.encoding", dd("encoding-dd"), { title: "desk.encoding.title" }) + row("desk.split", dd("split-mode-dd") + `<span id="d-hexsplit" class="note hidden">${T("desk.hexSplit")}</span>`) +
    row("desk.idle", num("idle-timeout", `min="1" max="60000" value="10"`) + unit("desk.idle.unit"), { id: "idle-timeout-ctl" }))}
  ${sec("flt", "desk.sec.flt", `<div id="flt-rows" data-empty="${T("desk.flt.empty")}"></div>`, { tools: ib("flt-add", "add", "desk.addRow", "flat") + ib("flt-clear", "trash", "desk.flt.clear", "flat") })}
  ${sec("color", "desk.sec.color", `<div class="row lft">${check("color-master", "desk.color.on", { on: true, title: "desk.color.on.title" })}${check("color-yield", "desk.color.yield", { on: true, title: "desk.color.yield.title" })}</div><div id="color-rows" data-empty="${T("desk.color.empty")}"></div>`,
    { tools: ib("color-add", "add", "desk.addRow", "flat") + ib("color-clear", "trash", "desk.color.clear", "flat") })}
  ${sec("save", "desk.sec.save", row("desk.capFmt", `<select id="set-capture-log-fmt"${tip("desk.capFmt.title")}>${options([["absolute", "captureLogFmt.absolute"], ["relative", "captureLogFmt.relative"], ["delta", "captureLogFmt.delta"], ["follow", "desk.capFmt.follow"]])}</select>`) +
    `<div class="row end"><button type="button" id="d-term-all">${T("ctx.selectAll")}</button><button type="button" id="save-history-btn"${tip("desk.saveNow.title")}>${T("desk.saveNow")}</button></div>`)}
  ${sec("help", "desk.sec.help", `<div id="plot-help"></div>`)}
</aside>`;

const send = () => `
<div id="send-panel"><div class="send-r">
  <div class="who"><i class="dot off"></i><b></b><span></span></div>
  ${dd("send-mode-dd")}
  <div class="in-w"><textarea id="send-input" rows="1" spellcheck="false"></textarea><button type="button" id="d-swap" class="link hidden">${T("desk.swap")}</button>${ib("d-hist", "chevron-up", "desk.hist", "flat")}</div>
  <div class="opt2">${dd("send-newline-dd")}</div>
  <div class="timer">${check("timer-send", "log.timer", { cls: "hot", title: "desk.timer.title" })}${num("timer-ms", `min="10" max="86400000" value="1000"`, "log.timer.ms")}<span class="u">ms</span></div>
  <div class="opt2">${check("direct-input", "log.direct", { title: "desk.direct.title" })}${check("local-echo", "desk.echo", { title: "desk.echo.title" })}${btn("file-btn", "desk.file", { title: "desk.file.title" })}<input id="file-input" type="file" class="hidden" /></div>
  ${ib("d-send-more", "more", "desk.sendMore")}
  <span class="seg go">${btn("send-btn", "desk.send")}${ib("d-how", "chevron-down", "desk.how", "how")}</span>
  <span id="send-hint" class="sr" role="status"></span>
</div></div>`;

// ── 设置：居中的一排页签，每页一组参数行 ──
const TABS = ["general", "look", "text", "mcp", "about"] as const;
const FONTS: [string, string][] = [['Consolas, "Cascadia Mono", monospace', "Consolas"], ['"Cascadia Mono", Consolas, monospace', "Cascadia Mono"], ['"JetBrains Mono", monospace', "JetBrains Mono"], ['"Microsoft YaHei", sans-serif', "settings.fontYahei"], ["system-ui, sans-serif", "settings.fontSystem"]];
const settings = () => `
<section id="page-settings" class="page win hidden" role="dialog" aria-label="${T("page.settings")}" tabindex="-1">
  <div class="win-t"><b>${T("page.settings")}</b>${ib("d-settings-x", "close", "desk.close", "flat")}</div>
  <div class="tabs seg">${TABS.map((k) => `<button type="button" data-tab="${k}">${T(`desk.tab.${k}`)}</button>`).join("")}</div>
  <div class="set-b" data-tab="general">
    ${row("settings.lang", `<select id="set-lang">${options([["zh", "lang.zh"], ["en", "lang.en"]])}</select>`)}<p class="ind note">${T("settings.langNote")}</p>
    ${row("settings.uiScaleCard", `<select id="set-ui-scale">${[80, 90, 100, 110, 125, 150].map((n) => `<option value="${n}">${n}%</option>`).join("")}</select>`)}
    ${row("settings.windowCard", check("set-remember-window", "desk.remember", { on: true }))}
  </div>
  <div class="set-b" data-tab="look">
    ${row("settings.layoutCard", `<select id="set-layout">${options([["new", "layout.new"], ["old", "layout.old"]])}</select>`)}<p class="ind note">${T("settings.layoutNote")}</p>
    <div class="row"><span class="lb">${T("settings.themeCard")}</span><div id="set-theme" role="group"></div></div>
  </div>
  <div class="set-b" data-tab="text">
    ${row("desk.logFont", `<select id="set-log-family">${FONTS.map(([v, k]) => `<option value='${v}'>${k.startsWith("settings.") ? T(k) : k}</option>`).join("")}</select>`)}
    ${row("settings.logSize", num("set-log-size", `min="9" max="28" step="0.5"`))}
    ${row("settings.logPageRows", num("set-log-page-rows", `min="50" max="5000" step="50"`))}<p class="ind note">${T("settings.logPageRowsNote")}</p>
    ${row("", check("set-log-dir-mark", "settings.logDirMark", { on: true }))}<p class="ind note">${T("desk.dirNote")}</p>
    ${row("settings.termSize", num("set-term-size", `min="8" max="32"`))}
  </div>
  <div class="set-b" data-tab="mcp"><div id="set-mcp-card">
    ${row("", check("set-mcp-enabled", "settings.mcpEnable"))}
    ${row("settings.mcpPort", num("set-mcp-port", `min="1" max="65535" step="1"`))}
    ${row("settings.mcpEndpoint", `<input id="set-mcp-endpoint" type="text" readonly spellcheck="false" /><button type="button" id="set-mcp-copy">${T("settings.mcpCopy")}</button>`)}
    <p class="ind" id="set-mcp-status"></p><p class="ind note">${T("settings.mcpNote")}</p>
  </div></div>
  <div class="set-b" data-tab="about">
    ${row("desk.about.app", `<b>MAXCOM</b><span class="note">${T("settings.aboutNote")}</span>`)}
    ${row("settings.aboutAuthor", `<span>fangxx3863</span>`)}
    ${row("settings.aboutGithub", `<a href="https://github.com/fangxx3863/FXX-MAXCOM" target="_blank" rel="noopener nofollow">FXX-MAXCOM</a>`)}
    <p class="ind note">${T("settings.aboutHint")}</p>
  </div>
  <div class="set-f"><span class="note">${T("desk.setHint")}</span><button type="button" id="set-reset"${tip("settings.reset.title")}>${T("settings.reset")}</button></div>
</section>`;

const tools = () => `
<section id="page-tools" class="page win hidden" role="dialog" aria-label="${T("desk.tools")}" tabindex="-1"></section>`;

export const sessionHtml = () => `${top()}${conn()}${foot()}<main class="d-body">${main()}${right()}${send()}</main>${settings()}${tools()}`;
