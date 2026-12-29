import { t } from "../../i18n";
import { toolDiagramVariant } from "../../tools-diagrams";
import { mono555, astable555, ohmLaw, rcTau, ledResistor, ledPower, filterFc } from "../../tools-math";
import { num, fmt, esc, fmtEng, setEng, math, type ToolController } from "./common";

// ── 555 定时器（单稳态 / 非稳态）──
export function build555(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-tabs">
        <button class="tool-tab active" data-mode="mono">${t("tools.555.mono")}</button>
        <button class="tool-tab" data-mode="astable">${t("tools.555.astable")}</button>
      </div>
      <div class="tools-diagram" id="t555-diagram"><img class="tool-diagram" alt="${t("tools.555.diagramAlt")}" /></div>
      <div class="tool-grid" id="t555-grid">
        <div class="tool-field"><label>${t("tools.555.r1")}</label><div class="tool-inline"><input id="t555-r1" class="proto-in" type="number" min="0" value="100" /><select id="t555-r1s" class="tool-sel proto-in"><option value="1">Ω</option><option value="1e3">kΩ</option><option value="1e6">MΩ</option></select></div></div>
        <div class="tool-field"><label>${t("tools.555.c1")}</label><div class="tool-inline"><input id="t555-c" class="proto-in" type="number" min="0" value="10" /><select id="t555-cs" class="tool-sel proto-in"><option value="1e-12">pF</option><option value="1e-9">nF</option><option value="1e-6" selected>µF</option><option value="1e-3">mF</option><option value="1">F</option></select></div></div>
        <div class="tool-field" id="t555-out-box"><label>${t("tools.555.outPulse")}</label><div class="tool-inline"><input id="t555-out" class="tool-output proto-in" readonly placeholder="—" /><select id="t555-os" class="tool-sel proto-in"><option value="1e-3" selected>ms</option><option value="1">s</option><option value="60">min</option></select></div><div class="tool-resultline" id="t555-lines" hidden></div></div>
      </div>
      <div class="tool-formula" id="t555-formula"></div>
    </div>`;
  const diagramBox = host.querySelector<HTMLElement>("#t555-diagram")!;
  const img = diagramBox.querySelector<HTMLImageElement>("img")!;
  const r1 = host.querySelector<HTMLInputElement>("#t555-r1")!;
  const r1s = host.querySelector<HTMLSelectElement>("#t555-r1s")!;
  const c = host.querySelector<HTMLInputElement>("#t555-c")!;
  const cs = host.querySelector<HTMLSelectElement>("#t555-cs")!;
  const out = host.querySelector<HTMLInputElement>("#t555-out")!;
  const os = host.querySelector<HTMLSelectElement>("#t555-os")!;
  const formula = host.querySelector<HTMLElement>("#t555-formula")!;
  const grid = host.querySelector<HTMLElement>("#t555-grid")!;
  const outBox = host.querySelector<HTMLElement>("#t555-out-box")!;
  const lines = host.querySelector<HTMLElement>("#t555-lines")!;

  let mode = "mono";
  img.src = toolDiagramVariant("555", mode);
  // 非稳态额外需要 R2：字段按需创建；切回单稳态时整体移除，再来时重新创建。
  // 之前的实现复用一个 r2Field，切回单稳态只删掉它内部的 R2 输入子节点、留下残缺节点，
  // 再次进入非稳态时 `#t555-r2` 已是 null → addEventListener 抛错，页面切不回去。
  let r2Field: HTMLElement | null = null;
  let r2Input: HTMLInputElement | null = null;
  let r2Unit: HTMLSelectElement | null = null;

  const update = () => {
    const r1v = num(r1.value);
    const cv = num(c.value);
    const r1m = Number(r1s.value);
    const cm = Number(cs.value);
    const om = Number(os.value);
    const R1 = r1v === null ? null : r1v * r1m;
    const C = cv === null ? null : cv * cm;
    if (mode === "mono") {
      formula.innerHTML = math("T = 1.1 \\times R_1 \\times C_1");
      if (R1 === null || C === null) { out.value = ""; return; }
      const t = mono555(R1, C);
      // 只写数值，单位由右侧 #t555-os 选择器显示（与 R1/C1 输入字段一致），避免“1.1 ms”+“ms”重复。
      out.value = fmt(t / om);
      return;
    }
    // 非稳态
    const r2v = num(r2Input!.value);
    const r2m = Number(r2Unit!.value);
    const R2 = r2v === null ? null : r2v * r2m;
    if (R1 === null || R2 === null || C === null || R1 <= 0 || R2 <= 0 || C <= 0) {
      out.value = ""; return;
    }
    const a = astable555(R1, R2, C);
    formula.innerHTML = math(
      `t_H = 0.693(R_1{+}R_2)C_1,\\quad t_L = 0.693\\,R_2 C_1,\\quad f=\\dfrac{1.44}{(R_1{+}2R_2)C_1}`,
    );
    // 非稳态是多值结果（频率/高电平/低电平/占空比），塞进单行 input 会被截断；
    // 且时间单位须跟随所选单位，不能写死 ms。改用可换行的 resultline 展示。
    const unit = os.selectedOptions[0].textContent;
    lines.textContent =
      `${t("tools.555.freq")} ${fmtEng(a.freq, "Hz")}\n` +
      `${t("tools.555.tHigh")} ${fmt(a.tHigh / om)} ${unit}\n` +
      `${t("tools.555.tLow")} ${fmt(a.tLow / om)} ${unit}\n` +
      `${t("tools.555.duty")} ${fmt(a.duty * 100, 4)} %`;
  };

  const setMode = (m: string) => {
    mode = m;
    img.src = toolDiagramVariant("555", m);
    if (m === "astable") {
      if (!r2Field) {
        r2Field = document.createElement("div");
        r2Field.className = "tool-field";
        r2Field.innerHTML = `<label>${t("tools.555.r2")}</label><div class="tool-inline"><input id="t555-r2" class="proto-in" type="number" min="0" value="47" /><select id="t555-r2s" class="tool-sel proto-in"><option value="1">Ω</option><option value="1e3" selected>kΩ</option><option value="1e6">MΩ</option></select></div></div>`;
        r2Input = r2Field.querySelector<HTMLInputElement>("#t555-r2")!;
        r2Unit = r2Field.querySelector<HTMLSelectElement>("#t555-r2s")!;
        // 新建的 R2 输入/单位必须绑定事件，否则改 R2 不重算
        r2Input.addEventListener("input", update);
        r2Unit.addEventListener("change", update);
        grid.insertBefore(r2Field, outBox);
      }
      outBox.querySelector("label")!.textContent = t("tools.555.outProps");
      out.style.display = "none"; // 非稳态用多行 resultline 展示，隐藏单值输入框
      os.style.display = "";     // 时间单位选择保留生效（作用于 t_H / t_L）
      lines.hidden = false;
    } else {
      if (r2Field) {
        r2Field.remove();
        r2Field = null;
        r2Input = null;
        r2Unit = null;
      }
      outBox.querySelector("label")!.textContent = t("tools.555.outPulse");
      out.style.display = "";
      os.style.display = "";
      lines.hidden = true;
    }
    update();
  };
  host.querySelectorAll<HTMLButtonElement>(".tool-tab").forEach((b) =>
    b.addEventListener("click", () => {
      host.querySelectorAll(".tool-tab").forEach((x) => x.classList.toggle("active", x === b));
      setMode(b.dataset.mode!);
    }),
  );
  [r1, c].forEach((el) => el.addEventListener("input", update));
  [r1s, cs, os].forEach((el) => el.addEventListener("change", update));
  update();
  return {};
}

// ── 分流器 ──
export function buildCurrentDivider(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-field"><label>${t("tools.cd.currentSource")}</label><div class="tool-inline"><input id="cd-total" class="proto-in" type="number" min="0" value="1" /><select id="cd-totalu" class="tool-sel proto-in"><option value="1" selected>A</option><option value="0.001">mA</option><option value="1e-6">µA</option></select></div></div>
      <div id="cd-rows"></div>
      <div class="tool-actions"><button id="cd-add" class="primary">${t("tools.addResistor")}</button><button id="cd-remove" class="ghost">${t("tools.removeResistor")}</button></div>
      <div class="tool-resultline" id="cd-result"></div>
    </div>`;
  const rows = host.querySelector<HTMLElement>("#cd-rows")!;
  const result = host.querySelector<HTMLElement>("#cd-result")!;
  let n = 2;
  const row = (i: number) => {
    const div = document.createElement("div");
    div.className = "tool-grid";
    div.innerHTML = `
      <div class="tool-field"><label>R${i + 1}</label><div class="tool-inline"><input class="cd-r" type="number" min="0" value="${i === 0 ? 100 : 100}" /><select class="cd-ru tool-sel proto-in"><option value="1">Ω</option><option value="1e3" selected>kΩ</option><option value="1e6">MΩ</option></select></div></div>
      <div class="tool-field"><label>I${i + 1}</label><div class="tool-inline"><input class="cd-out tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">A</span></div></div>`;
    rows.appendChild(div);
  };
  for (let i = 0; i < n; i++) row(i);
  const update = () => {
    const is = num((host.querySelector("#cd-total") as HTMLInputElement).value);
    const iu = Number((host.querySelector("#cd-totalu") as HTMLSelectElement).value);
    const list = [...rows.querySelectorAll<HTMLElement>(".tool-grid")].map((g) => {
      const r = num(g.querySelector<HTMLInputElement>(".cd-r")!.value);
      const u = Number(g.querySelector<HTMLSelectElement>(".cd-ru")!.value);
      return r === null ? null : r * u;
    });
    if (is === null || list.some((x) => x === null || x <= 0)) {
      result.textContent = "—";
      rows.querySelectorAll<HTMLInputElement>(".cd-out").forEach((o) => (o.value = ""));
      return;
    }
    const total = 1 / list.reduce<number>((a, x) => a + 1 / x!, 0);
    rows.querySelectorAll<HTMLInputElement>(".cd-out").forEach((o, idx) => {
      setEng(o, "A")((is * iu * total) / list[idx]!);
    });
    result.textContent = `I_total = ${fmtEng(is * iu, "A")}, R_total = ${fmtEng(total, "Ω")}`;
  };
  rows.addEventListener("input", update);
  rows.addEventListener("change", update);
  const add = () => {
    if (n >= 10) return;
    row(n++);
    update();
  };
  const remove = () => {
    if (n <= 1) return;
    rows.lastElementChild?.remove();
    n--;
    update();
  };
  host.querySelector("#cd-add")!.addEventListener("click", add);
  host.querySelector("#cd-remove")!.addEventListener("click", remove);
  host.querySelector("#cd-total")!.addEventListener("input", update);
  host.querySelector("#cd-totalu")!.addEventListener("change", update);
  update();
  return {};
}

// ── 分压器 ──
export function buildVoltageDivider(host: HTMLElement): ToolController {
  const E24 = [10,11,12,13,15,16,18,20,22,24,27,30,33,36,39,43,47,51,56,62,68,75,82,91];
  const E96 = [100,102,105,107,110,113,115,118,121,124,127,130,133,137,140,143,147,150,154,158,162,165,169,174,178,182,187,191,196,200,205,210,215,221,226,232,237,243,249,255,261,267,274,280,287,294,301,309,316,324,332,340,348,357,365,374,383,392,402,412,422,432,442,453,464,475,487,499,511,523,536,549,562,576,590,604,619,634,649,665,681,698,715,732,750,768,787,806,825,845,866,887,909,931,953,976];
  const stdValues = (series: string) => {
    const mant = series === "e24" ? E24 : E96;
    const out: number[] = [];
    for (let exp = -2; exp <= 6; exp++) {
      const mul = 10 ** exp;
      for (const m of mant) out.push(series === "e24" ? m * mul : (m / 100) * mul);
    }
    return out;
  };
  const fmtRes = (v: number) => fmtEng(v, "Ω");
  const resultRow = (r: { r1: number; r2: number; out: number }) => {
    const tr = document.createElement("tr");
    tr.innerHTML = `
      <td>${fmtRes(r.r1)}</td>
      <td>${fmtRes(r.r2)}</td>
      <td>${fmt(r.out)} V</td>`;
    return tr;
  };
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-tabs">
        <button class="tool-tab active" data-vdtab="calc">${t("tools.calc")}</button>
        <button class="tool-tab" data-vdtab="fit">${t("tools.vd.fit")}</button>
      </div>
      <div data-vdpanel="calc">
        <div class="tool-grid">
          <div class="tool-field"><label>${t("tools.vd.vin")}</label><div class="tool-inline"><input id="vd-vin" class="proto-in" type="number" value="12" /><span class="tool-suffix">V</span></div></div>
          <div class="tool-field"><label>R1</label><div class="tool-inline"><input id="vd-r1" class="proto-in" type="number" min="0" value="1000" /><select id="vd-r1u" class="tool-sel proto-in"><option value="1">Ω</option><option value="1e3" selected>kΩ</option><option value="1e6">MΩ</option></select></div></div>
          <div class="tool-field"><label>R2</label><div class="tool-inline"><input id="vd-r2" class="proto-in" type="number" min="0" value="1000" /><select id="vd-r2u" class="tool-sel proto-in"><option value="1">Ω</option><option value="1e3" selected>kΩ</option><option value="1e6">MΩ</option></select></div></div>
          <div class="tool-field"><label>${t("tools.vd.vout")}</label><div class="tool-inline"><input id="vd-vout" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">V</span></div></div>
        </div>
        <div class="tool-formula">${math("V_{out} = V_{in} \\times \\dfrac{R_2}{R_1+R_2}")}</div>
      </div>
      <div data-vdpanel="fit" class="hidden">
        <div class="tool-grid">
          <div class="tool-field"><label>${t("tools.vd.vin")}</label><div class="tool-inline"><input id="fd-vin" class="proto-in" type="number" value="12" /><span class="tool-suffix">V</span></div></div>
          <div class="tool-field"><label>${t("tools.vd.want")}</label><div class="tool-inline"><input id="fd-vout" class="proto-in" type="number" value="0.6" /><span class="tool-suffix">V</span></div></div>
          <div class="tool-field"><label>${t("tools.vd.series")}</label><select id="fd-series" class="proto-in"><option value="e24" selected>E24</option><option value="e96">E96</option></select></div>
        </div>
        <table class="tools-fit-table">
          <thead><tr><th>${t("tools.vd.r1")}</th><th>${t("tools.vd.r2")}</th><th>${t("tools.vd.vout")}</th></tr></thead>
          <tbody id="fd-rows"></tbody>
        </table>
        <div class="tool-resultline" id="fd-count"></div>
      </div>
    </div>`;
  const tabs = host.querySelectorAll<HTMLButtonElement>(".tool-tab");
  const panels = host.querySelectorAll<HTMLElement>("[data-vdpanel]");
  tabs.forEach((b) => b.addEventListener("click", () => {
    const kind = b.dataset.vdtab!;
    tabs.forEach((x) => x.classList.toggle("active", x.dataset.vdtab === kind));
    panels.forEach((p) => p.classList.toggle("hidden", p.dataset.vdpanel !== kind));
  }));
  const updateCalc = () => {
    const vin = num((host.querySelector("#vd-vin") as HTMLInputElement).value);
    const r1 = num((host.querySelector("#vd-r1") as HTMLInputElement).value);
    const r2 = num((host.querySelector("#vd-r2") as HTMLInputElement).value);
    const r1u = Number((host.querySelector("#vd-r1u") as HTMLSelectElement).value);
    const r2u = Number((host.querySelector("#vd-r2u") as HTMLSelectElement).value);
    const voutEl = host.querySelector<HTMLInputElement>("#vd-vout")!;
    if (vin === null || r1 === null || r2 === null || r1 * r1u + r2 * r2u === 0) {
      voutEl.value = "";
      return;
    }
    const vout = vin * (r2 * r2u) / (r1 * r1u + r2 * r2u);
    setEng(voutEl, "V")(vout);
  };
  const updateFit = () => {
    const vin = num((host.querySelector("#fd-vin") as HTMLInputElement).value);
    const want = num((host.querySelector("#fd-vout") as HTMLInputElement).value);
    const series = (host.querySelector("#fd-series") as HTMLSelectElement).value;
    const tbody = host.querySelector<HTMLTableSectionElement>("#fd-rows")!;
    if (vin === null || want === null || vin <= 0 || want <= 0 || want >= vin) {
      tbody.replaceChildren();
      setTextById(host, "#fd-count", t("tools.vd.fitErr"));
      return;
    }
    const vals = stdValues(series);
    const found: { r1: number; r2: number; out: number; err: number }[] = [];
    for (const r1 of vals) {
      for (const r2 of vals) {
        const out = vin * r2 / (r1 + r2);
        const err = Math.abs(out - want);
        found.push({ r1, r2, out, err });
      }
    }
    found.sort((a, b) => a.err - b.err || a.r1 - b.r1);
    const top = found.slice(0, 10);
    tbody.replaceChildren(...top.map(resultRow));
    setTextById(host, "#fd-count", t("tools.vd.fitCount", { n: top.length }));
  };
  const setTextById = (root: HTMLElement, sel: string, text: string) => {
    const el = root.querySelector<HTMLElement>(sel);
    if (el) el.textContent = text;
  };
  host.querySelectorAll("[data-vdpanel=calc] input,[data-vdpanel=calc] select").forEach((el) => {
    el.addEventListener("input", updateCalc);
    el.addEventListener("change", updateCalc);
  });
  host.querySelectorAll("[data-vdpanel=fit] input,[data-vdpanel=fit] select").forEach((el) => {
    el.addEventListener("input", updateFit);
    el.addEventListener("change", updateFit);
  });
  updateCalc();
  updateFit();
  return {};
}

// ── LED 串联电阻 ──
export function buildLedResistor(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.led.vs")}</label><div class="tool-inline"><input id="led-vs" class="proto-in" type="number" value="5" /><span class="tool-suffix">V</span></div></div>
        <div class="tool-field"><label>${t("tools.led.vf")}</label><div class="tool-inline"><input id="led-vf" class="proto-in" type="number" value="2" /><span class="tool-suffix">V</span></div></div>
        <div class="tool-field"><label>${t("tools.led.if")}</label><div class="tool-inline"><input id="led-if" class="proto-in" type="number" value="20" /><select id="led-ifu" class="tool-sel proto-in"><option value="0.001" selected>mA</option><option value="1">A</option></select></div></div>
        <div class="tool-field"><label>${t("tools.led.r")}</label><div class="tool-inline"><input id="led-r" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">Ω</span></div></div>
        <div class="tool-field"><label>${t("tools.led.watt")}</label><div class="tool-inline"><input id="led-w" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">W</span></div></div>
      </div>
      <div class="tool-formula">${math("R = \\dfrac{V_s - V_f}{I_f}")}</div>
    </div>`;
  const update = () => {
    const vs = num((host.querySelector("#led-vs") as HTMLInputElement).value);
    const vf = num((host.querySelector("#led-vf") as HTMLInputElement).value);
    const ifv = num((host.querySelector("#led-if") as HTMLInputElement).value);
    const ifu = Number((host.querySelector("#led-ifu") as HTMLSelectElement).value);
    if (vs === null || vf === null || ifv === null || vs - vf <= 0 || ifv * ifu <= 0) {
      (host.querySelector("#led-r") as HTMLInputElement).value = "";
      (host.querySelector("#led-w") as HTMLInputElement).value = "";
      return;
    }
    setEng(host.querySelector<HTMLInputElement>("#led-r")!, "Ω")(ledResistor(vs, vf, ifv * ifu));
    setEng(host.querySelector<HTMLInputElement>("#led-w")!, "W")(ledPower(vs, vf, ifv * ifu));
  };
  host.querySelectorAll("input,select").forEach((el) => el.addEventListener("input", update));
  host.querySelectorAll("select").forEach((el) => el.addEventListener("change", update));
  update();
  return {};
}

// ── 欧姆定律 ──
export function buildOhm(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.ohm.v")}</label><div class="tool-inline"><input id="ohm-v" class="proto-in" type="number" value="5" /><span class="tool-suffix">V</span></div></div>
        <div class="tool-field"><label>${t("tools.ohm.i")}</label><div class="tool-inline"><input id="ohm-i" class="proto-in" type="number" value="0.1" /><select id="ohm-iu" class="tool-sel proto-in"><option value="1" selected>A</option><option value="0.001">mA</option><option value="1e-6">µA</option></select></div></div>
        <div class="tool-field"><label>${t("tools.ohm.r")}</label><div class="tool-inline"><input id="ohm-r" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">Ω</span></div></div>
      </div>
      <div class="tool-resultline" id="ohm-line"></div>
      <div class="tool-formula">${math("R = V/I,\\quad P = V \\times I")}</div>
    </div>`;
  const update = () => {
    const v = num((host.querySelector("#ohm-v") as HTMLInputElement).value);
    const i = num((host.querySelector("#ohm-i") as HTMLInputElement).value);
    const iu = Number((host.querySelector("#ohm-iu") as HTMLSelectElement).value);
    const iOut = host.querySelector<HTMLInputElement>("#ohm-r")!;
    const line = host.querySelector<HTMLElement>("#ohm-line")!;
    const setOut = setEng(iOut, "Ω");
    if (v === null || i === null || i * iu === 0) {
      iOut.value = "";
      line.textContent = "";
      return;
    }
    const o = ohmLaw(v, i * iu);
    // 功率 P 是独立结果，不应塞进带 Ω 后缀的电阻输入框（会被截断且单位重复）；
    // 阻值/功率都用工程计数法缩放（500000→500 kΩ、5000→5 kW）
    setOut(o.r);
    line.textContent = t("tools.ohm.power", { p: fmtEng(o.p, "W") });
  };
  host.querySelectorAll("input,select").forEach((el) => el.addEventListener("input", update));
  host.querySelectorAll("select").forEach((el) => el.addEventListener("change", update));
  update();
  return {};
}

// ── 低通/高通滤波器 ──
export function buildFilter(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tools-diagram" id="flt-diagram"><img class="tool-diagram" alt="${esc(t("tools.filter.diagramAlt"))}" /></div>
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.filter.type")}</label><select id="flt-type" class="proto-in"><option value="rc" selected>RC</option><option value="rl">RL</option><option value="lc">LC</option></select></div>
        <div class="tool-field"><label>${t("tools.filter.band")}</label><select id="flt-band" class="proto-in"><option value="lp" selected>${t("tools.filter.lp")}</option><option value="hp">${t("tools.filter.hp")}</option></select></div>
        <div class="tool-field" id="flt-r-field"><label>${t("tools.filter.r")}</label><div class="tool-inline"><input id="flt-r" class="proto-in" type="number" min="0" value="1000" /><select id="flt-ru" class="tool-sel proto-in"><option value="1">Ω</option><option value="1e3" selected>kΩ</option><option value="1e6">MΩ</option></select></div></div>
        <div class="tool-field" id="flt-c-field"><label>${t("tools.filter.c")}</label><div class="tool-inline"><input id="flt-c" class="proto-in" type="number" min="0" value="100" /><select id="flt-cu" class="tool-sel proto-in"><option value="1e-12">pF</option><option value="1e-9">nF</option><option value="1e-6" selected>µF</option></select></div></div>
        <div class="tool-field" id="flt-l-field"><label>${t("tools.filter.l")}</label><div class="tool-inline"><input id="flt-l" class="proto-in" type="number" min="0" value="10" /><select id="flt-lu" class="tool-sel proto-in"><option value="1e-9">nH</option><option value="1e-6" selected>µH</option><option value="1e-3">mH</option><option value="1">H</option></select></div></div>
        <div class="tool-field"><label>${t("tools.filter.fc")}</label><div class="tool-inline"><input id="flt-f" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">Hz</span></div></div>
      </div>
      <div class="tool-formula" id="flt-formula"></div>
    </div>`;
  const type = host.querySelector<HTMLSelectElement>("#flt-type")!;
  const band = host.querySelector<HTMLSelectElement>("#flt-band")!;
  const formula = host.querySelector<HTMLElement>("#flt-formula")!;
  const diagram = host.querySelector<HTMLElement>("#flt-diagram")!;
  const diagImg = diagram.querySelector<HTMLImageElement>("img")!;
  const rField = host.querySelector<HTMLElement>("#flt-r-field")!;
  const cField = host.querySelector<HTMLElement>("#flt-c-field")!;
  const lField = host.querySelector<HTMLElement>("#flt-l-field")!;
  const update = () => {
    const ftype = type.value;
    // 按滤波类型只显示相关元件：RC→R/C、RL→R/L、LC→L（C），隐藏无关的输入框。
    const showR = ftype === "rc" || ftype === "rl";
    const showC = ftype === "rc" || ftype === "lc";
    const showL = ftype === "rl" || ftype === "lc";
    rField.style.display = showR ? "" : "none";
    cField.style.display = showC ? "" : "none";
    lField.style.display = showL ? "" : "none";
    const src = toolDiagramVariant("filter", `${ftype}_${band.value}`);
    if (src) { diagImg.src = src; diagram.style.display = ""; }
    else { diagram.style.display = "none"; }
    const bandLabel = band.value === "hp" ? t("tools.filter.bandHp") : t("tools.filter.bandLp");
    const r = num((host.querySelector("#flt-r") as HTMLInputElement).value);
    const c = num((host.querySelector("#flt-c") as HTMLInputElement).value);
    const l = num((host.querySelector("#flt-l") as HTMLInputElement).value);
    const ru = Number((host.querySelector("#flt-ru") as HTMLSelectElement).value);
    const cu = Number((host.querySelector("#flt-cu") as HTMLSelectElement).value);
    const lu = Number((host.querySelector("#flt-lu") as HTMLSelectElement).value);
    const f = filterFc(ftype as "rc" | "rl" | "lc", r === null ? null : r * ru, c === null ? null : c * cu, l === null ? null : l * lu);
    const bandSpan = `<span class="tool-band">${esc(bandLabel)}</span> `;
    if (ftype === "rc") formula.innerHTML = bandSpan + math("f_c = \\dfrac{1}{2\\pi RC}");
    else if (ftype === "rl") formula.innerHTML = bandSpan + math("f_c = \\dfrac{R}{2\\pi L}");
    else formula.innerHTML = bandSpan + math("f_c = \\dfrac{1}{2\\pi\\sqrt{LC}}");
    setEng(host.querySelector<HTMLInputElement>("#flt-f")!, "Hz")(f === null ? NaN : f);
  };
  host.querySelectorAll("input,select").forEach((el) => el.addEventListener("input", update));
  host.querySelectorAll("select").forEach((el) => el.addEventListener("change", update));
  update();
  return {};
}

// ── 时间常数 ──
export function buildTimeConstant(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.tc.r")}</label><div class="tool-inline"><input id="tc-r" class="proto-in" type="number" min="0" value="1000" /><select id="tc-ru" class="tool-sel proto-in"><option value="1">Ω</option><option value="1e3" selected>kΩ</option><option value="1e6">MΩ</option></select></div></div>
        <div class="tool-field"><label>${t("tools.tc.c")}</label><div class="tool-inline"><input id="tc-c" class="proto-in" type="number" min="0" value="10" /><select id="tc-cu" class="tool-sel proto-in"><option value="1e-12">pF</option><option value="1e-9">nF</option><option value="1e-6" selected>µF</option></select></div></div>
        <div class="tool-field"><label>${t("tools.tc.v")}</label><div class="tool-inline"><input id="tc-v" class="proto-in" type="number" min="0" value="12" /><span class="tool-suffix">V</span></div></div>
        <div class="tool-field"><label>${t("tools.tc.tau")}</label><div class="tool-inline"><input id="tc-out" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">s</span></div></div>
        <div class="tool-field"><label>${t("tools.tc.energy")}</label><div class="tool-inline"><input id="tc-e" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">J</span></div></div>
      </div>
      <div class="tool-formula">${math("\\tau = R \\times C,\\quad E = \\dfrac{1}{2}CV^2")}</div>
    </div>`;
  const update = () => {
    const r = num((host.querySelector("#tc-r") as HTMLInputElement).value);
    const c = num((host.querySelector("#tc-c") as HTMLInputElement).value);
    const v = num((host.querySelector("#tc-v") as HTMLInputElement).value);
    const ru = Number((host.querySelector("#tc-ru") as HTMLSelectElement).value);
    const cu = Number((host.querySelector("#tc-cu") as HTMLSelectElement).value);
    if (r === null || c === null) {
      (host.querySelector("#tc-out") as HTMLInputElement).value = "";
      (host.querySelector("#tc-e") as HTMLInputElement).value = "";
      return;
    }
    setEng(host.querySelector<HTMLInputElement>("#tc-out")!, "s")(rcTau(r * ru, c * cu));
    setEng(host.querySelector<HTMLInputElement>("#tc-e")!, "J")(v === null ? NaN : 0.5 * c * cu * v * v);
  };
  host.querySelectorAll("input,select").forEach((el) => el.addEventListener("input", update));
  host.querySelectorAll("select").forEach((el) => el.addEventListener("change", update));
  update();
  return {};
}

// ── 三相功率 ──
export function buildThreePhase(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tools-diagram" id="tp-diagram"><img class="tool-diagram" alt="${esc(t("tools.tp.diagramAlt"))}" /></div>
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.tp.conn")}</label><select id="tp-conn" class="proto-in"><option value="y" selected>${t("tools.tp.y")}</option><option value="delta">${t("tools.tp.delta")}</option></select></div>
        <div class="tool-field"><label>${t("tools.tp.v")}</label><div class="tool-inline"><input id="tp-v" class="proto-in" type="number" value="380" /><span class="tool-suffix">V</span></div></div>
        <div class="tool-field"><label>${t("tools.tp.i")}</label><div class="tool-inline"><input id="tp-i" class="proto-in" type="number" value="10" /><span class="tool-suffix">A</span></div></div>
        <div class="tool-field"><label>${t("tools.tp.pf")}</label><div class="tool-inline"><input id="tp-pf" class="proto-in" type="number" step="0.01" value="0.8" /></div></div>
        <div class="tool-field"><label>${t("tools.tp.s")}</label><div class="tool-inline"><input id="tp-s" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">VA</span></div></div>
        <div class="tool-field"><label>${t("tools.tp.p")}</label><div class="tool-inline"><input id="tp-p" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">W</span></div></div>
        <div class="tool-field"><label>${t("tools.tp.q")}</label><div class="tool-inline"><input id="tp-q" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">var</span></div></div>
        <div class="tool-field"><label>${t("tools.tp.vph")}</label><div class="tool-inline"><input id="tp-vph" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">V</span></div></div>
        <div class="tool-field"><label>${t("tools.tp.iph")}</label><div class="tool-inline"><input id="tp-iph" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">A</span></div></div>
      </div>
      <div class="tool-formula">${math("S = \\sqrt{3} V I,\\quad P = S \\cos\\varphi,\\quad Q = S \\sin\\varphi")}</div>
    </div>`;
  const update = () => {
    const conn = (host.querySelector("#tp-conn") as HTMLSelectElement).value;
    const diagram = host.querySelector<HTMLElement>("#tp-diagram")!;
    const diagImg = diagram.querySelector<HTMLImageElement>("img")!;
    const src = toolDiagramVariant("three-phase", conn);
    if (src) { diagImg.src = src; diagram.style.display = ""; }
    else { diagram.style.display = "none"; }
    const v = num((host.querySelector("#tp-v") as HTMLInputElement).value);
    const i = num((host.querySelector("#tp-i") as HTMLInputElement).value);
    const pf = num((host.querySelector("#tp-pf") as HTMLInputElement).value);
    if (v === null || i === null || pf === null) {
      (host.querySelector("#tp-s") as HTMLInputElement).value = "";
      (host.querySelector("#tp-p") as HTMLInputElement).value = "";
      (host.querySelector("#tp-q") as HTMLInputElement).value = "";
      (host.querySelector("#tp-vph") as HTMLInputElement).value = "";
      (host.querySelector("#tp-iph") as HTMLInputElement).value = "";
      return;
    }
    const s = Math.sqrt(3) * v * i;
    const p = s * pf;
    const q = s * Math.sqrt(1 - pf * pf);
    const vph = conn === "delta" ? v : v / Math.sqrt(3);
    const iph = conn === "delta" ? i / Math.sqrt(3) : i;
    setEng(host.querySelector<HTMLInputElement>("#tp-s")!, "VA")(s);
    setEng(host.querySelector<HTMLInputElement>("#tp-p")!, "W")(p);
    setEng(host.querySelector<HTMLInputElement>("#tp-q")!, "var")(q);
    setEng(host.querySelector<HTMLInputElement>("#tp-vph")!, "V")(vph);
    setEng(host.querySelector<HTMLInputElement>("#tp-iph")!, "A")(iph);
  };
  host.querySelectorAll("input,select").forEach((el) => el.addEventListener("input", update));
  host.querySelectorAll("select").forEach((el) => el.addEventListener("change", update));
  update();
  return {};
}

// ── 电抗计算器（感抗/容抗 二选一 + 导纳）──
export function buildReactance(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.rx.mode")}</label>
          <select id="rx-mode" class="proto-in"><option value="xl" selected>${t("tools.rx.xl")}</option><option value="xc">${t("tools.rx.xc")}</option></select></div>
        <div class="tool-field"><label>${t("tools.rx.freq")}</label>
          <div class="tool-inline"><input id="rx-f" class="proto-in" type="number" min="0" value="1000" /><select id="rx-fu" class="tool-sel proto-in"><option value="1">Hz</option><option value="1e3" selected>kHz</option><option value="1e6">MHz</option></select></div></div>
        <div class="tool-field" id="rx-l-field"><label>${t("tools.rx.l")}</label>
          <div class="tool-inline"><input id="rx-l" class="proto-in" type="number" min="0" value="10" /><select id="rx-lu" class="tool-sel proto-in"><option value="1e-9">nH</option><option value="1e-6" selected>µH</option><option value="1e-3">mH</option><option value="1">H</option></select></div></div>
        <div class="tool-field" id="rx-c-field" style="display:none"><label>${t("tools.rx.c")}</label>
          <div class="tool-inline"><input id="rx-c" class="proto-in" type="number" min="0" value="10" /><select id="rx-cu" class="tool-sel proto-in"><option value="1e-12">pF</option><option value="1e-9">nF</option><option value="1e-6" selected>µF</option></select></div></div>
        <div class="tool-field"><label id="rx-x-label">${t("tools.rx.xl")}</label>
          <div class="tool-inline"><input id="rx-x" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">Ω</span></div></div>
        <div class="tool-field"><label>${t("tools.rx.y")}</label>
          <div class="tool-inline"><input id="rx-y" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">S</span></div></div>
      </div>
      <div class="tool-formula" id="rx-formula"></div>
    </div>`;
  const mode = host.querySelector<HTMLSelectElement>("#rx-mode")!;
  const lField = host.querySelector<HTMLElement>("#rx-l-field")!;
  const cField = host.querySelector<HTMLElement>("#rx-c-field")!;
  const xLabel = host.querySelector<HTMLElement>("#rx-x-label")!;
  const xEl = host.querySelector<HTMLInputElement>("#rx-x")!;
  const yEl = host.querySelector<HTMLInputElement>("#rx-y")!;
  const formula = host.querySelector<HTMLElement>("#rx-formula")!;
  const fEl = host.querySelector<HTMLInputElement>("#rx-f")!;
  const fuEl = host.querySelector<HTMLSelectElement>("#rx-fu")!;
  const lEl = host.querySelector<HTMLInputElement>("#rx-l")!;
  const luEl = host.querySelector<HTMLSelectElement>("#rx-lu")!;
  const cEl = host.querySelector<HTMLInputElement>("#rx-c")!;
  const cuEl = host.querySelector<HTMLSelectElement>("#rx-cu")!;
  const update = () => {
    const isXl = mode.value === "xl";
    // 按模式只显示对应元件：感抗→L、容抗→C，隐藏无关输入框
    lField.style.display = isXl ? "" : "none";
    cField.style.display = isXl ? "none" : "";
    xLabel.textContent = isXl ? t("tools.rx.xl") : t("tools.rx.xc");
    const f = num(fEl.value);
    const F = f === null ? null : f * Number(fuEl.value);
    let x: number | null = null;
    if (F !== null && F > 0) {
      if (isXl) {
        const l = num(lEl.value);
        if (l !== null) {
          const L = l * Number(luEl.value);
          if (L > 0) x = 2 * Math.PI * F * L;
        }
      } else {
        const c = num(cEl.value);
        if (c !== null) {
          const C = c * Number(cuEl.value);
          if (C > 0) x = 1 / (2 * Math.PI * F * C);
        }
      }
    }
    if (x === null) {
      xEl.value = ""; yEl.value = "";
      formula.innerHTML = isXl ? math("X_L = 2\\pi f L") : math("X_C = \\dfrac{1}{2\\pi f C}");
      return;
    }
    setEng(xEl, "Ω")(x);
    setEng(yEl, "S")(1 / Math.abs(x)); // 导纳 |Y| = 1/|X|
    formula.innerHTML = isXl
      ? math("X_L = 2\\pi f L,\\;\\left| Y \\right| = \\dfrac{1}{X_L}")
      : math("X_C = \\dfrac{1}{2\\pi f C},\\;\\left| Y \\right| = \\dfrac{1}{X_C}");
  };
  host.querySelectorAll("input,select").forEach((el) => el.addEventListener("input", update));
  host.querySelectorAll("select").forEach((el) => el.addEventListener("change", update));
  update();
  return {};
}
