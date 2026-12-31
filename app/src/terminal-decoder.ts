// xterm 对 Uint8Array 固定按 UTF-8 解码。仅在显示端转成字符串，协议页仍收到原始字节。
import { t } from "./i18n";

export function receiveEncodings() {
  return [
    { value: "auto", label: t("encoding.auto") },
    { value: "utf-8", label: "UTF-8" },
    { value: "gbk", label: "GBK" },
    { value: "gb2312", label: "GB2312" },
    { value: "latin-1", label: "Latin-1" },
  ];
}

// 返回完整 UTF-8 前缀的终点。非法序列返回 -1，分包残尾最多留 3 字节。
// 用字节检查避免收到大量 GBK 短行时逐行抛出解码异常。
function utf8End(data: Uint8Array, start: number, end: number): number {
  for (let i = start; i < end; i++) {
    const lead = data[i];
    if (lead < 0x80) continue;
    if (lead < 0xc2 || lead > 0xf4) return -1;
    const width = lead < 0xe0 ? 2 : lead < 0xf0 ? 3 : 4;
    // 排除过长编码、代理项和大于 U+10FFFF 的码点。
    const min = lead === 0xe0 ? 0xa0 : lead === 0xf0 ? 0x90 : 0x80;
    const max = lead === 0xed ? 0x9f : lead === 0xf4 ? 0x8f : 0xbf;
    for (let j = 1; j < width; j++) {
      if (i + j === end) return i;
      const b = data[i + j];
      if (j === 1 ? b < min || b > max : (b & 0xc0) !== 0x80) return -1;
    }
    i += width - 1;
  }
  return end;
}

// 每个窗口、每个会话各持一份。弹窗和主窗可能在不同的接收位置丢包。
export class TerminalDecoder {
  private decoder?: TextDecoder;
  private tail?: Uint8Array;
  private gbkLine = false;

  constructor(readonly encoding = "auto") {}

  reset() {
    this.decoder = undefined;
    this.tail = undefined;
    this.gbkLine = false;
  }

  decode(bytes: Uint8Array): string {
    if (this.encoding === "latin-1") {
      // Web 的 latin1 标签实际为 Windows-1252，按字节映射以与引擎的 ISO-8859-1 一致。
      let text = "";
      for (let i = 0; i < bytes.length; i += 8192) {
        text += String.fromCharCode(...bytes.subarray(i, i + 8192));
      }
      return text;
    }
    if (this.encoding !== "auto") {
      const label = this.encoding === "gbk" || this.encoding === "gb2312" ? "gbk" : "utf-8";
      this.decoder ??= new TextDecoder(label);
      return this.decoder.decode(bytes, { stream: true });
    }

    if (this.tail) {
      const joined = new Uint8Array(this.tail.length + bytes.length);
      joined.set(this.tail);
      joined.set(bytes, this.tail.length);
      this.tail = undefined;
      bytes = joined;
    }

    // 交互提示符不能等换行。优先 UTF-8，确认不合法后用 GBK 处理当前行，
    // CR/LF 后重新判定，另一行的 UTF-8 不会被前一行的 GBK 带偏。
    let text = "";
    let start = 0;
    let run = 0;
    let gbk = this.gbkLine;
    let end = bytes.length;
    for (let i = 0; start < end && i <= end; i++) {
      const last = i === end;
      if (!last && bytes[i] !== 10 && bytes[i] !== 13) continue;
      const next = last ? i : i + 1;
      const limit = this.gbkLine ? -1 : utf8End(bytes, start, next);
      // 连续相同编码的行一次解码，避免高吞吐时为每一行分配字符串。
      if (gbk !== (limit < 0)) {
        text += this.decodeRun(bytes.subarray(run, start), gbk, false);
        run = start;
        gbk = limit < 0;
      }
      if (limit >= 0 && limit < next) {
        this.tail = bytes.slice(limit);
        end = limit;
      }
      this.gbkLine = gbk && last;
      start = next;
    }
    return text + this.decodeRun(bytes.subarray(run, end), gbk, this.gbkLine);
  }

  private decodeRun(bytes: Uint8Array, gbk: boolean, stream: boolean) {
    if (!gbk) return utf8.decode(bytes);
    this.decoder ??= new TextDecoder("gbk");
    return this.decoder.decode(bytes, { stream });
  }
}

// 每次只解完整前缀，无跨调用状态。
const utf8 = new TextDecoder("utf-8", { ignoreBOM: true });
