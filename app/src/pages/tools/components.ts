import { t } from "../../i18n";
import {
  batteryLifeHours, capDischarge, seriesRes, parallelRes, seriesCap, parallelCap,
} from "../../tools-math";
import { num, fmt, esc, fmtOhm, fmtCap, fmtEng, setEng, math, type ToolController } from "./common";

// ── 电池续航 ──
export function buildBatteryLife(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.battery.capacity")}</label><div class="tool-inline"><input id="bt-cap" class="proto-in" type="number" min="0" value="1000" /><select id="bt-capu" class="tool-sel proto-in"><option value="1" selected>mAh</option><option value="1000">Ah</option><option value="0.001">µAh</option></select></div></div>
        <div class="tool-field"><label>${t("tools.battery.power")}</label><div class="tool-inline"><input id="bt-cur" class="proto-in" type="number" min="0" value="100" /><select id="bt-curu" class="tool-sel proto-in"><option value="1" selected>mA</option><option value="1000">A</option><option value="0.001">µA</option></select></div></div>
        <div class="tool-field"><label>${t("tools.battery.runTime")}</label><div class="tool-inline"><input id="bt-out" class="tool-output proto-in" readonly placeholder="—" /><select id="bt-outu" class="tool-sel proto-in"><option value="1" selected>${t("tools.battery.hour")}</option><option value="24">${t("tools.battery.day")}</option><option value="8760">${t("tools.battery.year")}</option></select></div></div>
      </div>
      <div class="tool-formula">${math("Battery\\ Life = \\dfrac{Battery\\ Capacity}{Load\\ Current}")}</div>
    </div>`;
  const update = () => {
    const cap = num((host.querySelector("#bt-cap") as HTMLInputElement).value);
    const cur = num((host.querySelector("#bt-cur") as HTMLInputElement).value);
    if (cap === null || cur === null) {
      (host.querySelector("#bt-out") as HTMLInputElement).value = "";
      return;
    }
    const capu = Number((host.querySelector("#bt-capu") as HTMLSelectElement).value);
    const curu = Number((host.querySelector("#bt-curu") as HTMLSelectElement).value);
    const outu = Number((host.querySelector("#bt-outu") as HTMLSelectElement).value); // 每单位小时数：1(时)/24(天)/8760(年)
    const hr = batteryLifeHours(cap * capu, cur * curu);
    // 只写数值，单位由右侧 #bt-outu 选择器显示（与 555 输出一致），避免“12500 小时”+“小时”重复；
    // 单位为“每单位小时数”，故除以它换算成所选单位（原用乘法但 value 是 "1/24" 等字符串 → Number 得 NaN，天/年失效）。
    (host.querySelector("#bt-out") as HTMLInputElement).value = fmt(hr / outu);
  };
  host.querySelectorAll("input,select").forEach((el) => el.addEventListener("input", update));
  host.querySelectorAll("select").forEach((el) => el.addEventListener("change", update));
  update();
  return {};
}

// ── 电容器安全放电 ──
export function buildCapacitorDischarge(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.capd.capacitance")}</label><div class="tool-inline"><input id="capd-c" class="proto-in" type="number" min="0" value="100" /><select id="capd-cu" class="tool-sel proto-in"><option value="1e-12">pF</option><option value="1e-9">nF</option><option value="1e-6" selected>µF</option><option value="1">F</option></select></div></div>
        <div class="tool-field"><label>${t("tools.capd.v0")}</label><div class="tool-inline"><input id="capd-v0" class="proto-in" type="number" min="0" value="100" /><span class="tool-suffix">V</span></div></div>
        <div class="tool-field"><label>${t("tools.capd.vSafe")}</label><div class="tool-inline"><input id="capd-vs" class="proto-in" type="number" min="0" value="1" /><span class="tool-suffix">V</span></div></div>
        <div class="tool-field"><label>${t("tools.capd.resistance")}</label><div class="tool-inline"><input id="capd-r" class="proto-in" type="number" min="0" value="100" /><select id="capd-ru" class="tool-sel proto-in"><option value="1">Ω</option><option value="1e3" selected>kΩ</option><option value="1e6">MΩ</option></select></div></div>
        <div class="tool-field"><label>${t("tools.capd.timeToSafe")}</label><div class="tool-inline"><input id="capd-t" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">s</span></div></div>
        <div class="tool-field"><label>${t("tools.capd.initPower")}</label><div class="tool-inline"><input id="capd-p" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">W</span></div></div>
        <div class="tool-field"><label>${t("tools.capd.tau")}</label><div class="tool-inline"><input id="capd-tau" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">s</span></div></div>
        <div class="tool-field"><label>${t("tools.capd.energy")}</label><div class="tool-inline"><input id="capd-e" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">J</span></div></div>
      </div>
      <div class="tool-formula">${math("t = R C \\ln(V_0 / V_s)")}</div>
    </div>`;
  const update = () => {
    const c = num((host.querySelector("#capd-c") as HTMLInputElement).value);
    const v0 = num((host.querySelector("#capd-v0") as HTMLInputElement).value);
    const vs = num((host.querySelector("#capd-vs") as HTMLInputElement).value);
    const r = num((host.querySelector("#capd-r") as HTMLInputElement).value);
    const cu = Number((host.querySelector("#capd-cu") as HTMLSelectElement).value);
    const ru = Number((host.querySelector("#capd-ru") as HTMLSelectElement).value);
    if (c === null || v0 === null || vs === null || r === null || v0 <= 0 || vs <= 0 || vs >= v0) {
      (host.querySelector("#capd-t") as HTMLInputElement).value = "";
      (host.querySelector("#capd-p") as HTMLInputElement).value = "";
      (host.querySelector("#capd-tau") as HTMLInputElement).value = "";
      (host.querySelector("#capd-e") as HTMLInputElement).value = "";
      return;
    }
    const rr = r * ru;
    const cc = c * cu;
    const d = capDischarge(cc, v0, vs, rr);
    setEng(host.querySelector<HTMLInputElement>("#capd-t")!, "s")(d.time);
    setEng(host.querySelector<HTMLInputElement>("#capd-p")!, "W")(d.power);
    setEng(host.querySelector<HTMLInputElement>("#capd-tau")!, "s")(d.tau);
    setEng(host.querySelector<HTMLInputElement>("#capd-e")!, "J")(d.energy);
  };
  host.querySelectorAll("input,select").forEach((el) => el.addEventListener("input", update));
  host.querySelectorAll("select").forEach((el) => el.addEventListener("change", update));
  update();
  return {};
}

// ── 串/并联电容 ──
export function buildParallelSeriesCapacitor(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-field"><label>${t("tools.pscap.value")}</label><div class="tool-inline"><input id="cap-c1" class="proto-in" type="number" min="0" value="10" /><select class="tool-sel proto-in" id="cap-u"><option value="1e-12">pF</option><option value="1e-9">nF</option><option value="1e-6" selected>µF</option></select></div></div>
      <div id="cap-rows"></div>
      <div class="tool-actions"><button id="cap-add" class="primary">${t("tools.addCapacitor")}</button><button id="cap-remove" class="ghost">${t("tools.removeCapacitor")}</button></div>
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.pscap.par")}</label><div class="tool-inline"><input id="cap-par" class="tool-output proto-in" readonly placeholder="—" /></div></div>
        <div class="tool-field"><label>${t("tools.pscap.ser")}</label><div class="tool-inline"><input id="cap-ser" class="tool-output proto-in" readonly placeholder="—" /></div></div>
      </div>
    </div>`;
  const rows = host.querySelector<HTMLElement>("#cap-rows")!;
  let n = 2;
  const row = () => {
    const div = document.createElement("div");
    div.className = "tool-grid";
    div.innerHTML = `<div class="tool-field"><label>C${n}</label><div class="tool-inline"><input class="cap-v" type="number" min="0" value="10" /><select class="cap-u tool-sel proto-in"><option value="1e-12">pF</option><option value="1e-9">nF</option><option value="1e-6" selected>µF</option></select></div></div>`;
    rows.appendChild(div);
  };
  row();
  const update = () => {
    const values = [host.querySelector<HTMLInputElement>("#cap-c1")!, ...rows.querySelectorAll<HTMLInputElement>(".cap-v")].map((el) => {
      const v = num(el.value);
      const u = Number((el.parentElement!.querySelector<HTMLSelectElement>(".cap-u") ?? el.closest(".tool-panel")!.querySelector<HTMLSelectElement>("#cap-u"))!.value);
      return v === null ? null : v * u;
    });
    const par = parallelCap(values);
    const ser = seriesCap(values);
    (host.querySelector("#cap-par") as HTMLInputElement).value = par === null ? "" : fmtEng(par, "F");
    (host.querySelector("#cap-ser") as HTMLInputElement).value = ser === null ? "" : fmtEng(ser, "F");
  };
  host.querySelector("#cap-add")!.addEventListener("click", () => { row(); update(); });
  host.querySelector("#cap-remove")!.addEventListener("click", () => {
    if (rows.children.length <= 1) return;
    rows.lastElementChild?.remove();
    update();
  });
  const input = host.querySelector<HTMLInputElement>("#cap-c1")!;
  input.addEventListener("input", update);
  rows.addEventListener("input", update);
  rows.addEventListener("change", update);
  update();
  return {};
}

// ── SMD 电阻代码 ──
export function buildSmdResistor(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-tabs">
        <button class="tool-tab active" data-mode="3">${t("tools.smdr.tab3")}</button>
        <button class="tool-tab" data-mode="4">${t("tools.smdr.tab4")}</button>
        <button class="tool-tab" data-mode="96">${t("tools.smdr.tab96")}</button>
      </div>
      <div class="tool-field"><label>${t("tools.smdr.code")}</label><div class="tool-inline"><input id="smdr-code" class="proto-in" type="text" value="103" placeholder="${t("tools.smdr.placeholder")}" /></div></div>
      <div class="tool-resultline" id="smdr-result"></div>
    </div>`;
  const code = host.querySelector<HTMLInputElement>("#smdr-code")!;
  const res = host.querySelector<HTMLElement>("#smdr-result")!;
  const mode = () => host.querySelector<HTMLButtonElement>(".tool-tab.active")!.dataset.mode!;
  const E96_MULT: Record<string, number> = { Y: -2, Z: -1, R: 0, S: 1, T: 2, U: 3, V: 4, W: 5, X: 6, A: 7, B: 8, C: 9, D: 10, E: 11, F: 12 };
  const e96 = [100,102,105,107,110,113,115,118,121,124,127,130,133,137,140,143,147,150,154,158,162,165,169,174,178,182,187,191,196,200,205,210,215,221,226,232,237,243,249,255,261,267,274,280,287,294,301,309,316,324,332,340,348,357,365,374,383,392,402,412,422,432,442,453,464,475,487,499,511,523,536,549,562,576,590,604,619,634,649,665,681,698,715,732,750,768,787,806,825,845,866,887,909,931,953,976];
  const update = () => {
    const s = code.value.trim().toUpperCase();
    const rdec = s.match(/^(\d*)R(\d*)$/);
    if (rdec) {
      const v = Number(`${rdec[1] || "0"}.${rdec[2] || "0"}`);
      res.textContent = Number.isFinite(v) ? `${s} = ${fmtOhm(v)}` : "—";
      return;
    }
    const m = mode();
    if (m === "3") {
      const g = s.match(/^(\d{3})$/);
      if (!g) { res.textContent = "—"; return; }
      const v = Number(g[1].slice(0, 2)) * 10 ** Number(g[1][2]);
      res.textContent = `${s} = ${fmtOhm(v)}`;
      return;
    }
    if (m === "4") {
      const g = s.match(/^(\d{4})$/);
      if (!g) { res.textContent = "—"; return; }
      const v = Number(g[1].slice(0, 3)) * 10 ** Number(g[1][3]);
      res.textContent = `${s} = ${fmtOhm(v)}`;
      return;
    }
    const g = s.match(/^(\d{2})([A-Z])$/);
    if (!g) { res.textContent = "—"; return; }
    const base = e96[Number(g[1]) - 1] ?? NaN;
    const mult = E96_MULT[g[2]!] ?? NaN;
    const v = base * 10 ** mult;
    res.textContent = Number.isFinite(v) ? `${s} = ${fmtOhm(v)}` : "—";
  };
  host.querySelectorAll<HTMLButtonElement>(".tool-tab").forEach((b) =>
    b.addEventListener("click", () => {
      host.querySelectorAll(".tool-tab").forEach((x) => x.classList.remove("active"));
      b.classList.add("active");
      update();
    }),
  );
  code.addEventListener("input", update);
  update();
  return {};
}

// ── SMD 电容代码 ──
export function buildSmdCapacitor(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-tabs">
        <button class="tool-tab active" data-mode="3">${t("tools.smdc.tab3")}</button>
        <button class="tool-tab" data-mode="4">${t("tools.smdc.tab4")}</button>
      </div>
      <div class="tool-field"><label>${t("tools.smdc.code")}</label><div class="tool-inline"><input id="smdc-code" class="proto-in" type="text" value="104" placeholder="${t("tools.smdc.placeholder")}" /></div></div>
      <div class="tool-resultline" id="smdc-result"></div>
    </div>`;
  const code = host.querySelector<HTMLInputElement>("#smdc-code")!;
  const res = host.querySelector<HTMLElement>("#smdc-result")!;
  const update = () => {
    const s = code.value.trim().toUpperCase();
    const rdec = s.match(/^(\d*)R(\d*)$/);
    if (rdec) {
      const v = Number(`${rdec[1] || "0"}.${rdec[2] || "0"}`);
      res.textContent = Number.isFinite(v) ? `${s} = ${fmtCap(v)}` : "—";
      return;
    }
    const g = s.match(/^(\d{3,4})$/);
    if (!g) { res.textContent = "—"; return; }
    const digits = g[1];
    const sig = Number(digits.slice(0, digits.length - 1));
    const pf = sig * 10 ** Number(digits[digits.length - 1]);
    res.textContent = `${s} = ${fmtCap(pf)} (${fmt(pf)} pF)`;
  };
  host.querySelectorAll<HTMLButtonElement>(".tool-tab").forEach((b) =>
    b.addEventListener("click", () => {
      host.querySelectorAll(".tool-tab").forEach((x) => x.classList.remove("active"));
      b.classList.add("active");
      update();
    }),
  );
  code.addEventListener("input", update);
  update();
  return {};
}

// ── 电阻色环 ──
export function buildColorCode(host: HTMLElement): ToolController {
  const colors: [string, number, string][] = [["black",0,""],["brown",1,"±1%"],["red",2,"±2%"],["orange",3,""],["yellow",4,""],["green",5,"±0.5%"],["blue",6,"±0.25%"],["violet",7,"±0.1%"],["gray",8,""],["white",9,""],["gold",-1,"±5%"],["silver",-2,"±10%"]];
  const digits = colors.slice(0, 10);
  const tempcoef: [string, number][] = [["brown",100],["red",50],["orange",15],["yellow",25],["blue",10],["violet",5],["gray",1]];
  const colorName = (k: string): string => t(`tools.cc.colors.${k}`);
  const opt = (arr: [string, number, string][], sel: number) => arr.map((c, i) => `<option value="${i}"${i === sel ? " selected" : ""}>${esc(colorName(c[0]))}</option>`).join("");
  const oid = (arr: [string, number][], sel: number) => arr.map((c, i) => `<option value="${i}"${i === sel ? " selected" : ""}>${esc(colorName(c[0]))}</option>`).join("");
  let cur = 4;
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.cc.band")}</label><select id="cc-band" class="tool-sel proto-in">${[4, 5, 6].map((n) => `<option value="${n}">${t("tools.cc.bands", { n })}</option>`).join("")}</select></div>
        <div class="tool-field"><label>${t("tools.cc.d1")}</label><select id="cc-a" class="proto-in">${opt(digits,1)}</select></div>
        <div class="tool-field"><label>${t("tools.cc.d2")}</label><select id="cc-b" class="proto-in">${opt(digits,0)}</select></div>
        <div class="tool-field" id="cc-d3f"><label>${t("tools.cc.d3")}</label><select id="cc-d3" class="proto-in">${opt(digits,0)}</select></div>
        <div class="tool-field"><label>${t("tools.cc.mult")}</label><select id="cc-m" class="proto-in">${opt(colors,2)}</select></div>
        <div class="tool-field"><label>${t("tools.cc.tol")}</label><select id="cc-t" class="proto-in">${opt(colors,10)}</select></div>
        <div class="tool-field" id="cc-tcf"><label>${t("tools.cc.tc")}</label><select id="cc-tc" class="proto-in">${oid(tempcoef,0)}</select></div>
      </div>
      <div class="tool-resultline" id="cc-result"></div>
    </div>`;
  const res = host.querySelector<HTMLElement>("#cc-result")!;
  const show = (n: number) => {
    cur = n;
    (host.querySelector("#cc-d3f") as HTMLElement).style.display = n >= 5 ? "" : "none";
    (host.querySelector("#cc-tcf") as HTMLElement).style.display = n >= 6 ? "" : "none";
  };
  const update = () => {
    const g = (id: string) => Number((host.querySelector(id) as HTMLSelectElement).value);
    const get = (id: string) => colors[g(id)]!;
    const d1 = get("#cc-a");
    const d2 = get("#cc-b");
    const m = get("#cc-m");
    const tol = get("#cc-t");
    let value: number;
    let sig3 = "";
    if (cur >= 5) {
      const d3 = get("#cc-d3");
      sig3 = colorName(d3[0]) + " ";
      value = (d1[1] * 100 + d2[1] * 10 + d3[1]) * 10 ** m[1];
    } else {
      value = (d1[1] * 10 + d2[1]) * 10 ** m[1];
    }
    let msg = `${colorName(d1[0])} ${colorName(d2[0])} ${sig3}${colorName(m[0])} ${colorName(tol[0])} = ${fmtOhm(value)} ${tol[2]}`;
    if (cur >= 6) {
      const tc = tempcoef[g("#cc-tc")];
      msg += ` (${colorName(tc[0])} ${tc[1]} ppm/K)`;
    }
    res.textContent = msg;
  };
  host.querySelectorAll("select").forEach((el) => el.addEventListener("change", () => {
    if (el.id === "cc-band") show(Number((el as HTMLSelectElement).value));
    update();
  }));
  show(4);
  update();
  return {};
}

// ── 热敏电阻 ──
export function buildThermistor(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.th.r0")}</label><div class="tool-inline"><input id="th-r0" class="proto-in" type="number" min="0" value="10000" /><span class="tool-suffix">Ω</span></div></div>
        <div class="tool-field"><label>${t("tools.th.t0")}</label><div class="tool-inline"><input id="th-t0" class="proto-in" type="number" value="25" /><span class="tool-suffix">°C</span></div></div>
        <div class="tool-field"><label>${t("tools.th.r")}</label><div class="tool-inline"><input id="th-r" class="proto-in" type="number" min="0" value="10000" /><span class="tool-suffix">Ω</span></div></div>
        <div class="tool-field"><label>${t("tools.th.b")}</label><div class="tool-inline"><input id="th-b" class="proto-in" type="number" min="0" value="3950" /><span class="tool-suffix">K</span></div></div>
        <div class="tool-field"><label>${t("tools.th.t")}</label><div class="tool-inline"><input id="th-t" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">°C</span></div></div>
      </div>
      <div class="tool-formula">${math("T = \\dfrac{1}{1/T_0 + \\ln(R/R_0)/B} - 273.15")}</div>
    </div>`;
  const update = () => {
    const r0 = num((host.querySelector("#th-r0") as HTMLInputElement).value);
    const t0 = num((host.querySelector("#th-t0") as HTMLInputElement).value);
    const r = num((host.querySelector("#th-r") as HTMLInputElement).value);
    const b = num((host.querySelector("#th-b") as HTMLInputElement).value);
    if (r0 === null || t0 === null || r === null || b === null || r0 <= 0 || r <= 0 || b <= 0) {
      (host.querySelector("#th-t") as HTMLInputElement).value = "";
      return;
    }
    const tk = 1 / (1 / (t0 + 273.15) + Math.log(r / r0) / b);
    (host.querySelector("#th-t") as HTMLInputElement).value = fmt(tk - 273.15);
  };
  host.querySelectorAll("input").forEach((el) => el.addEventListener("input", update));
  update();
  return {};
}

// ── 串联/并联电阻 ──
export function buildParallelSeriesResistor(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-field"><label>${t("tools.psres.value")}</label><div class="tool-inline"><input id="res-r1" class="proto-in" type="number" min="0" value="100" /><select class="tool-sel proto-in" id="res-u"><option value="1" selected>Ω</option><option value="1e3">kΩ</option><option value="1e6">MΩ</option></select></div></div>
      <div id="res-rows"></div>
      <div class="tool-actions"><button id="res-add" class="primary">${t("tools.addResistor")}</button><button id="res-remove" class="ghost">${t("tools.removeResistor")}</button></div>
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.psres.ser")}</label><div class="tool-inline"><input id="res-ser" class="tool-output proto-in" readonly placeholder="—" /></div></div>
        <div class="tool-field"><label>${t("tools.psres.par")}</label><div class="tool-inline"><input id="res-par" class="tool-output proto-in" readonly placeholder="—" /></div></div>
      </div>
    </div>`;
  const rows = host.querySelector<HTMLElement>("#res-rows")!;
  let n = 2;
  const row = () => {
    const div = document.createElement("div");
    div.className = "tool-grid";
    div.innerHTML = `<div class="tool-field"><label>R${n}</label><div class="tool-inline"><input class="res-v" type="number" min="0" value="100" /><select class="res-u tool-sel proto-in"><option value="1">Ω</option><option value="1e3" selected>kΩ</option><option value="1e6">MΩ</option></select></div></div>`;
    rows.appendChild(div);
  };
  row();
  const update = () => {
    const values = [host.querySelector<HTMLInputElement>("#res-r1")!, ...rows.querySelectorAll<HTMLInputElement>(".res-v")].map((el) => {
      const v = num(el.value);
      const u = Number((el.parentElement!.querySelector<HTMLSelectElement>(".res-u") ?? el.closest(".tool-panel")!.querySelector<HTMLSelectElement>("#res-u"))!.value);
      return v === null ? null : v * u;
    });
    const ser = seriesRes(values);
    const par = parallelRes(values);
    (host.querySelector("#res-ser") as HTMLInputElement).value = ser === null ? "" : fmtEng(ser, "Ω");
    (host.querySelector("#res-par") as HTMLInputElement).value = par === null ? "" : fmtEng(par, "Ω");
  };
  host.querySelector("#res-add")!.addEventListener("click", () => { row(); update(); });
  host.querySelector("#res-remove")!.addEventListener("click", () => {
    if (rows.children.length <= 1) return;
    rows.lastElementChild?.remove();
    update();
  });
  host.querySelector("#res-r1")!.addEventListener("input", update);
  host.querySelector("#res-u")!.addEventListener("change", update);
  rows.addEventListener("input", update);
  rows.addEventListener("change", update);
  update();
  return {};
}
