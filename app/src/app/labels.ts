// 标签、状态栏和设备列表共用的显示规则。
import { t } from "../i18n";
import type { ConnPhase, ConnState, HidDeviceInfo, PortInfo, UsbDeviceInfo } from "../types";
import type { PortNameMode } from "./settings-store";

/** 改按钮文字但保留图标：带 .btn-label 的按钮，图标与文字是兄弟元素 */
export function setBtnLabel(btn: HTMLElement, text: string): void {
  (btn.querySelector<HTMLElement>(".btn-label") ?? btn).textContent = text;
}

export function fmtBytes(n: number): string {
  if (n >= 1024 * 1024) return `${(n / 1024 / 1024).toFixed(2)} MB`;
  if (n >= 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${n} B`;
}

/** 串口设备短名：Windows 保留 COMx，Linux/macOS 只显示 ttyUSB/ttyACM/cu.* 等 */
export function shortPortName(device: string): string {
  const base = device.replace(/\\/g, "/").split("/").pop() ?? device;
  const m = base.match(/(tty(?:USB|ACM|AMA|S|O|LP|THS|XR)?\d+|cu\.[A-Za-z0-9._-]+|COM\d+)/i);
  return m ? m[0] : base;
}

/** 仅替换显示文字。设备标识、重连和发送始终用原始 device。 */
export function formatPortLabel(p: PortInfo, mode: PortNameMode): string {
  const dev = shortPortName(p.device);
  const system = (p.description || "").trim();
  const product = p.usb_product?.trim();
  // 系统标志覆盖 Windows 本地化的通用驱动。另兼容仅提供名称的枚举结果。
  const generic = !system || p.system_generic || system.toLowerCase() === dev.toLowerCase() ||
    /^USB\s*(?:Serial (?:Device|Port)|串行设备|串列裝置|序列裝置|串口)(?:\s*[(（]COM\d+[)）])?$/i.test(system);
  const desc = product && (mode === "product" || (mode === "auto" && generic)) ? product : system;
  if (!desc) return dev;
  // COM1 与 COM10 不能按子串去重。
  const hasPort = /^COM\d+$/i.test(dev)
    ? new RegExp("\\b" + dev + "\\b", "i").test(desc)
    : desc.toLowerCase().includes(dev.toLowerCase());
  if (hasPort) return desc;
  return `${dev} | ${desc}`;
}

/** 状态栏/标签标题里的串口长路径也换成短名 */
export function displayLabel(label: string): string {
  return label.replace(/\/dev\/[^\s@]+/g, (m) => shortPortName(m));
}

/** 4 位十六进制数字（小写） */
export function hex4(n: number): string {
  return n.toString(16).padStart(4, "0").toLowerCase();
}

/** USB 设备下拉标签 */
export function usbDeviceLabel(d: UsbDeviceInfo): string {
  const label = d.product || d.manufacturer || "USB Device";
  const sn = d.serial ? ` [${d.serial}]` : "";
  return `${label} (${hex4(d.vid)}:${hex4(d.pid)})${sn}`;
}

/** HID 设备下拉标签 */
export function hidDeviceLabel(d: HidDeviceInfo): string {
  const label = d.product || d.manufacturer || "HID Device";
  const sn = d.serial ? ` [${d.serial}]` : "";
  // 复合设备有好几项同名，靠接口号与 usage 分辨
  const iface = d.interface_number >= 0 ? t("hid.iface", { n: String(d.interface_number) }) : "";
  const usage = d.usage_page ? `usage ${hex4(d.usage_page)}:${hex4(d.usage)}` : "";
  const part = [iface, usage].filter(Boolean).join(", ");
  return `${label}${sn}${part ? ` (${part})` : ""}`;
}

/** 指示灯样式 */
export type DotState = "listening" | "on" | "off" | "busy" | "err";

/**
 * 连接状态 → 指示灯样式。顶栏圆点与标签页圆点共用本函数，
 * 保证「同一会话在顶栏与标签上永远同一颜色」（此前会出现标签红、顶栏灰的不一致）。
 * - on：链路可用
 * - busy：连接中 / 自动重连中（脉冲）
 * - err：异常结束且不会自动恢复（红）
 * - off：未连接（灰）
 */
export function connDotState(connected: boolean, phase: ConnPhase | undefined, hasError: boolean): DotState {
  if (connected) return "on";
  if (phase === "connecting" || phase === "reconnecting") return "busy";
  if (phase === "failed" || hasError) return "err";
  return "off";
}

/** 旧后端没有 phase 时，主动核对和事件回调使用同一推断。 */
export function phaseOf(s: ConnState): ConnPhase {
  return s.phase ?? (s.connected ? "connected" : s.error ? "failed" : "disconnected");
}
