import { t } from "../../i18n";
import { helpTip } from "../../help-tip";
import {
  vToDbv, vToDbu, vToDbm, dbvToV, dbuToV, dbmToV, crest, type CrestWave, vrmsFromVpeak,
  vpeakFromVrms, voltageFromPowerMw, gainToDb, dbToGain, gainToNp, npToGain, AIR_Z0, paToSpl,
  splToPa, soundIntensity, paFromIntensity, intensityToSil, pacToLw, lwToPac, pointArea,
} from "../../tools-math";
import { num, fmt, math, type ToolController } from "./common";

// ── VRMS / dBm / dBu / dBV（音频参考电平）──
export function buildAudioDb(host: HTMLElement): ToolController {
  host.innerHTML = `
    <div class="tool-panel">
      <div class="tool-section-head"><span>${t("tools.adb.level")}</span>${helpTip(t("tools.adb.hintLevel"))}</div>
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.adb.z")}</label><div class="tool-inline"><input id="adb-z" class="proto-in" type="number" value="600" /><span class="tool-suffix">Ω</span></div></div>
        <div class="tool-field"><label>${t("tools.adb.wave")}</label><select id="adb-wave" class="tool-sel proto-in"><option value="sine">${t("tools.adb.sine")}</option><option value="square">${t("tools.adb.square")}</option><option value="triangle">${t("tools.adb.triangle")}</option></select></div>
      </div>
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.adb.vpk")}</label><div class="tool-inline"><input id="adb-vpk" class="proto-in" type="number" value="1" /><span class="tool-suffix">V</span></div></div>
        <div class="tool-field"><label>${t("tools.adb.vpp")}</label><div class="tool-inline"><input id="adb-vpp" class="proto-in" type="number" placeholder="—" /><span class="tool-suffix">V</span></div></div>
        <div class="tool-field"><label>${t("tools.adb.vrms")}</label><div class="tool-inline"><input id="adb-vrms" class="proto-in" type="number" placeholder="—" /><span class="tool-suffix">V</span></div></div>
      </div>
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.adb.power")}</label><div class="tool-inline"><input id="adb-pm" class="proto-in" type="number" placeholder="—" /><span class="tool-suffix">mW</span></div></div>
        <div class="tool-field"><label>dBm</label><div class="tool-inline"><input id="adb-dbm" class="proto-in" type="number" placeholder="—" /><span class="tool-suffix">dBm</span></div></div>
        <div class="tool-field"><label>dBu</label><div class="tool-inline"><input id="adb-dbu" class="proto-in" type="number" placeholder="—" /><span class="tool-suffix">dBu</span></div></div>
        <div class="tool-field"><label>dBV</label><div class="tool-inline"><input id="adb-dbv" class="proto-in" type="number" placeholder="—" /><span class="tool-suffix">dBV</span></div></div>
      </div>
      <div class="tool-section-head"><span>${t("tools.adb.gainLabel")}</span>${helpTip(t("tools.adb.hintGain"))}</div>
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.adb.gain")}</label><div class="tool-inline"><input id="adb-gain" class="proto-in" type="number" value="10" /><span class="tool-suffix">V/V</span></div></div>
        <div class="tool-field"><label>dB</label><div class="tool-inline"><input id="adb-gaindb" class="proto-in" type="number" placeholder="—" /><span class="tool-suffix">dB</span></div></div>
        <div class="tool-field"><label>Np</label><div class="tool-inline"><input id="adb-gainnp" class="proto-in" type="number" placeholder="—" /><span class="tool-suffix">Np</span></div></div>
      </div>
      <div class="tool-section-head"><span>${t("tools.adb.source")}</span>${helpTip(t("tools.adb.hintSource"))}</div>
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.adb.lw")}</label><div class="tool-inline"><input id="adb-lw" class="proto-in" type="number" value="120" /><span class="tool-suffix">dB</span></div></div>
        <div class="tool-field"><label>${t("tools.adb.pac")}</label><div class="tool-inline"><input id="adb-pac" class="proto-in" type="number" value="1" /><span class="tool-suffix">W</span></div></div>
      </div>
      <div class="tool-section-head"><span>${t("tools.adb.geo")}</span></div>
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.adb.r")}</label><div class="tool-inline"><input id="adb-r" class="proto-in" type="number" value="1" /><span class="tool-suffix">m</span></div></div>
        <div class="tool-field"><label>${t("tools.adb.q")}</label><select id="adb-q" class="tool-sel proto-in"><option value="1">${t("tools.adb.q1")}</option><option value="2">${t("tools.adb.q2")}</option><option value="4">${t("tools.adb.q4")}</option><option value="8">${t("tools.adb.q8")}</option></select></div>
      </div>
      <div class="tool-section-head"><span>${t("tools.adb.measure")}</span>${helpTip(t("tools.adb.hintMeasure"))}</div>
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.adb.spl")}</label><div class="tool-inline"><input id="adb-spl" class="proto-in" type="number" placeholder="—" /><span class="tool-suffix">dBSPL</span></div></div>
        <div class="tool-field"><label>${t("tools.adb.sil")}</label><div class="tool-inline"><input id="adb-sil" class="proto-in" type="number" placeholder="—" /><span class="tool-suffix">dB</span></div></div>
      </div>
      <div class="tool-grid">
        <div class="tool-field"><label>${t("tools.adb.i")}</label><div class="tool-inline"><input id="adb-i" class="proto-in" type="number" placeholder="—" /><span class="tool-suffix">W/m²</span></div></div>
        <div class="tool-field"><label>${t("tools.adb.pa")}</label><div class="tool-inline"><input id="adb-pa" class="proto-in" type="number" placeholder="—" /><span class="tool-suffix">Pa</span></div></div>
      </div>
      <div class="tool-section-head"><span>${t("tools.adb.formulaHead")}</span>${helpTip(t("tools.adb.footnote"))}</div>
      <div class="tool-formula" id="adb-formula"></div>
    </div>`;
  const q = (id: string) => host.querySelector<HTMLInputElement>(id)!;
  const zEl = q("#adb-z");
  const waveEl = host.querySelector<HTMLSelectElement>("#adb-wave")!;
  const lvl: Record<string, HTMLInputElement> = {
    vpk: q("#adb-vpk"), vpp: q("#adb-vpp"), vrms: q("#adb-vrms"),
    pm: q("#adb-pm"), dbm: q("#adb-dbm"), dbu: q("#adb-dbu"), dbv: q("#adb-dbv"),
  };
  const g: Record<string, HTMLInputElement> = { a: q("#adb-gain"), db: q("#adb-gaindb"), np: q("#adb-gainnp") };
  const snd: Record<string, HTMLInputElement> = { spl: q("#adb-spl"), sil: q("#adb-sil"), pa: q("#adb-pa"), i: q("#adb-i") };
  const lwEl = q("#adb-lw");
  const pacEl = q("#adb-pac");
  const rEl = q("#adb-r");
  const qSel = host.querySelector<HTMLSelectElement>("#adb-q")!;
  const formulaEl = q("#adb-formula");

  const clearLvl = (from: string) => Object.keys(lvl).forEach((k) => { if (k !== from) lvl[k].value = ""; });
  const recomputeLvl = (from: string) => {
    const z = num(zEl.value);
    const wave = (waveEl.value || "sine") as CrestWave;
    const cf = crest(wave);
    const src = num(lvl[from].value);
    if (z === null || z <= 0 || src === null || !Number.isFinite(src)) { clearLvl(from); return; }
    let vpk: number;
    if (from === "vpk") vpk = src;
    else if (from === "vpp") vpk = src / 2;
    else if (from === "vrms") vpk = src * cf;
    else if (from === "pm") vpk = vpeakFromVrms(voltageFromPowerMw(src, z), wave);
    else if (from === "dbm") vpk = vpeakFromVrms(dbmToV(src, z), wave);
    else if (from === "dbu") vpk = vpeakFromVrms(dbuToV(src), wave);
    else vpk = vpeakFromVrms(dbvToV(src), wave);
    if (!Number.isFinite(vpk) || vpk < 0) { clearLvl(from); return; }
    const vrms = vrmsFromVpeak(vpk, wave);
    const pm = ((vrms * vrms) / z) * 1000;
    const vals: Record<string, number> = {
      vpk, vpp: 2 * vpk, vrms, pm,
      dbm: vToDbm(vrms, z), dbu: vToDbu(vrms), dbv: vToDbv(vrms),
    };
    Object.keys(lvl).forEach((k) => { if (k !== from) lvl[k].value = Number.isFinite(vals[k]) ? fmt(vals[k], 6) : ""; });
  };

  const clearG = (from: string) => ["a", "db", "np"].forEach((k) => { if (k !== from) g[k].value = ""; });
  const recomputeG = (from: "a" | "db" | "np") => {
    const src = num(g[from].value);
    if (src === null || !Number.isFinite(src)) { clearG(from); return; }
    let a: number;
    if (from === "a") a = src;
    else if (from === "db") a = dbToGain(src);
    else a = npToGain(src);
    if (!Number.isFinite(a)) { clearG(from); return; }
    const vals: Record<string, number> = { a, db: gainToDb(a), np: gainToNp(a) };
    ["a", "db", "np"].forEach((k) => { if (k !== from) g[k].value = fmt(vals[k], 6); });
  };

  const clearSnd = (from: string) => Object.keys(snd).forEach((k) => { if (k !== from) snd[k].value = ""; });
  // 声学：声源键(lw/pac/r/q) 走前向（源功率级→距离处 SPL/I/p）；测量点键(spl/sil/pa/i) 走反向（反推 Lw/Pac）
  const recomputeSnd = (from: string) => {
    const r = num(rEl.value);
    const q = num(qSel.value);
    if (r === null || r <= 0 || q === null || q <= 0) return;
    const isForward = from === "lw" || from === "pac" || from === "r" || from === "q";
    if (isForward) {
      let lw = num(lwEl.value);
      if (from === "pac") {
        const pv = num(pacEl.value);
        lw = pv === null || !Number.isFinite(pv) ? null : pacToLw(pv);
      }
      if (lw === null || !Number.isFinite(lw)) return;
      const pac = lwToPac(lw);
      const area = pointArea(q, r);
      const i = pac / area;                       // I = P_ac/A = Q·P_ac/(4πr²)
      const p = paFromIntensity(i, AIR_Z0);
      const spl = paToSpl(p);
      const sil = intensityToSil(i);
      lwEl.value = fmt(lw, 6);
      pacEl.value = fmt(pac, 6);
      snd.pa.value = fmt(p, 6); snd.spl.value = fmt(spl, 6); snd.i.value = fmt(i, 6); snd.sil.value = fmt(sil, 6);
      return;
    }
    const src = num(snd[from].value);
    if (src === null || !Number.isFinite(src)) { clearSnd(from); return; }
    let p: number;
    if (from === "pa") p = src;
    else if (from === "i") p = paFromIntensity(src, AIR_Z0);
    else p = splToPa(src); // spl 或 sil：Z0=400 时点处恒等
    if (!Number.isFinite(p) || p < 0) { clearSnd(from); return; }
    const i = soundIntensity(p, AIR_Z0);
    const spl = paToSpl(p);
    const sil = intensityToSil(i);
    const pac = i * pointArea(q, r);              // 反向：点处 I×面积 → 源声功率
    const lw = pacToLw(pac);
    lwEl.value = fmt(lw, 6);
    pacEl.value = fmt(pac, 6);
    const vals: Record<string, number> = { spl, sil, pa: p, i };
    Object.keys(snd).forEach((k) => { if (k !== from) snd[k].value = Number.isFinite(vals[k]) ? fmt(vals[k], 6) : ""; });
  };

  formulaEl.innerHTML =
    math("L_V = 20\\log_{10}(V/1)") + "<br>" +
    math("L_u = 20\\log_{10}(V/\\sqrt{0.6})") + "<br>" +
    math("L_m = 10\\log_{10}(1000V^2/Z)") + "<br>" +
    math("V_{pp} = 2\\sqrt{2}\\,V_{rms}") + "<br>" +
    math("N_p = \\ln A") + "<br>" +
    math("L_p = 20\\log_{10}(p/20{\\mu}Pa)") + "<br>" +
    math("L_W = 10\\log_{10}(P_{ac}/10^{-12})") + "<br>" +
    math("L_p = L_W - 10\\log_{10}(4\\pi r^2/Q)");
  waveEl.addEventListener("change", () => recomputeLvl("vpk"));
  zEl.addEventListener("input", () => recomputeLvl("vpk"));
  Object.keys(lvl).forEach((k) => lvl[k].addEventListener("input", () => recomputeLvl(k)));
  ["a", "db", "np"].forEach((k) => g[k].addEventListener("input", () => recomputeG(k as "a" | "db" | "np")));
  Object.keys(snd).forEach((k) => snd[k].addEventListener("input", () => recomputeSnd(k)));
  lwEl.addEventListener("input", () => recomputeSnd("lw"));
  pacEl.addEventListener("input", () => recomputeSnd("pac"));
  rEl.addEventListener("input", () => recomputeSnd("r"));
  qSel.addEventListener("change", () => recomputeSnd("q"));
  recomputeLvl("vpk");
  recomputeG("a");
  recomputeSnd("lw");
  return {};
}
