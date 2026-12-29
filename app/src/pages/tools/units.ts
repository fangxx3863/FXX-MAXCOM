import { t } from "../../i18n";
import { capCode3, capEncode3 } from "../../tools-math";
import { num, fmt, esc, fmtCap, math, type ToolController } from "./common";

// ── 通用单位换算器 ──
interface UnitDef {
  id: string;
  symbol: string;
  factor: number;
  offset: number;
}

export const UNITS = {
  length: [
    { id: "mm", symbol: "mm", factor: 0.001, offset: 0 },
    { id: "cm", symbol: "cm", factor: 0.01, offset: 0 },
    { id: "m", symbol: "m", factor: 1, offset: 0 },
    { id: "km", symbol: "km", factor: 1000, offset: 0 },
    { id: "in", symbol: "in", factor: 0.0254, offset: 0 },
    { id: "mil", symbol: "mil", factor: 0.0000254, offset: 0 },
    { id: "ft", symbol: "ft", factor: 0.3048, offset: 0 },
    { id: "yd", symbol: "yd", factor: 0.9144, offset: 0 },
    { id: "mi", symbol: "mi", factor: 1609.344, offset: 0 },
  ],
  weight: [
    { id: "mg", symbol: "mg", factor: 1e-6, offset: 0 },
    { id: "g", symbol: "g", factor: 0.001, offset: 0 },
    { id: "kg", symbol: "kg", factor: 1, offset: 0 },
    { id: "t", symbol: "t", factor: 1000, offset: 0 },
    { id: "oz", symbol: "oz", factor: 0.028349523125, offset: 0 },
    { id: "lb", symbol: "lb", factor: 0.45359237, offset: 0 },
  ],
  volume: [
    { id: "ml", symbol: "mL", factor: 0.001, offset: 0 },
    { id: "l", symbol: "L", factor: 1, offset: 0 },
    { id: "m3", symbol: "m³", factor: 1000, offset: 0 },
    { id: "floz", symbol: "fl oz (US)", factor: 0.0295735295625, offset: 0 },
    { id: "gal", symbol: "gal (US)", factor: 3.785411784, offset: 0 },
  ],
  pressure: [
    { id: "pa", symbol: "Pa", factor: 1, offset: 0 },
    { id: "kpa", symbol: "kPa", factor: 1000, offset: 0 },
    { id: "mpa", symbol: "MPa", factor: 1e6, offset: 0 },
    { id: "bar", symbol: "bar", factor: 100000, offset: 0 },
    { id: "atm", symbol: "atm", factor: 101325, offset: 0 },
    { id: "psi", symbol: "psi", factor: 6894.757293168, offset: 0 },
    { id: "mmhg", symbol: "mmHg", factor: 133.322387415, offset: 0 },
  ],
  energy: [
    { id: "j", symbol: "J", factor: 1, offset: 0 },
    { id: "kj", symbol: "kJ", factor: 1000, offset: 0 },
    { id: "wh", symbol: "Wh", factor: 3600, offset: 0 },
    { id: "kwh", symbol: "kWh", factor: 3.6e6, offset: 0 },
    { id: "cal", symbol: "cal", factor: 4.184, offset: 0 },
    { id: "kcal", symbol: "kcal", factor: 4184, offset: 0 },
    { id: "btu", symbol: "BTU", factor: 1055.05585262, offset: 0 },
  ],
  force: [
    { id: "n", symbol: "N", factor: 1, offset: 0 },
    { id: "kn", symbol: "kN", factor: 1000, offset: 0 },
    { id: "mn", symbol: "mN", factor: 0.001, offset: 0 },
    { id: "kgf", symbol: "kgf", factor: 9.80665, offset: 0 },
    { id: "lbf", symbol: "lbf", factor: 4.4482216152605, offset: 0 },
  ],
  power: [
    { id: "mw", symbol: "mW", factor: 0.001, offset: 0 },
    { id: "w", symbol: "W", factor: 1, offset: 0 },
    { id: "kw", symbol: "kW", factor: 1000, offset: 0 },
    { id: "hp", symbol: "hp", factor: 745.6998715822702, offset: 0 },
    { id: "ps", symbol: "PS", factor: 735.49875, offset: 0 },
  ],
  inductance: [
    { id: "nh", symbol: "nH", factor: 1e-9, offset: 0 },
    { id: "uh", symbol: "µH", factor: 1e-6, offset: 0 },
    { id: "mh", symbol: "mH", factor: 1e-3, offset: 0 },
    { id: "h", symbol: "H", factor: 1, offset: 0 },
  ],
  frequency: [
    { id: "hz", symbol: "Hz", factor: 1, offset: 0 },
    { id: "khz", symbol: "kHz", factor: 1e3, offset: 0 },
    { id: "mhz", symbol: "MHz", factor: 1e6, offset: 0 },
    { id: "ghz", symbol: "GHz", factor: 1e9, offset: 0 },
  ],
  temperature: [
    { id: "c", symbol: "°C", factor: 1, offset: 0 },
    { id: "f", symbol: "°F", factor: 5 / 9, offset: -32 * 5 / 9 },
    { id: "k", symbol: "K", factor: 1, offset: -273.15 },
  ],
} satisfies Record<string, UnitDef[]>;

function optionsHtml(units: UnitDef[], selected: string): string {
  return units.map((u) => `<option value="${u.id}"${u.id === selected ? " selected" : ""}>${esc(u.symbol)}</option>`).join("");
}

export function buildUnitConverter(
  host: HTMLElement,
  units: UnitDef[],
  fromId: string,
  toId: string,
  hint: string,
): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field">
          <label>${t("tools.input")}</label>
          <div class="tool-inline"><input class="tool-input proto-in" placeholder="${esc(hint)}" /><select class="tool-sel proto-in">${optionsHtml(units, fromId)}</select></div>
        </div>
        <div class="tool-field">
          <label>${t("tools.result")}</label>
          <div class="tool-inline"><input class="tool-output proto-in" readonly placeholder="—" /><select class="tool-sel proto-in">${optionsHtml(units, toId)}</select></div>
        </div>
      </div>
      <div class="tool-resultline">${t("tools.formula")}: ${t("tools.unitConverterNote")}</div>
    </div>`;
  const input = host.querySelector<HTMLInputElement>(".tool-input")!;
  const output = host.querySelector<HTMLInputElement>(".tool-output")!;
  const selFrom = host.querySelector<HTMLSelectElement>(".tool-grid .tool-field:nth-child(1) .tool-sel")!;
  const selTo = host.querySelector<HTMLSelectElement>(".tool-grid .tool-field:nth-child(2) .tool-sel")!;
  const update = () => {
    const u = units.find((x) => x.id === selFrom.value) ?? units[0];
    const v = units.find((x) => x.id === selTo.value) ?? units[0];
    const n = num(input.value);
    if (n === null) {
      output.value = "";
      return;
    }
    const base = n * u.factor + u.offset;
    const r = (base - v.offset) / v.factor;
    // 只写数值，单位由右侧结果 select 显示（避免“39.37 in”+“in”重复）。
    output.value = fmt(r);
  };
  input.addEventListener("input", update);
  selFrom.addEventListener("change", update);
  selTo.addEventListener("change", update);
  update();
  return {};
}

// ── 电容换算（含代码）：与长度换算一致，由用户自选单位 ──
export function buildCapacitanceConversion(host: HTMLElement): ToolController {
  // 电容单位（factor = 换算到 pF 的倍乘）。
  const CAP_UNITS: UnitDef[] = [
    { id: "pf", symbol: "pF", factor: 1, offset: 0 },
    { id: "nf", symbol: "nF", factor: 1e3, offset: 0 },
    { id: "uf", symbol: "µF", factor: 1e6, offset: 0 },
    { id: "f", symbol: "F", factor: 1e12, offset: 0 },
  ];
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field">
          <label>${t("tools.input")}</label>
          <div class="tool-inline"><input id="cap-in" class="tool-input proto-in" type="number" min="0" value="4.7" /><select id="cap-inu" class="tool-sel proto-in">${optionsHtml(CAP_UNITS, "uf")}</select></div>
        </div>
        <div class="tool-field">
          <label>${t("tools.result")}</label>
          <div class="tool-inline"><input id="cap-out" class="tool-output proto-in" readonly placeholder="—" /><select id="cap-outu" class="tool-sel proto-in">${optionsHtml(CAP_UNITS, "pf")}</select></div>
        </div>
      </div>
      <div class="tool-grid">
        <div class="tool-field">
          <label>${t("tools.cap.threeDigit")}</label>
          <div class="tool-inline"><input id="cap-code" class="tool-input proto-in" type="text" maxlength="3" value="475" placeholder="${t("tools.cap.codePlaceholder")}" /></div>
        </div>
      </div>
      <div class="tool-resultline" id="cap-result"></div>
    </div>`;
  const input = host.querySelector<HTMLInputElement>("#cap-in")!;
  const inu = host.querySelector<HTMLSelectElement>("#cap-inu")!;
  const output = host.querySelector<HTMLInputElement>("#cap-out")!;
  const outu = host.querySelector<HTMLSelectElement>("#cap-outu")!;
  const code = host.querySelector<HTMLInputElement>("#cap-code")!;
  const result = host.querySelector<HTMLElement>("#cap-result")!;

  const capUnit = (id: string) => CAP_UNITS.find((x) => x.id === id) ?? CAP_UNITS[0];

  // 以 pF 为基准重算：输出（选单位）、等值结果行，并把三位代码联动更新。
  // 联动修正：之前改 pF/nF/µF/F 不更新下面三位代码；现由 输入×单位 → pF → capEncode3 同步。
  const render = (pf: number, fromCodeSrc?: string) => {
    if (!Number.isFinite(pf) || pf <= 0) {
      output.value = "";
      code.value = "";
      result.textContent = "—";
      return;
    }
    output.value = fmt(pf / capUnit(outu.value).factor);
    const c3 = capEncode3(pf);
    code.value = fromCodeSrc ?? (c3 ?? "");
    result.textContent =
      `${fmtCap(pf)} = ${fmt(pf)} pF / ${fmt(pf / 1e3)} nF / ${fmt(pf / 1e6)} µF / ${fmt(pf / 1e12)} F` +
      ` · ${c3 ? t("tools.cap.code3", { code: c3 }) : t("tools.cap.noCode3")}`;
  };

  const fromInput = () => {
    const n = num(input.value);
    if (n === null) { output.value = ""; code.value = ""; result.textContent = "—"; return; }
    render(n * capUnit(inu.value).factor);
  };
  const fromCode = () => {
    const m = code.value.trim().match(/^(\d{3})$/);
    if (!m) return; // 输入未完成或非法，不打断当前换算
    const pf = capCode3(m[1])!;
    input.value = fmt(pf / capUnit(inu.value).factor);
    render(pf, m[1]);
  };

  input.addEventListener("input", fromInput);
  inu.addEventListener("change", fromInput);
  outu.addEventListener("change", fromInput);
  code.addEventListener("input", fromCode);
  fromInput();
  return {};
}

// ── 数制转换（含 Win11 程序员模式风格的二进制码盘）──
const WORD_SIZES = [
  { id: 8, label: "BYTE" },
  { id: 16, label: "WORD" },
  { id: 32, label: "DWORD" },
  { id: 64, label: "QWORD" },
];
export function buildNumberBase(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.nb.dec")}</label><div class="tool-inline"><input id="nb-d" class="proto-in" type="text" value="42" /></div></div>
        <div class="tool-field"><label>${t("tools.nb.hex")}</label><div class="tool-inline"><input id="nb-h" class="proto-in" type="text" value="2A" /></div></div>
        <div class="tool-field"><label>${t("tools.nb.oct")}</label><div class="tool-inline"><input id="nb-o" class="proto-in" type="text" value="52" /></div></div>
        <div class="tool-field"><label>${t("tools.nb.bin")}</label><div class="tool-inline"><input id="nb-b" class="proto-in" type="text" value="101010" /></div></div>
      </div>
      <div class="nb-bithead">
        <label>${t("tools.nb.bitsize")}</label>
        <select id="nb-wordsize" class="tool-sel proto-in">${WORD_SIZES.map((w) => `<option value="${w.id}"${w.id === 16 ? " selected" : ""}>${w.label}</option>`).join("")}</select>
      </div>
      <div class="nb-bitgrid" id="nb-bitgrid"></div>
      <div class="tool-resultline" id="nb-result"></div>
    </div>`;
  const d = host.querySelector<HTMLInputElement>("#nb-d")!;
  const h = host.querySelector<HTMLInputElement>("#nb-h")!;
  const o = host.querySelector<HTMLInputElement>("#nb-o")!;
  const b = host.querySelector<HTMLInputElement>("#nb-b")!;
  const res = host.querySelector<HTMLElement>("#nb-result")!;
  const wordSel = host.querySelector<HTMLSelectElement>("#nb-wordsize")!;
  const grid = host.querySelector<HTMLElement>("#nb-bitgrid")!;
  let cur = 42n;

  const wordsize = () => Number(wordSel.value);
  const renderBits = (v: bigint) => {
    const W = wordsize();
    const nibbles = W / 4;
    let html = "";
    // 从高位组到低位组，组内 MSB→LSB 排列
    for (let nib = nibbles - 1; nib >= 0; nib--) {
      let cells = "";
      for (let bit = 4 * nib + 3; bit >= 4 * nib; bit--) {
        const on = (v >> BigInt(bit)) & 1n;
        cells += `<button type="button" class="nb-bit${on ? " on" : ""}" data-bit="${bit}">${on}</button>`;
      }
      html += `<div class="nb-nibble">${cells}<span class="nb-niblbl">${4 * nib}</span></div>`;
    }
    grid.innerHTML = html;
  };
  const setAll = (v: bigint) => {
    cur = v;
    d.value = v.toString();
    h.value = v.toString(16).toUpperCase();
    o.value = v.toString(8);
    b.value = v.toString(2);
    res.textContent = `dec=${v} hex=0x${h.value} oct=0o${o.value} bin=0b${b.value}`;
    renderBits(v);
  };
  const parseBig = (s: string, radix: number): bigint | null => {
    const m = s.trim().replace(/^0x/i, "0x").replace(/^0o/i, "0o").replace(/^0b/i, "0b");
    if (!m) return null;
    try {
      if (radix === 10) return BigInt(m);
      if (radix === 16) return BigInt("0x" + m.replace(/^0x/i, "").replace(/[^0-9a-f]/gi, "") || "0");
      if (radix === 8) return BigInt("0o" + m.replace(/^0o/i, "").replace(/[^0-7]/g, "") || "0");
      return BigInt("0b" + m.replace(/^0b/i, "").replace(/[^01]/g, "") || "0");
    } catch {
      return null;
    }
  };
  const parseAndSet = (src: HTMLInputElement, radix: number) => () => {
    const v = parseBig(src.value, radix);
    if (v === null) return;
    setAll(v);
  };
  d.addEventListener("input", parseAndSet(d, 10));
  h.addEventListener("input", parseAndSet(h, 16));
  o.addEventListener("input", parseAndSet(o, 8));
  b.addEventListener("input", parseAndSet(b, 2));
  wordSel.addEventListener("change", () => renderBits(cur));
  // 点击位即切换
  grid.addEventListener("click", (e) => {
    const bitEl = (e.target as HTMLElement).closest<HTMLElement>(".nb-bit");
    if (!bitEl) return;
    const bit = Number(bitEl.dataset.bit);
    const mask = 1n << BigInt(bit);
    // 保留位宽内其它位，位宽外的高位一并保留
    setAll(cur ^ mask);
  });
  setAll(42n);
  return {};
}

// ── 线径换算 AWG ──
export function buildWireGauge(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-grid">
        <div class="tool-field"><label>AWG</label><div class="tool-inline"><input id="wg-awg" class="proto-in" type="number" min="0" max="40" value="24" /></div></div>
        <div class="tool-field"><label>${t("tools.wg.diameterIn")}</label><div class="tool-inline"><input id="wg-in" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">in</span></div></div>
        <div class="tool-field"><label>${t("tools.wg.diameterMm")}</label><div class="tool-inline"><input id="wg-mm" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">mm</span></div></div>
        <div class="tool-field"><label>${t("tools.wg.circularMil")}</label><div class="tool-inline"><input id="wg-cm" class="tool-output proto-in" readonly placeholder="—" /><span class="tool-suffix">CM</span></div></div>
      </div>
      <div class="tool-formula">${math("d(mm) = 0.127 \\times 92^{(36-AWG)/39}")}</div>
    </div>`;
  const update = () => {
    const awg = num((host.querySelector("#wg-awg") as HTMLInputElement).value);
    if (awg === null || awg < 0 || awg > 40) {
      (host.querySelector("#wg-in") as HTMLInputElement).value = "";
      (host.querySelector("#wg-mm") as HTMLInputElement).value = "";
      (host.querySelector("#wg-cm") as HTMLInputElement).value = "";
      return;
    }
    const dmm = 0.127 * 92 ** ((36 - awg) / 39);
    (host.querySelector("#wg-in") as HTMLInputElement).value = fmt(dmm / 25.4);
    (host.querySelector("#wg-mm") as HTMLInputElement).value = fmt(dmm);
    (host.querySelector("#wg-cm") as HTMLInputElement).value = fmt((dmm / 25.4 * 1000) ** 2);
  };
  host.querySelector("#wg-awg")!.addEventListener("input", update);
  update();
  return {};
}

// ── 小数/分数 ──
export function buildFraction(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-field"><label>${t("tools.frac.decimal")}</label><div class="tool-inline"><input id="frac-in" class="proto-in" type="text" value="0.125" /></div></div>
      <div class="tool-resultline" id="frac-out"></div>
    </div>`;
  const input = host.querySelector<HTMLInputElement>("#frac-in")!;
  const out = host.querySelector<HTMLElement>("#frac-out")!;
  const update = () => {
    const v = num(input.value);
    if (v === null || v < 0) {
      out.textContent = "—";
      return;
    }
    let bestN = 0, bestD = 1, bestErr = Math.abs(v);
    for (let d = 1; d <= 10000; d++) {
      const n = Math.round(v * d);
      const err = Math.abs(v - n / d);
      if (err < bestErr - 1e-12) {
        bestErr = err; bestN = n; bestD = d;
        if (err < 1e-9) break;
      }
    }
    out.textContent = `${fmt(bestN, 6)}/${fmt(bestD, 6)} ≈ ${fmt(bestN / bestD, 6)}`;
  };
  input.addEventListener("input", update);
  update();
  return {};
}
