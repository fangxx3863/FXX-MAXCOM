// Modbus RTU 纯逻辑：帧构造 / 帧解析 / CRC16 / 响应累积器。
// 独立于 Tauri 与 DOM（纯函数），可在浏览器演示模式与桌面端复用。
// 参考 MODBUS 调试助手（V1.0）：01/02/03/04 读，05/06/0x10 写，任意指令 HEX/CRC 发送。
//
// Modbus RTU 帧 = [从站地址][功能码][数据…][CRC16 低字节][CRC16 高字节]（CRC 小端）。

/** 请求功能码（8 位） */
export type ModbusFunc = 1 | 2 | 3 | 4 | 5 | 6 | 0x10;

export interface ReadBits {
  kind: "bits";
  addr: number;
  /** 原始功能码（无 0x80） */
  func: number;
  byteCount: number;
  /** 原始数据字节（未解位） */
  data: number[];
  /** 解出的位（0/1），长度 = byteCount*8 */
  bits: number[];
}

export interface ReadRegs {
  kind: "regs";
  addr: number;
  func: number;
  byteCount: number;
  /** 寄存器值（大端，u16） */
  values: number[];
}

export interface WriteEcho {
  kind: "write";
  addr: number;
  func: number;
  /** 起始地址（线圈/寄存器） */
  address: number;
  /** 05/06 写入的值；0x10 回显无 value */
  value?: number;
  /** 0x10 写入的寄存器个数 */
  count?: number;
}

export interface Exception {
  kind: "exception";
  addr: number;
  /** 响应功能码（已去除 0x80） */
  func: number;
  code: number;
}

export type ModbusResponse = ReadBits | ReadRegs | WriteEcho | Exception;

/** Modbus CRC16：init 0xFFFF，poly 0xA001（反射）。返回 16 位 CRC 值。 */
export function crc16(data: Uint8Array): number {
  let crc = 0xffff;
  for (let i = 0; i < data.length; i++) {
    crc ^= data[i];
    for (let j = 0; j < 8; j++) {
      if (crc & 1) crc = (crc >> 1) ^ 0xa001;
      else crc >>= 1;
    }
  }
  return crc & 0xffff;
}

/** 在无校验数据末尾追加 CRC16（低字节在前），返回完整帧。 */
export function appendCrc(data: Uint8Array): Uint8Array {
  const c = crc16(data);
  const out = new Uint8Array(data.length + 2);
  out.set(data);
  out[data.length] = c & 0xff;
  out[data.length + 1] = (c >> 8) & 0xff;
  return out;
}

let u8 = (n: number): number => n & 0xff;
const u16hi = (n: number): number => ((n >> 8) & 0xff);
const u16lo = (n: number): number => (n & 0xff);

/** 读功能码 01/02/03/04：读线圈/离散输入/保持/输入寄存器。 */
export function buildRead(slave: number, func: 1 | 2 | 3 | 4, start: number, count: number): Uint8Array {
  return appendCrc(Uint8Array.from([u8(slave), func, u16hi(start), u16lo(start), u16hi(count), u16lo(count)]));
}

/** 05 写单个线圈：value 为布尔，编码为 0xFF00/0x0000。 */
export function buildWriteCoil(slave: number, addr: number, on: boolean): Uint8Array {
  const v = on ? 0xff00 : 0x0000;
  return appendCrc(Uint8Array.from([u8(slave), 0x05, u16hi(addr), u16lo(addr), u16hi(v), u16lo(v)]));
}

/** 06 写单个保持寄存器。 */
export function buildWriteReg(slave: number, addr: number, value: number): Uint8Array {
  return appendCrc(Uint8Array.from([u8(slave), 0x06, u16hi(addr), u16lo(addr), u16hi(value), u16lo(value)]));
}

/** 0x10 写多个保持寄存器：values 为寄存器 u16 数组。 */
export function buildWriteMulti(slave: number, start: number, values: number[]): Uint8Array {
  const n = values.length;
  const bc = n * 2;
  const out = [u8(slave), 0x10, u16hi(start), u16lo(start), u16hi(n), u16lo(n), bc];
  for (const v of values) out.push(u16hi(v), u16lo(v));
  return appendCrc(Uint8Array.from(out));
}

/** 校验一帧（含 CRC）是否有效。 */
export function verifyFrame(frame: Uint8Array): boolean {
  if (frame.length < 4) return false;
  const crc = frame[frame.length - 2] | (frame[frame.length - 1] << 8);
  return crc16(frame.subarray(0, frame.length - 2)) === crc;
}

/** 解析一帧（须先 verifyFrame 通过；未通过会抛错）。 */
export function parseFrame(frame: Uint8Array): ModbusResponse {
  if (!verifyFrame(frame)) throw new Error("bad crc");
  const addr = frame[0];
  const rawFunc = frame[1];
  // 异常响应：func|0x80
  if (rawFunc & 0x80) {
    return { kind: "exception", addr, func: rawFunc & 0x7f, code: frame[2] };
  }
  if (rawFunc >= 1 && rawFunc <= 4) {
    const byteCount = frame[2];
    const d = frame.subarray(3, 3 + byteCount);
    if (rawFunc === 1 || rawFunc === 2) {
      const bits: number[] = [];
      for (const b of d) for (let i = 0; i < 8; i++) bits.push((b >> i) & 1);
      return { kind: "bits", addr, func: rawFunc, byteCount, data: [...d], bits };
    }
    const values: number[] = [];
    for (let i = 0; i + 1 < d.length; i += 2) values.push((d[i] << 8) | d[i + 1]);
    return { kind: "regs", addr, func: rawFunc, byteCount, values };
  }
  const a16 = (o: number) => (frame[o] << 8) | frame[o + 1];
  if (rawFunc === 5) {
    return { kind: "write", addr, func: 5, address: a16(2), value: a16(4) };
  }
  if (rawFunc === 6) {
    return { kind: "write", addr, func: 6, address: a16(2), value: a16(4) };
  }
  if (rawFunc === 0x10) {
    return { kind: "write", addr, func: 0x10, address: a16(2), count: a16(4) };
  }
  throw new Error(`unsupported func ${rawFunc}`);
}

/** 连续 hex（小端/大端无关，仅拼接）；去掉空白与 0x 前缀。 */
export function bytesToHex(bytes: Uint8Array): string {
  const parts: string[] = [];
  for (const b of bytes) parts.push(b.toString(16).padStart(2, "0"));
  return parts.join("").toUpperCase();
}

/** 空格分隔 hex（显示用）。 */
export function bytesToHexSpaced(bytes: Uint8Array): string {
  const parts: string[] = [];
  for (const b of bytes) parts.push(b.toString(16).padStart(2, "0"));
  return parts.join(" ").toUpperCase();
}

/** 解析 hex 字符串（允许空格 / 0x 前缀），返回字节数组；长度为奇数或混有非 hex 字符则抛错。 */
export function hexToBytes(input: string): Uint8Array {
  const clean = input.replace(/0x/gi, "").replace(/\s+/g, "");
  if (clean.length % 2 !== 0) throw new Error("odd hex length");
  if (/[^0-9a-f]/i.test(clean)) throw new Error("bad hex digit");
  const out = new Uint8Array(clean.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(clean.slice(i * 2, i * 2 + 2), 16);
  return out;
}

/** 把用户输入解析成非负整数：十进制或 0x 前缀；小数、负数、科学计数一律视为无效。 */
export function parseNum(text: string): number | null {
  const s = text.trim();
  return /^(0x[0-9a-f]+|\d+)$/i.test(s) ? Number(s) : null;
}

/** 单次请求的数量上限（Modbus 规范）：受 256 字节的 RTU 帧长约束。 */
export const MAX_READ_BITS = 2000;
export const MAX_READ_REGS = 125;
export const MAX_WRITE_REGS = 123;

/** 把一串寄存器值文本（空格/逗号分隔，可十六进制）解析成 u16 数组。 */
export function parseRegList(text: string): number[] {
  const toks = text.split(/[\s,;]+/).filter(Boolean);
  const values: number[] = [];
  for (const tok of toks) {
    const n = parseNum(tok);
    if (n === null || n > 0xffff) throw new Error(`bad register value: ${tok}`);
    values.push(n);
  }
  if (!values.length) throw new Error("no register value");
  return values;
}

/** 响应帧长度（按功能码推断；读类用 byteCount 在帧内取）。 */
export function responseLen(func: number, byteCount?: number): number {
  if (func & 0x80) return 5; // 异常：addr+func+code+crc2
  if (func >= 1 && func <= 4) return 3 + (byteCount ?? 0) + 2;
  return 8; // 05/06/0x10 回显
}

/** 待响应请求的特征：迟到的旧响应 / 其他从站的帧靠它排除。 */
export interface PendingReq {
  addr: number;
  func: number;
  /** 读：响应应有的数据字节数 */
  byteCount?: number;
  /** 写：响应应回显的地址 */
  address?: number;
}

/** 从请求帧取出匹配响应所需的特征。 */
export function pendingOf(req: Uint8Array): PendingReq {
  const [addr, func] = req;
  const count = (req[4] << 8) | req[5];
  if (func === 1 || func === 2) return { addr, func, byteCount: Math.ceil(count / 8) };
  if (func === 3 || func === 4) return { addr, func, byteCount: count * 2 };
  return { addr, func, address: (req[2] << 8) | req[3] };
}

/**
 * 响应累积器：接收原始字节 → 依据"待处理请求"提取一整帧并解析。
 * 与请求不符的帧（从站 / 长度 / 回显地址不同）跳过，继续找后面的。
 */
export class ModbusRx {
  private buf: number[] = [];
  private req: PendingReq | null = null;

  clearPending(): void {
    this.req = null;
  }
  /** 登记新请求。此前收到的字节不可能是它的响应，一并丢弃，否则超时后迟到的旧响应会顶替它 */
  setPending(req: PendingReq): void {
    this.buf = [];
    this.req = req;
  }
  get pending(): boolean {
    return this.req !== null;
  }
  /** 清空缓冲（用户点了清空） */
  clearBuf(): void {
    this.buf = [];
  }

  /** 喂入字节，返回本次解析出的一或多个响应帧。 */
  push(bytes: number[] | Uint8Array): ModbusResponse[] {
    const out: ModbusResponse[] = [];
    if (!this.req) return out;
    for (const b of bytes) this.buf.push(b);
    this.scan(this.req, out);
    return out;
  }

  private scan(req: PendingReq, out: ModbusResponse[]): void {
    const n = this.buf.length;
    for (let i = 0; i + 5 <= n; i++) {
      // 向 0 号（广播地址）读数是点对点查址的常见用法，从站以自己的地址应答
      if (req.addr !== 0 && this.buf[i] !== req.addr) continue;
      const f = this.buf[i + 1];
      const isException = f === (req.func | 0x80);
      if (!isException && f !== req.func) continue;
      if (!isException && req.byteCount !== undefined && this.buf[i + 2] !== req.byteCount) continue;
      if (!isException && req.address !== undefined && ((this.buf[i + 2] << 8) | this.buf[i + 3]) !== req.address) continue;
      const len = responseLen(f, req.byteCount);
      if (i + len > n) continue; // 数据不足：继续看后面的偏移，等待更多数据
      const frame = Uint8Array.from(this.buf.slice(i, i + len));
      if (!verifyFrame(frame)) continue; // 坏帧，跳到下一个偏移
      out.push(parseFrame(frame));
      this.buf = [];
      this.req = null;
      return;
    }
    // 未找到有效帧：防止缓冲无限增长，超限丢最旧
    if (this.buf.length > 512) this.buf.splice(0, this.buf.length - 512);
  }
}
