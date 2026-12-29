// 每个入口独立进程运行，避免 jsdom 的全局变量或 process.exit 相互影响。
// 默认限制同时启动的浏览器数量。MAXCOM_TEST_JOBS=1 可在相同测试集上串行复现。
import { spawn } from "node:child_process";
import { readdirSync } from "node:fs";
import { availableParallelism } from "node:os";

const jobs = Number(process.env.MAXCOM_TEST_JOBS ?? Math.min(4, availableParallelism()));
if (!Number.isSafeInteger(jobs) || jobs < 1) throw new Error("MAXCOM_TEST_JOBS 必须是正整数");

// 这些脚本导出共享同一浏览器和计数器的用例，单独运行只会空跑。
const suites = new Map([
  ["connect-race-test.mjs", ["ssh-settings-test.mjs", "tcp-server-test.mjs"]],
  ["device-list-test.mjs", ["port-name-test.mjs"]],
]);
const included = new Set([...suites.values()].flat());
const tests = readdirSync("scripts").filter((name) => name.endsWith("-test.mjs") && !included.has(name));
const queue = ["smoke.mjs", ...tests.sort()];
const workers = Math.min(jobs, queue.length);
const start = performance.now();
let passed = 0, failed = 0, skipped = 0;

function run(file) {
  return new Promise((resolve) => {
    const begin = performance.now();
    const child = spawn(process.execPath, [`scripts/${file}`], {
      stdio: ["ignore", "pipe", "pipe"], windowsHide: true,
    });
    // 按脚本缓冲，失败时保留 stdout 和 stderr，避免多进程输出相互穿插。
    let log = "";
    for (const stream of [child.stdout, child.stderr]) {
      stream.setEncoding("utf8").on("data", (text) => { log += text; });
    }
    child.on("error", (err) => { log += err.stack + "\n"; });
    child.once("close", (code, signal) => {
      const seconds = ((performance.now() - begin) / 1000).toFixed(2);
      const name = [file, ...(suites.get(file) ?? [])].join(" + ");
      const line = `${name}  ${seconds}s`;
      if (code !== 0) {
        failed++;
        console.error(`✗ ${line} (${signal ?? "exit " + code})\n${log.trimEnd()}`);
      } else if (log.includes("未找到可用浏览器，跳过")) {
        skipped++;
        console.warn(`⚠ ${line}\n${log.trimEnd()}`);
      } else {
        passed++;
        console.log(`✓ ${line}`);
      }
      resolve();
    });
  });
}

async function worker() {
  while (queue.length) await run(queue.shift());
}

console.log(`前端回归共 ${queue.length} 个入口，并发 ${workers}`);
await Promise.all(Array.from({ length: workers }, worker));
const seconds = ((performance.now() - start) / 1000).toFixed(2);
console.log(`\n结果: ${passed} 过, ${failed} 挂, ${skipped} 跳过，共 ${seconds}s`);
if (failed) process.exitCode = 1;
