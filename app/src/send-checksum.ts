// 收发区只负责选用工具页预设、确定校验范围和输出字节序，算法共用同一份实现。
import { bytesHex, compute, CRC_VARIANTS, parseHex, utf8Encode, type ChecksumAlgo } from "./tools-checksum";

interface SendChecksum {
  value: string;
  label: string;
  algo: ChecksumAlgo;
  width: number;
}

export const SEND_CHECKSUMS: SendChecksum[] = [
  ...CRC_VARIANTS.map(({ id, label, params }) => ({ value: id, label, algo: "crc" as const, width: params.width })),
  ...(["checksum", "xor"] as const).flatMap((algo) =>
    [8, 16, 24, 32].map((width) => ({ value: algo + width, label: algo.toUpperCase() + "-" + width, algo, width })),
  ),
  { value: "md5", label: "MD5", algo: "md5", width: 128 },
  { value: "sha1", label: "SHA-1", algo: "sha1", width: 160 },
  { value: "sha256", label: "SHA-256", algo: "sha256", width: 256 },
];

/** 组装为单个 HEX 负载。校验只覆盖正文，自动换行仍由发送引擎在最后追加。 */
export function checkedHex(content: string, hex: boolean, option: SendChecksum, little: boolean): string | null {
  // 发送引擎的 HEX 只允许数字对和空白，不能让工具页宽松的分隔符语法改变发送内容。
  if (hex && /[^0-9a-fA-F\s]/.test(content)) return null;
  const data = hex ? parseHex(content) : utf8Encode(content);
  if (!data?.length) return null;
  const tail = compute(option.algo, data, option.value, option.width).bytes;
  return bytesHex(data) + bytesHex(little ? tail.reverse() : tail);
}
