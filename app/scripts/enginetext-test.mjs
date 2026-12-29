// 回归：引擎返回的中文错误在英文界面要翻译，中文界面一字不改（src/enginetext.ts）。
// 句子直接从 Rust 源码里取，因此引擎改了措辞或加了新错误，这里会把没收录的列出来。
// 只提示不算失败：没收录的句子照原样显示，不影响使用。逐字断言的是下面 CASES 里的代表句。
import { readFileSync, readdirSync, writeFileSync, mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { buildSync } from "esbuild";

const store = { "maxcom.lang": "en" };
globalThis.localStorage = { getItem: (k) => store[k] ?? null, setItem: (k, v) => (store[k] = v) };
const dir = mkdtempSync(join(tmpdir(), "enginetext-"));
writeFileSync(join(dir, "in.ts"), `export * from ${JSON.stringify(join(process.cwd(), "src/enginetext.ts"))}; export { t } from ${JSON.stringify(join(process.cwd(), "src/i18n.ts"))};`);
buildSync({ entryPoints: [join(dir, "in.ts")], bundle: true, format: "esm", platform: "node", outfile: join(dir, "out.mjs"), logLevel: "error" });
const { engineText, labelText, t } = await import(`file://${join(dir, "out.mjs")}`);

let pass = 0, fail = 0;
const check = (name, got, want) => {
  if (got === want) return pass++;
  fail++;
  console.error(`✗ ${name}\n    got:  ${got}\n    want: ${want}`);
};
const CJK = /[\u3000-\u303f\u4e00-\u9fff\uff00-\uffef]/;

const CASES = [
  ["未连接", "Not connected"],
  ["未连接（自动重连中）", "Not connected (reconnecting)"],
  ["发送任务异常: JoinError", "Send task failed: JoinError"],
  ["写入失败: Permission denied (os error 13)", "Writing failed: Permission denied (os error 13)"],
  ["非法 hex: invalid digit found in string", "Invalid HEX: invalid digit found in string"],
  ["USB VID 无效（未选择设备）", "Invalid USB VID (no device selected)"],
  ['无法解析主机 "x.y": 没有可用地址', 'Cannot resolve host "x.y": no usable address'],
  ["10.0.0.1:22: 连接超时（5 秒无应答）", "10.0.0.1:22: connection timed out (no answer for 5 s)"],
  ["对端未接收数据（10s 无进展，已发出 4096/9000 字节）", "The peer did not accept data (no progress for 10s, 4096 of 9000 bytes sent)"],
  ["打开 HID 设备 1A86:7523 (SN 0001) 失败: denied", "Opening HID device 1A86:7523 (SN 0001) failed: denied"],
  ["HID 写入失败: io（负载可能超过设备报告长度；单报告设备 Report ID 应为 0x00）", "HID write failed: io (the payload may exceed the device's report length; single-report devices use Report ID 0x00)"],
  ["打开 IN 端点 81: busy", "Opening IN endpoint 81 failed: busy"],
  ["RTT up 通道 3 不存在（目标已配置的 up 通道: [0, 1]）", "RTT up channel 3 does not exist (configured on the target: [0, 1])"],
  ["SSH 私钥读取失败，请检查文件和口令", "Cannot load the SSH private key. Check the file and passphrase"],
  ["SSH 认证失败: 私钥 id_rsa 被拒绝（可指定私钥并输入口令）", "SSH authentication failed: private key id_rsa was rejected (you can specify a private key and passphrase)"],
  ["SSH 映射本地端口重复: 8080", "Duplicate local SSH port: 8080"],
  ["SSH 认证失败: 私钥 id_rsa 被拒绝（已尝试密码/常用私钥；如需 SSH Agent 或 passphrase 私钥请补充 UI）", "SSH authentication failed: private key id_rsa was rejected (tried the password and the usual private keys; SSH agent and passphrase-protected keys are not supported)"],
  ["未找到设备 1209:0001 SN B9（请检查连接；WinUSB 类设备需装 WinUSB/libusb 驱动）", "Device 1209:0001 SN B9 not found (check the cable; WinUSB devices need the WinUSB/libusb driver)"],
  ["发现多个 RTT 控制块：正在使用 0x20000100，另有 0x20004000、0x20008000；输出不对的话，请在「RTT 地址」里指定", "Several RTT control blocks found: using 0x20000100, others: 0x20004000, 0x20008000; if the output is wrong, enter the address under RTT address"],
  ["HID 句柄锁已污染", "Internal error: HID handle lock poisoned"],
  ["端口 8765：Address in use", "Port 8765: Address in use"],
  ["cannot open /home/电机/a.bin", "cannot open /home/电机/a.bin"],
];
for (const [zh, en] of CASES) check(zh, engineText(zh), en);
check("连接标签：串口", labelText("串口 COM3 @ 115200"), "Serial COM3 @ 115200");
check("连接标签：RTT 自动", labelText("RTT(自动)#0"), "RTT(auto)#0");
check("连接标签：其余原样", labelText("SSH u@h:22"), "SSH u@h:22");
check("t() 的 {e} 自动翻译", t("log.send.error", { e: "未连接" }), "Send failed: Not connected");
check("t() 不把参数里的 $& 当替换模式", t("log.file.done", { name: "a$&b$1.bin", size: 1 }).includes("a$&b$1.bin"), true);
store["maxcom.lang"] = "zh";
for (const [zh] of CASES) check(`中文界面不改：${zh}`, engineText(zh), zh);
check("中文界面标签不改", labelText("串口 COM3 @ 115200"), "串口 COM3 @ 115200");
store["maxcom.lang"] = "en";

// ── 源码扫描 ──
const walk = (d) => readdirSync(d, { withFileTypes: true }).flatMap((f) => (f.isDirectory() ? walk(join(d, f.name)) : f.name.endsWith(".rs") ? [join(d, f.name)] : []));
const missing = new Set();
let scanned = 0;
for (const f of [...walk("../crates/maxcom-engine/src"), ...walk("../crates/maxcom-core/src/modem"), "src-tauri/src/commands.rs", "src-tauri/src/mcp.rs"]) {
  const src = readFileSync(f, "utf8").split(/#\[cfg\(test\)\]\s*\n\s*mod /)[0]
    .replace(/^\s*\/\/.*$/gm, "")
    .replace(/\b(eprintln|println|log::\w+)!\([\s\S]*?\);/g, "");
  for (const m of src.matchAll(/"((?:[^"\\\n]|\\[\s\S])*)"/g)) {
    const s = m[1].replace(/\\\n\s*/g, "").replace(/\\"/g, '"');
    if (!CJK.test(s) || /^串口 \{port\}|^RTT\(自动\)/.test(s)) continue; // 连接标签走 labelText
    scanned++;
    const sample = s.replace(/\{[^{}]*\}/g, "7");
    if (CJK.test(engineText(sample))) missing.add(`${f}: ${s} → ${engineText(sample)}`);
  }
}
for (const m of missing) console.log(`! 引擎文案没有英文：${m}`);
console.log(`\n${pass} passed, ${fail} failed（扫描引擎文案 ${scanned} 条，未收录 ${missing.size} 条）`);
process.exit(fail ? 1 : 0);
