// 前端回归：共用逻辑的测试两种界面各跑一遍，只属于某一种界面的只跑一遍。
//   node scripts/run-tests.mjs            全部
//   node scripts/run-tests.mjs find       名字里带 find 的
//   UI=old node scripts/find-test.mjs     单独跑某一个的旧界面
import { spawn } from "node:child_process";
import { cpus } from "node:os";
import { makeOldDist } from "./ui.mjs";

/** 两种界面都跑 */
const BOTH = [
  "smoke", "theme", "connform", "plot-interact", "find", "term-find", "log-echo", "connect-state", "ui-scale", "popup",
  "desktop-behavior", "mcp", "log-resize", "logview-tabswitch", "logview-select", "find-jump", "connect-race",
  "device-list", "tab-dispose", "capture", "logview-hex-rules", "protocol-view", "numfmt", "plot", "send",
];
/** 只看某一种界面的页面 */
const OLD_ONLY = ["popup-place", "explode", "explode-live", "log-small-window"];
const NEW_ONLY = ["desk", "desk-detail", "desk-layout"];
/** 不涉及界面 */
const ONCE = [
  "modbus", "tools", "tools-checksum", "tools-dom", "tools-baseline", "logview-lazy", "logview-tsmode", "logview-sticky",
  "log-dir", "enginetext", "logview-stick-bottom", "logview-truth", "logview-fuzz",
];

const only = process.argv[2]?.split(",");
const jobs = [
  ...BOTH.flatMap((n) => [[n, "new"], [n, "old"]]),
  ...OLD_ONLY.map((n) => [n, "old"]),
  ...NEW_ONLY.map((n) => [n, "new"]),
  ...ONCE.map((n) => [n, "new"]),
].filter(([n]) => !only || only.some((o) => n.includes(o)));

makeOldDist();
const file = (n) => `scripts/${n === "smoke" ? n : `${n}-test`}.mjs`;
const failed = [];
const run = ([name, ui]) =>
  new Promise((done) => {
    const t0 = Date.now();
    const p = spawn(process.execPath, [file(name)], { env: { ...process.env, UI: ui }, timeout: 180_000 });
    let out = "";
    p.stdout.on("data", (d) => (out += d));
    p.stderr.on("data", (d) => (out += d));
    p.on("close", (code) => {
      const label = `${name}${ui === "old" ? "（旧界面）" : ""}`;
      console.log(`${code !== 0 ? "✗" : "✓"} ${label}  ${((Date.now() - t0) / 1000).toFixed(1)}s`);
      if (code !== 0) {
        failed.push(label);
        console.log(out.split("\n").filter((l) => l.trim() && !/^\s*✓/.test(l)).slice(-60).join("\n"));
      }
      done();
    });
  });
const queue = [...jobs];
await Promise.all(
  Array.from({ length: Math.max(1, Math.min(4, cpus().length - 1)) }, async () => {
    for (let j; (j = queue.shift()); ) await run(j);
  }),
);
console.log(failed.length ? `\n${failed.length} / ${jobs.length} 项没过：${failed.join("、")}` : `\n${jobs.length} 项全过`);
process.exit(failed.length ? 1 : 0);
