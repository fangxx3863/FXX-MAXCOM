import { t } from "../../i18n";
import { toolDiagramVariant } from "../../tools-diagrams";
import {
  attenuator as attn, dbmToMwt, traceImpedance as tImp, type TraceTopo, type TraceDir,
  type TraceInput, dbToLinear, linearToDb, bandwidthFromRiseTime, riseTimeFromBandwidth,
} from "../../tools-math";
import { num, fmt, esc, setEng, math, type ToolController } from "./common";

// ── dBm / 瓦 ──
export function buildDbmWatt(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field"><label>dBm</label><div class="tool-inline"><input id="dbm" class="proto-in" type="number" value="0" /><span class="tool-suffix">dBm</span></div></div>
        <div class="tool-field"><label>${t("tools.dbm.watt")}</label><div class="tool-inline"><input id="dbm-w" class="proto-in" type="number" value="0.001" /><span class="tool-suffix">W</span></div></div>
        <div class="tool-field"><label>${t("tools.dbm.milliwatt")}</label><div class="tool-inline"><input id="dbm-mw" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">mW</span></div></div>
      </div>
      <div class="tool-formula">${math("P_{dBm} = 10 \\log_{10}(P/1mW)")}</div>
    </div>`;
  const dbm = host.querySelector<HTMLInputElement>("#dbm")!;
  const watt = host.querySelector<HTMLInputElement>("#dbm-w")!;
  const mwOut = host.querySelector<HTMLInputElement>("#dbm-mw")!;
  const updateFromDbm = () => {
    const d = num(dbm.value);
    if (d === null) return;
    const mw = dbmToMwt(d);
    watt.value = fmt(mw / 1000, 10);
    mwOut.value = fmt(mw, 10);
  };
  const updateFromWatt = () => {
    const w = num(watt.value);
    if (w === null || w < 0) return;
    const mw = w * 1000;
    dbm.value = fmt(10 * Math.log10(mw), 8);
    mwOut.value = fmt(mw, 10);
  };
  dbm.addEventListener("input", updateFromDbm);
  watt.addEventListener("input", updateFromWatt);
  updateFromDbm();
  return {};
}

// ── 频率/波长 ──
export function buildFrequencyWavelength(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.fw.freq")}</label><div class="tool-inline"><input id="fw-f" class="proto-in" type="number" value="100" /><select id="fw-fu" class="tool-sel proto-in"><option value="1">Hz</option><option value="1e3" selected>kHz</option><option value="1e6">MHz</option><option value="1e9">GHz</option></select></div></div>
        <div class="tool-field"><label>${t("tools.fw.wavelength")}</label><div class="tool-inline"><input id="fw-w" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">m</span></div></div>
      </div>
      <div class="tool-formula">${math("\\lambda = c/f")}</div>
    </div>`;
  const update = () => {
    const f = num((host.querySelector("#fw-f") as HTMLInputElement).value);
    const fu = Number((host.querySelector("#fw-fu") as HTMLSelectElement).value);
    if (f === null || f * fu <= 0) {
      (host.querySelector("#fw-w") as HTMLInputElement).value = "";
      return;
    }
    setEng(host.querySelector<HTMLInputElement>("#fw-w")!, "m")(299792458 / (f * fu));
  };
  host.querySelectorAll("input,select").forEach((el) => el.addEventListener("input", update));
  host.querySelectorAll("select").forEach((el) => el.addEventListener("change", update));
  update();
  return {};
}

// ── 走线阻抗（7 种结构）──
export function buildTraceImpedance(host: HTMLElement): ToolController {
  const ROW_VIS: Record<TraceTopo, string[]> = {
    m: ["t", "h"],
    "m-embedded": ["t", "h", "hp"],
    "m-edge": ["t", "h", "s"],
    s: ["t", "h"],
    "s-asym": ["t", "ha", "hb"],
    "s-broadside": ["t", "hp", "ht"],
    "s-edge": ["t", "h", "s"],
  };
  const DIRS: Record<TraceTopo, TraceDir[]> = {
    m: ["im", "w"], "m-embedded": ["im"], "m-edge": ["im", "w"],
    s: ["im"], "s-asym": ["im"], "s-broadside": ["im"], "s-edge": ["im"],
  };
  const FORMULA: Record<TraceTopo, string> = {
    m: "Z_0 = \\frac{87}{\\sqrt{\\varepsilon_r+1.41}}\\ln(\\frac{5.98h}{0.8w+t})",
    "m-embedded": "\\varepsilon_{eff}=\\varepsilon_r(1-e^{-1.55h/h_p}), Z_0=\\frac{60}{\\sqrt{\\varepsilon_{eff}}}\\ln(\\frac{5.98h_p}{0.8w+t})",
    "m-edge": "Z_0=\\frac{87}{\\sqrt{\\varepsilon_r+1.41}}\\ln(\\frac{5.98h}{0.8w+t}), Z_d=2Z_0(1-\\frac{0.48}{e^{0.96s/h}})",
    s: "Z_0 = \\frac{60}{\\sqrt{\\varepsilon_r}}\\ln(\\frac{1.9(2h+t)}{0.8w+t})",
    "s-asym": "Z_0 = \\frac{80}{\\sqrt{\\varepsilon_r}}\\ln(\\frac{1.9(2h+t)}{0.8w+t})(1-\\frac{h}{4h_1})",
    "s-broadside": "Z_0=\\frac{80}{\\sqrt{\\varepsilon_r}}\\ln(\\frac{1.9(2h_p+t)}{0.8w+t})(1-\\frac{h_p}{4(h_p+h_t+t)})",
    "s-edge": "Z_0=\\frac{60}{\\sqrt{\\varepsilon_r}}\\ln(\\frac{1.9(2h+t)}{0.8w+t}), Z_d=2Z_0(1-\\frac{0.347}{e^{2.9s/(2h+t)}})",
  };
  const LEN_U = '<option value="39.3" selected>mm</option><option value="1">mil</option><option value="393">cm</option><option value="0.0393">µm</option><option value="1000">inch</option>';
  const THICK_U = '<option value="39.3" selected>mm</option><option value="1">mil</option><option value="1.379">oz</option><option value="0.0393">µm</option><option value="1000">inch</option>';
  const typeOpts = (["m", "m-embedded", "m-edge", "s", "s-asym", "s-broadside", "s-edge"] as TraceTopo[]).map((v) => `<option value="${v}">${t(`tools.ti.topos.${v}`)}</option>`).join("");

  host.innerHTML = `
    <div class="tool-panel">
      <div class="tools-diagram" id="ti-diagram"><img class="tool-diagram" alt="${esc(t("tools.ti.diagramAlt"))}" /></div>
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.ti.type")}</label><select id="ti-type" class="proto-in">${typeOpts}</select></div>
        <div class="tool-field" id="ti-dir-field" style="display:none"><label>${t("tools.ti.dir")}</label><select id="ti-dir" class="proto-in"><option value="im">${t("tools.ti.dirIm")}</option><option value="w">${t("tools.ti.dirW")}</option></select></div>
      </div>
      <div class="tool-grid" id="ti-fields">
        <div class="tool-field" id="ti-row-input"><label id="ti-input-label">${t("tools.ti.w")}</label><div class="tool-inline"><input id="ti-input" class="proto-in" type="number" value="0.25" /><select id="ti-input-u" class="tool-sel proto-in">${LEN_U}</select><span id="ti-input-sfx" class="tool-suffix" style="display:none">Ω</span></div></div>
        <div class="tool-field" id="ti-row-t"><label>${t("tools.ti.t")}</label><div class="tool-inline"><input id="ti-t" class="proto-in" type="number" value="0.035" /><select id="ti-t-u" class="tool-sel proto-in">${THICK_U}</select></div></div>
        <div class="tool-field" id="ti-row-h"><label>${t("tools.ti.h")}</label><div class="tool-inline"><input id="ti-h" class="proto-in" type="number" value="0.2" /><select id="ti-h-u" class="tool-sel proto-in">${LEN_U}</select></div></div>
        <div class="tool-field" id="ti-row-s" style="display:none"><label>${t("tools.ti.s")}</label><div class="tool-inline"><input id="ti-s" class="proto-in" type="number" value="0.25" /><select id="ti-s-u" class="tool-sel proto-in">${LEN_U}</select></div></div>
        <div class="tool-field" id="ti-row-hp" style="display:none"><label>${t("tools.ti.hp")}</label><div class="tool-inline"><input id="ti-hp" class="proto-in" type="number" value="0.15" /><select id="ti-hp-u" class="tool-sel proto-in">${LEN_U}</select></div></div>
        <div class="tool-field" id="ti-row-ht" style="display:none"><label>${t("tools.ti.ht")}</label><div class="tool-inline"><input id="ti-ht" class="proto-in" type="number" value="0.15" /><select id="ti-ht-u" class="tool-sel proto-in">${LEN_U}</select></div></div>
        <div class="tool-field" id="ti-row-ha" style="display:none"><label>${t("tools.ti.ha")}</label><div class="tool-inline"><input id="ti-ha" class="proto-in" type="number" value="0.2" /><select id="ti-ha-u" class="tool-sel proto-in">${LEN_U}</select></div></div>
        <div class="tool-field" id="ti-row-hb" style="display:none"><label>${t("tools.ti.hb")}</label><div class="tool-inline"><input id="ti-hb" class="proto-in" type="number" value="0.4" /><select id="ti-hb-u" class="tool-sel proto-in">${LEN_U}</select></div></div>
        <div class="tool-field"><label>${t("tools.ti.er")}</label><div class="tool-inline"><input id="ti-er" class="proto-in" type="number" step="0.1" value="4.5" /></div></div>
        <div class="tool-field" id="ti-row-out"><label id="ti-out-label">${t("tools.ti.z")}</label><div class="tool-inline"><input id="ti-out" class="tool-output proto-in" readonly placeholder="—" /><span id="ti-out-sfx" class="tool-suffix">Ω</span></div></div>
        <div class="tool-field" id="ti-row-out2" style="display:none"><label>${t("tools.ti.wMil")}</label><div class="tool-inline"><input id="ti-out2" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">mil</span></div></div>
      </div>
      <div class="tool-formula" id="ti-formula"></div>
    </div>`;
  const typeEl = host.querySelector<HTMLSelectElement>("#ti-type")!;
  const dirEl = host.querySelector<HTMLSelectElement>("#ti-dir")!;
  const dirField = host.querySelector<HTMLElement>("#ti-dir-field")!;
  const inputEl = host.querySelector<HTMLInputElement>("#ti-input")!;
  const inputU = host.querySelector<HTMLSelectElement>("#ti-input-u")!;
  const inputSfx = host.querySelector<HTMLElement>("#ti-input-sfx")!;
  const inputLabel = host.querySelector<HTMLElement>("#ti-input-label")!;
  const outEl = host.querySelector<HTMLInputElement>("#ti-out")!;
  const outSfx = host.querySelector<HTMLElement>("#ti-out-sfx")!;
  const outLabel = host.querySelector<HTMLElement>("#ti-out-label")!;
  const out2Row = host.querySelector<HTMLElement>("#ti-row-out2")!;
  const out2El = host.querySelector<HTMLInputElement>("#ti-out2")!;
  const formulaEl = host.querySelector<HTMLElement>("#ti-formula")!;
  const diagram = host.querySelector<HTMLElement>("#ti-diagram")!;
  const diagImg = diagram.querySelector<HTMLImageElement>("img")!;

  const unitVal = (sel: HTMLSelectElement) => Number(sel.value);
  const compute = () => {
    const topo = typeEl.value as TraceTopo;
    const dir = dirEl.value as TraceDir;
    const er = num(host.querySelector<HTMLInputElement>("#ti-er")!.value);
    const input: TraceInput = { er: er ?? 0 };
    let bad = er === null;
    for (const k of ROW_VIS[topo]) {
      const el = host.querySelector<HTMLInputElement>("#ti-" + k);
      if (!el) continue;
      const v = num(el.value);
      if (v === null) { bad = true; continue; }
      const u = unitVal(host.querySelector<HTMLSelectElement>("#ti-" + k + "-u")!);
      (input as unknown as Record<string, unknown>)[k] = v * u;
    }
    const p = num(inputEl.value);
    if (p === null) bad = true;
    if (dir === "im") (input as unknown as Record<string, unknown>).w = p !== null ? p * unitVal(inputU) : NaN;
    else (input as unknown as Record<string, unknown>).z = p;
    formulaEl.innerHTML = math(FORMULA[topo]);
    if (bad) { outEl.value = ""; outEl.title = ""; out2El.value = ""; return; }
    const res = tImp(topo, dir, input);
    if (dir === "im") {
      out2Row.style.display = "none";
      outEl.value = res.z !== undefined ? fmt(res.z) : "";
    } else {
      // 线宽：同时用 mm 与 mil 两个输出框展示（res.w 为 mil 基单位）
      out2Row.style.display = "";
      outEl.value = res.w !== undefined ? fmt(res.w * 0.0254) : "";
      out2El.value = res.w !== undefined ? fmt(res.w) : "";
    }
    outEl.title = out2El.title = res.warn ? t(`tools.trace.warn.${res.warn}`) : "";
  };
  const render = () => {
    const topo = typeEl.value as TraceTopo;
    const dir = dirEl.value as TraceDir;
    for (const k of ["t", "h", "s", "hp", "ht", "ha", "hb"]) {
      (host.querySelector("#ti-row-" + k) as HTMLElement | null)!.style.display = ROW_VIS[topo].includes(k) ? "" : "none";
    }
    dirField.style.display = DIRS[topo].length > 1 ? "" : "none";
    if (!DIRS[topo].includes(dir)) dirEl.value = "im";
    const im = dirEl.value === "im";
    inputEl.value = im ? "0.25" : "50";
    inputLabel.textContent = im ? t("tools.ti.w") : t("tools.ti.z");
    inputU.style.display = im ? "" : "none";
    inputSfx.style.display = im ? "none" : "";
    outLabel.textContent = im ? t("tools.ti.z") : t("tools.ti.w");
    outSfx.textContent = im ? "Ω" : "mm"; // 线宽：主输出框固定显示 mm
    out2Row.style.display = im ? "none" : "";
    const src = toolDiagramVariant("trace-impedance", topo);
    if (src) { diagImg.src = src; diagram.style.display = ""; } else { diagram.style.display = "none"; }
    compute();
  };
  host.querySelectorAll("#ti-type, #ti-dir").forEach((el) => el.addEventListener("change", render));
  host.querySelectorAll("#ti-fields input, #ti-fields select").forEach((el) => {
    el.addEventListener("input", compute);
    el.addEventListener("change", compute);
  });
  render();
  return {};
}

// ── PCB 走线宽度（IPC-2221 近似）──
export function buildPcbTraceWidth(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.pcb.current")}</label><div class="tool-inline"><input id="pcb-i" class="proto-in" type="number" min="0" value="1" /><span class="tool-suffix">A</span></div></div>
        <div class="tool-field"><label>${t("tools.pcb.deltaT")}</label><div class="tool-inline"><input id="pcb-dt" class="proto-in" type="number" min="0" value="10" /><span class="tool-suffix">°C</span></div></div>
        <div class="tool-field"><label>${t("tools.pcb.layer")}</label><select id="pcb-layer" class="proto-in"><option value="0.048" selected>${t("tools.pcb.outer")}</option><option value="0.024">${t("tools.pcb.inner")}</option></select></div>
        <div class="tool-field"><label>${t("tools.pcb.copper")}</label><div class="tool-inline"><input id="pcb-th" class="proto-in" type="number" min="0" value="1" /><select id="pcb-thu" class="tool-sel proto-in"><option value="0.035" selected>1 oz (35 µm)</option><option value="0.07">2 oz (70 µm)</option><option value="0.105">3 oz (105 µm)</option></select></div></div>
        <div class="tool-field"><label>${t("tools.pcb.width")}</label><div class="tool-inline"><input id="pcb-w" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">mm</span></div></div>
        <div class="tool-field"><label>${t("tools.pcb.widthMil")}</label><div class="tool-inline"><input id="pcb-wmil" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">mil</span></div></div>
      </div>
      <div class="tool-formula">${math("A = \\left(\\dfrac{I}{k\\Delta T^{0.44}}\\right)^{1/0.725},\\quad W = \\dfrac{A}{T},\\quad k=0.048")}</div>
    </div>`;
  const update = () => {
    const i = num((host.querySelector("#pcb-i") as HTMLInputElement).value);
    const dt = num((host.querySelector("#pcb-dt") as HTMLInputElement).value);
    const th = num((host.querySelector("#pcb-th") as HTMLInputElement).value);
    const thu = Number((host.querySelector("#pcb-thu") as HTMLSelectElement).value);
    const k = Number((host.querySelector("#pcb-layer") as HTMLSelectElement).value);
    if (i === null || dt === null || th === null || thu === null || i <= 0 || dt <= 0 || th * thu <= 0) {
      (host.querySelector("#pcb-w") as HTMLInputElement).value = "";
      (host.querySelector("#pcb-wmil") as HTMLInputElement).value = "";
      return;
    }
    // IPC-2221: A[mils²] = (I/(k·ΔT^b))^(1/c); W = A/T. 外层走线 k=0.048, 内层 k=0.024, b=0.44, c=0.725
    // 铜厚 [mm] = 输入的倍数 × 所选 oz 对应厚度(0.035/0.07/0.105 mm)
    const thickMil = th * thu * 39.3701;
    const areaMils2 = (i / (k * dt ** 0.44)) ** (1 / 0.725);
    const widthMil = areaMils2 / thickMil;
    const widthMm = widthMil * 0.0254;
    setEng(host.querySelector<HTMLInputElement>("#pcb-w")!, "mm")(widthMm);
    setEng(host.querySelector<HTMLInputElement>("#pcb-wmil")!, "mil")(widthMil);
  };
  host.querySelectorAll("input,select").forEach((el) => el.addEventListener("input", update));
  host.querySelectorAll("select").forEach((el) => el.addEventListener("change", update));
  update();
  return {};
}

// ── 衰减器 ──
export function buildAttenuator(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-tabs">
        <button class="tool-tab active" data-type="pi">${t("tools.attenuator.pi")}</button>
        <button class="tool-tab" data-type="bridgeT">${t("tools.attenuator.bridgeT")}</button>
        <button class="tool-tab" data-type="reflective">${t("tools.attenuator.reflective")}</button>
        <button class="tool-tab" data-type="T">${t("tools.attenuator.T")}</button>
      </div>
      <div class="tools-diagram" id="att-diagram"><img class="tool-diagram" alt="${esc(t("tools.attenuator.diagramAlt"))}" /></div>
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.attenuator.atten")}</label><div class="tool-inline"><input id="att-db" class="proto-in" type="number" value="20" /></div></div>
        <div class="tool-field"><label>${t("tools.attenuator.impedance")}</label><div class="tool-inline"><input id="att-z" class="proto-in" type="number" value="50" /><span class="tool-suffix">Ω</span></div></div>
        <div class="tool-field"><label>R₁</label><div class="tool-inline"><input id="att-r1" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">Ω</span></div></div>
        <div class="tool-field"><label>R₂</label><div class="tool-inline"><input id="att-r2" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">Ω</span></div></div>
      </div>
      <div class="tool-formula" id="att-formula"></div>
    </div>`;
  const tabs = host.querySelectorAll<HTMLButtonElement>(".tool-tab");
  const img = host.querySelector<HTMLImageElement>("#att-diagram img")!;
  const db = host.querySelector<HTMLInputElement>("#att-db")!;
  const z = host.querySelector<HTMLInputElement>("#att-z")!;
  const r1 = host.querySelector<HTMLInputElement>("#att-r1")!;
  const r2 = host.querySelector<HTMLInputElement>("#att-r2")!;
  const formula = host.querySelector<HTMLElement>("#att-formula")!;
  const type = () => host.querySelector<HTMLButtonElement>(".tool-tab.active")!.dataset.type!;
  const setDiagram = () => { img.src = toolDiagramVariant("attenuator", type()); };
  const updated = () => {
    setDiagram();
    const dbv = num(db.value);
    const zv = num(z.value);
    if (dbv === null || zv === null || dbv < 0) {
      r1.value = "";
      r2.value = "";
      formula.textContent = "";
      return;
    }
    const res = attn(type() as "pi" | "bridgeT" | "reflective" | "T", dbv, zv);
    if (type() === "reflective") {
      r1.value = `${fmt(res.rHi!)} / ${fmt(res.rLo!)}`;
      r2.value = "";
      formula.innerHTML = math("R_{hi}=Z_0\\dfrac{K+1}{K-1},\\quad R_{lo}=Z_0\\dfrac{K-1}{K+1},\\quad K=10^{A_{dB}/20}");
    } else {
      setEng(r1, "Ω")(res.r1);
      setEng(r2, "Ω")(res.r2 === null ? NaN : res.r2);
      const f = type() === "pi"
        ? math("R_1 = Z_0 \\dfrac{K+1}{K-1},\\quad R_2 = \\dfrac{Z_0}{2}\\dfrac{K^2-1}{K},\\quad K=10^{A_{dB}/20}")
        : type() === "bridgeT"
          ? math("R_1 = Z_0(K-1),\\quad R_2 = \\dfrac{Z_0}{K-1}")
          : math("R_1=Z_0\\dfrac{K-1}{K+1},\\quad R_2=2Z_0\\dfrac{K}{K^2-1}");
      formula.innerHTML = f;
    }
  };
  tabs.forEach((b) => b.addEventListener("click", () => {
    tabs.forEach((x) => x.classList.toggle("active", x === b));
    updated();
  }));
  db.addEventListener("input", updated);
  z.addEventListener("input", updated);
  updated();
  return {};
}

// ── dB ↔ 线性（电压/功率）──
export function buildDbLinear(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.dbl.qty")}</label><select id="dbl-qty" class="tool-sel proto-in"><option value="v">${t("tools.dbl.voltage")}</option><option value="p">${t("tools.dbl.power")}</option></select></div>
        <div class="tool-field"><label>${t("tools.dbl.dir")}</label><select id="dbl-dir" class="tool-sel proto-in"><option value="db2lin">${t("tools.dbl.db2lin")}</option><option value="lin2db">${t("tools.dbl.lin2db")}</option></select></div>
        <div class="tool-field"><label>${t("tools.dbl.reference")}</label><div class="tool-inline"><input id="dbl-ref" class="proto-in" type="number" value="1" /><span id="dbl-refu" class="tool-suffix">V</span></div></div>
      </div>
      <div class="tool-grid">
        <div class="tool-field"><label id="dbl-inlabel">${t("tools.dbl.dbVal")}</label><div class="tool-inline"><input id="dbl-in" class="proto-in" type="number" value="0" /><span id="dbl-inu" class="tool-suffix">dB</span></div></div>
        <div class="tool-field"><label id="dbl-outlabel">${t("tools.dbl.linearVal")}</label><div class="tool-inline"><input id="dbl-out" class="tool-output proto-in" readonly placeholder="—" /><span id="dbl-outu" class="tool-suffix"></span></div></div>
      </div>
      <div class="tool-formula" id="dbl-formula"></div>
    </div>`;
  const qtyEl = host.querySelector<HTMLSelectElement>("#dbl-qty")!;
  const dirEl = host.querySelector<HTMLSelectElement>("#dbl-dir")!;
  const refEl = host.querySelector<HTMLInputElement>("#dbl-ref")!;
  const refuEl = host.querySelector<HTMLElement>("#dbl-refu")!;
  const inEl = host.querySelector<HTMLInputElement>("#dbl-in")!;
  const inuEl = host.querySelector<HTMLElement>("#dbl-inu")!;
  const outEl = host.querySelector<HTMLInputElement>("#dbl-out")!;
  const outuEl = host.querySelector<HTMLElement>("#dbl-outu")!;
  const inLabel = host.querySelector<HTMLElement>("#dbl-inlabel")!;
  const outLabel = host.querySelector<HTMLElement>("#dbl-outlabel")!;
  const formulaEl = host.querySelector<HTMLElement>("#dbl-formula")!;
  const compute = () => {
    const power = qtyEl.value === "p";
    const ref = num(refEl.value);
    const inp = num(inEl.value);
    if (ref === null || inp === null || ref <= 0) { outEl.value = ""; return; }
    if (dirEl.value === "db2lin") {
      outEl.value = fmt(ref * dbToLinear(inp, power), 8);
      formulaEl.innerHTML = math(power ? "P = P_{ref} \\cdot 10^{L_P/10}" : "V = V_{ref} \\cdot 10^{L_V/20}");
    } else {
      outEl.value = fmt(linearToDb(inp / ref, power), 8);
      formulaEl.innerHTML = math(power ? "L_P = 10\\log_{10}(P/P_{ref})" : "L_V = 20\\log_{10}(V/V_{ref})");
    }
  };
  const render = () => {
    const power = qtyEl.value === "p";
    refuEl.textContent = power ? "W" : "V";
    if (dirEl.value === "db2lin") {
      inLabel.textContent = t("tools.dbl.dbVal"); inuEl.textContent = "dB";
      outLabel.textContent = power ? t("tools.dbl.powerP") : t("tools.dbl.voltageV"); outuEl.textContent = power ? "W" : "V";
    } else {
      inLabel.textContent = power ? t("tools.dbl.powerP") : t("tools.dbl.voltageV"); inuEl.textContent = power ? "W" : "V";
      outLabel.textContent = t("tools.dbl.dbVal"); outuEl.textContent = "dB";
    }
    compute();
  };
  host.querySelectorAll("#dbl-qty, #dbl-dir").forEach((el) => el.addEventListener("change", render));
  host.querySelectorAll("#dbl-ref, #dbl-in").forEach((el) => el.addEventListener("input", compute));
  render();
  return {};
}

// ── 带宽 ↔ 上升时间（BW ≈ 0.35/tr）──
export function buildBandwidth(host: HTMLElement): ToolController {
  const TIME_U = '<option value="1">s</option><option value="1e-3">ms</option><option value="1e-6">µs</option><option value="1e-9" selected>ns</option><option value="1e-12">ps</option>';
  const FREQ_U = '<option value="1">Hz</option><option value="1e3">kHz</option><option value="1e6">MHz</option><option value="1e9" selected>GHz</option>';
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.bw.dir")}</label><select id="bw-dir" class="tool-sel proto-in"><option value="tr">${t("tools.bw.tr2bw")}</option><option value="bw">${t("tools.bw.bw2tr")}</option></select></div>
      </div>
      <div class="tool-grid">
        <div class="tool-field"><label id="bw-inlabel">${t("tools.bw.tr")}</label><div class="tool-inline"><input id="bw-in" class="proto-in" type="number" value="1" /><select id="bw-inu" class="tool-sel proto-in">${TIME_U}</select></div></div>
        <div class="tool-field"><label id="bw-outlabel">${t("tools.bw.bw")}</label><div class="tool-inline"><input id="bw-out" class="tool-output proto-in" readonly placeholder="—" /><span id="bw-outu" class="tool-suffix">Hz</span></div></div>
      </div>
      <div class="tool-formula" id="bw-formula"></div>
    </div>`;
  const dirEl = host.querySelector<HTMLSelectElement>("#bw-dir")!;
  const inEl = host.querySelector<HTMLInputElement>("#bw-in")!;
  const inuEl = host.querySelector<HTMLSelectElement>("#bw-inu")!;
  const outEl = host.querySelector<HTMLInputElement>("#bw-out")!;
  const outuEl = host.querySelector<HTMLElement>("#bw-outu")!;
  outuEl.style.display = "none"; // 输出自动量级已把单位写进值，隐藏静态后缀避免矛盾
  const inLabel = host.querySelector<HTMLElement>("#bw-inlabel")!;
  const outLabel = host.querySelector<HTMLElement>("#bw-outlabel")!;
  const formulaEl = host.querySelector<HTMLElement>("#bw-formula")!;
  const fmtF = (v: number): string => {
    if (!Number.isFinite(v)) return "—";
    if (v >= 1e9) return `${fmt(v / 1e9)} GHz`;
    if (v >= 1e6) return `${fmt(v / 1e6)} MHz`;
    if (v >= 1e3) return `${fmt(v / 1e3)} kHz`;
    if (v >= 1) return `${fmt(v)} Hz`;
    return `${fmt(v * 1e3)} mHz`;
  };
  const fmtT = (v: number): string => {
    if (!Number.isFinite(v)) return "—";
    if (v >= 1) return `${fmt(v)} s`;
    if (v >= 1e-3) return `${fmt(v * 1e3)} ms`;
    if (v >= 1e-6) return `${fmt(v * 1e6)} µs`;
    if (v >= 1e-9) return `${fmt(v * 1e9)} ns`;
    return `${fmt(v * 1e12)} ps`;
  };
  const compute = () => {
    const v = num(inEl.value);
    const u = Number(inuEl.value);
    if (v === null || v <= 0) { outEl.value = ""; return; }
    if (dirEl.value === "tr") {
      outEl.value = fmtF(bandwidthFromRiseTime(v * u));
      formulaEl.innerHTML = math("BW \\approx 0.35/t_r");
    } else {
      outEl.value = fmtT(riseTimeFromBandwidth(v * u));
      formulaEl.innerHTML = math("t_r = 0.35/BW");
    }
  };
  const render = () => {
    if (dirEl.value === "tr") { inLabel.textContent = t("tools.bw.tr"); outLabel.textContent = t("tools.bw.bw"); inuEl.innerHTML = TIME_U; outuEl.textContent = "Hz"; }
    else { inLabel.textContent = t("tools.bw.bw"); outLabel.textContent = t("tools.bw.tr"); inuEl.innerHTML = FREQ_U; outuEl.textContent = "s"; }
    compute();
  };
  dirEl.addEventListener("change", render);
  inEl.addEventListener("input", compute);
  inuEl.addEventListener("change", compute);
  render();
  return {};
}
