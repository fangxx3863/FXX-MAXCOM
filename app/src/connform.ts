// 顶栏连接表单的纯逻辑：地址 / 端口解析与默认端口。
// 独立成模块是为了能脱离 DOM 测试（scripts/connform-test.mjs）。

import type { ConnConfig, ConnKind, HidDeviceInfo, UsbDeviceInfo } from "./types";

/** 解析结果：`ok: false` = 输入有误，调用方必须提示并中止，不得拿替代值去连 */
export type Parsed<T> = { ok: true; value: T } | { ok: false };

/**
 * 地址输入（RTT 控制块、BIN 基址）：**一律按十六进制**，`0x` 可省，可用 `_` 分组；空 = null（自动 / 默认）。
 *
 * 超过 8 位且全是 0-9 的裸数字判为非法：32 位芯片没有这么长的地址，它多半是十进制
 * （旧版本「烧录并运行」曾把地址以十进制写回这里），猜错会读到完全无关的内存。
 * 64 位目标确有需要时写上 `0x` 即可。
 */
export function parseHexAddress(raw: string): Parsed<number | null> {
  const s = raw.trim();
  if (!s) return { ok: true, value: null };
  const m = /^(0x)?([0-9a-f]+(?:_[0-9a-f]+)*)$/i.exec(s);
  if (!m) return { ok: false };
  const digits = m[2].replaceAll("_", "");
  if (!m[1] && digits.length > 8 && /^\d+$/.test(digits)) return { ok: false };
  const value = parseInt(digits, 16);
  return Number.isSafeInteger(value) ? { ok: true, value } : { ok: false };
}

/** 与 parseHexAddress 互逆的展示形式 */
export function formatRttAddress(addr: number | null | undefined): string {
  return addr == null ? "" : `0x${addr.toString(16).toUpperCase().padStart(8, "0")}`;
}

export function defaultPort(kind: ConnKind): number {
  return kind === "ssh" ? 22 : kind === "telnet" ? 23 : 8888;
}

/** 端口输入：空 = 该类型的默认端口 */
export function parsePort(raw: string, kind: ConnKind): Parsed<number> {
  const s = raw.trim();
  if (!s) return { ok: true, value: defaultPort(kind) };
  const n = Number(s);
  return /^\d+$/.test(s) && n >= 1 && n <= 65535 ? { ok: true, value: n } : { ok: false };
}

/** 波特率输入：没有默认值可退，空也算填错 */
export function parseBaud(raw: string): Parsed<number> {
  const s = raw.trim();
  const n = Number(s);
  return /^\d+$/.test(s) && n >= 1 && n <= 0xffffffff ? { ok: true, value: n } : { ok: false };
}

/** 切换连接类型后端口框应显示的值：用户自己填的（含恢复出来的）原样保留，否则换成新类型的默认值 */
export function portAfterKindSwitch(current: string, isUserValue: boolean, next: ConnKind): string {
  return isUserValue && current.trim() ? current : String(defaultPort(next));
}

/**
 * 恢复出来的端口是不是用户自己填的。
 * `flag` 为快照里的标记；旧快照没有它（undefined），此时「不等于该类型默认值」即视为用户填的。
 */
export function isUserPort(value: string, kind: ConnKind, flag: string | undefined): boolean {
  if (!value.trim()) return false;
  return flag === undefined ? value.trim() !== String(defaultPort(kind)) : flag === "1";
}

const hex4 = (n: number) => n.toString(16).padStart(4, "0");

/** USB 设备在下拉与快照里的键："vid:pid[:序列号]" */
export function usbDeviceKey(d: Pick<UsbDeviceInfo, "vid" | "pid" | "serial">): string {
  return `${hex4(d.vid)}:${hex4(d.pid)}${d.serial ? `:${d.serial}` : ""}`;
}

/** HID 设备的键：在上面之后加 "|接口号,usage page,usage"，区分复合设备的各个部分 */
export function hidDeviceKey(d: HidDeviceInfo): string {
  return `${usbDeviceKey(d)}|${d.interface_number},${hex4(d.usage_page)},${hex4(d.usage)}`;
}

/** 由键还原出连接参数；旧版本保存的键没有接口 / usage（USB 键还没有序列号），对应项为 null */
export function parseDeviceKey(key: string) {
  const m = /^(.*)\|(-?\d+),([0-9a-f]{4}),([0-9a-f]{4})$/.exec(key);
  const [vid, pid, ...sn] = (m ? m[1] : key).split(":");
  return {
    vid: parseInt(vid ?? "", 16) || 0,
    pid: parseInt(pid ?? "", 16) || 0,
    serial: sn.join(":") || null, // 序列号里可能有冒号
    interface: m ? Number(m[2]) : null,
    usage_page: m ? parseInt(m[3], 16) : null,
    usage: m ? parseInt(m[4], 16) : null,
  };
}

/** 快照里的键对应现在列表里的哪一项：旧键取第一个相符的（与旧版本实际连接的一致），没有则原样返回 */
export function matchDeviceKey(saved: string, keys: string[]): string {
  if (!saved || keys.includes(saved)) return saved;
  return keys.find((k) => k.startsWith(`${saved}|`) || k.startsWith(`${saved}:`)) ?? saved;
}

/** HID 连接参数 */
export function hidConfig(key: string, report_id: number, strip_report_id: boolean): ConnConfig {
  return { type: "hid", ...parseDeviceKey(key), report_id, strip_report_id };
}
