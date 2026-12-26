// Modbus 操作表：八条指令各占一行，从站地址共用一个；读回来的值点开能看到每个值的地址。
// 收发和校验在 pages/protocol-modbus.ts，这里只管长什么样。
import { t } from "../i18n";
import { icon } from "../icons";
import { hexToBytes, parseNum, parseRegList, type ModbusResponse } from "../modbus";
import { setText, show } from "./kit";

/** 表格要的几个时机，由 ModbusPanel 调用 */
export interface ModbusView {
  html(): string;
  wire(host: HTMLElement): void;
  /** 填回存下的内容之后 */
  filled(host: HTMLElement): void;
  pending(res: HTMLElement): void;
  /** 没等到回应，就发了下一条 */
  dropped(res: HTMLElement): void;
  result(res: HTMLElement, r: ModbusResponse, start: number, count: number): void;
}

const input = (key: string, value: string, title: string) =>
  `<input type="text" class="proto-in mono" data-${key} value="${value}" title="${t(title)}" spellcheck="false" />`;
const line = (code: string, name: string, fields: string, button: string) => `
  <div class="proto-card mb-r"><span class="nm"><b>${code}</b>${t(name)}</span><input type="hidden" class="proto-in" data-slave value="1" />${fields}${button}
    <button type="button" class="res" data-result>${t("protocol.empty")}</button></div><div class="mb-d hidden"></div>`;
const read = (n: 1 | 2 | 3 | 4, start: string) =>
  line(`0${n}`, `desk.mb.f0${n}`, input("start", start, "desk.mb.addr.title") + input("count", "1", "desk.mb.count.title"), `<button type="button" class="proto-go" data-read="${n}">${t("protocol.read")}</button>`);
const write = (n: number, code: string, key: string, value: string, title: string, addr = "1") =>
  line(code, `desk.mb.f${code}`, input("addr", addr, "desk.mb.addr.title") + input(key, value, title), `<button type="button" class="proto-go" data-write="${n}">${t("desk.mb.write")}</button>`);

interface Data {
  start: number;
  values: string[];
  /** 读的时候填的是什么；改过就说明显示的不是现在这几个地址的 */
  asked: string;
}
const data = new WeakMap<HTMLElement, Data>();
const asked = (row: HTMLElement) => [...row.querySelectorAll<HTMLInputElement>("input")].map((i) => i.value.trim()).join("|");

function detail(row: HTMLElement) {
  const box = row.nextElementSibling as HTMLElement;
  const d = data.get(row);
  const open = row.classList.contains("open") && !!d && d.values.length > 1;
  show(box, open);
  row.querySelector(".res")!.classList.toggle("on", open);
  if (!open) return box.replaceChildren();
  const lines: string[] = [];
  for (let i = 0; i < d.values.length; i += 10)
    lines.push(`<div><span class="a">${d.start + i}</span>${d.values.slice(i, i + 10).map((v, k) => `<span title="${t("protocol.regAddr")} ${d.start + i + k}">${v}</span>`).join("")}</div>`);
  box.innerHTML = lines.join("");
}

/** 填错了就标红；空着不算错，点按钮时会说明 */
function check(el: HTMLInputElement) {
  const v = el.value.trim();
  const int = (min: number, max: number) => {
    const n = parseNum(v);
    return n !== null && n >= min && n <= max;
  };
  let ok = true;
  if (el.dataset.arb !== undefined) {
    try {
      hexToBytes(v);
    } catch {
      ok = false;
    }
  } else if (el.dataset.values !== undefined) {
    try {
      parseRegList(v);
    } catch {
      ok = false;
    }
  } else if (el.dataset.count !== undefined) ok = int(1, 2000);
  else ok = int(0, el.id === "d-slave" ? 255 : 0xffff);
  el.classList.toggle("bad", !!v && !ok);
}

export const modbusView: ModbusView = {
  html: () => `
    <div class="mb">
      <div class="mb-r th"><label class="cell">${t("desk.mb.slave")}<input type="text" id="d-slave" class="mono" value="1" title="${t("desk.mb.slave.title")}" /></label><span>${t("desk.mb.addr")}</span><span>${t("desk.mb.value")}</span><span></span><span class="rh">${t("desk.mb.result")}</span></div>
      ${read(1, "1")}${read(2, "0")}${read(3, "40")}${read(4, "0x40")}
      ${write(5, "05", "value", "0", "protocol.coilValue.title")}${write(6, "06", "value", "0", "desk.mb.value.title")}${write(16, "10", "values", "1 2 3", "desk.mb.values.title", "0")}
      <div class="proto-card mb-r raw"><span class="nm"><b></b>${t("desk.mb.any")}</span><input type="text" class="proto-in mono" data-arb spellcheck="false" placeholder="${t("desk.mb.raw.ph")}" title="${t("desk.mb.raw.title")}" />
        <span class="two"><button type="button" class="proto-go" data-arb-send>${t("protocol.send")}</button><button type="button" class="proto-go" data-arb-crc title="${t("desk.mb.crc.title")}">${t("desk.mb.crc")}</button></span><span class="res" data-result></span></div>
    </div>`,

  wire(host) {
    const slave = host.querySelector<HTMLInputElement>("#d-slave")!;
    host.addEventListener("input", (e) => {
      const el = e.target as HTMLInputElement;
      if (el === slave) for (const i of host.querySelectorAll<HTMLInputElement>("[data-slave]")) i.value = slave.value;
      check(el);
      for (const row of host.querySelectorAll<HTMLElement>(".mb-r[class~=proto-card]")) {
        const d = data.get(row);
        const old = !!d && d.asked !== asked(row);
        row.querySelector(".res")!.classList.toggle("old", old);
        row.nextElementSibling?.classList.toggle("old", old);
      }
    });
    host.addEventListener("keydown", (e) => {
      if (e.key !== "Enter" || e.isComposing || !(e.target as Element).matches("input")) return;
      e.preventDefault();
      (e.target as Element).closest(".mb-r")!.querySelector<HTMLElement>(".proto-go")?.click();
    });
    host.addEventListener("click", (e) => {
      const res = (e.target as Element).closest("button.res");
      const row = res?.closest<HTMLElement>(".mb-r");
      if (!row) return;
      row.classList.toggle("open");
      detail(row);
    });
  },

  filled(host) {
    const slave = host.querySelector<HTMLInputElement>("#d-slave")!;
    const rows = host.querySelectorAll<HTMLInputElement>("[data-slave]");
    slave.value = rows[0].value;
    for (const i of rows) i.value = slave.value; // 旧界面里每条指令各填各的，这里以第一条为准
    for (const i of host.querySelectorAll<HTMLInputElement>("input[type=text]")) check(i);
  },

  pending(res) {
    const row = res.closest<HTMLElement>(".mb-r")!;
    data.delete(row);
    detail(row); // 展开着的旧数值一起收掉
    res.classList.remove("err", "ok", "old");
    res.title = "";
    setText(res, t("desk.mb.wait"));
  },

  dropped(res) {
    res.classList.add("old");
    setText(res, t("desk.mb.dropped"));
  },

  result(res, r, start, count) {
    const row = res.closest<HTMLElement>(".mb-r")!;
    const values = r.kind === "bits" ? r.bits.slice(0, count).map(String) : r.kind === "regs" ? r.values.map(String) : null;
    if (values) {
      data.set(row, { start, values, asked: asked(row) });
      const text = values.join(r.kind === "bits" ? " " : ", ");
      res.innerHTML = `<span>${text}</span>${values.length > 1 ? icon("chevron-down") : ""}`;
      res.title = `${text}\n${t(values.length > 1 ? "desk.mb.open" : "desk.mb.one", { a: start })}`;
    }
    detail(row);
  },
};
