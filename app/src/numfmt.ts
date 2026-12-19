// 统计页数值显示格式：纯函数层（无 DOM / 无 i18n / 无 localStorage）。
// 统计表与设置页预览共用这一份实现，回归脚本（scripts/numfmt-test.mjs）打包本文件后跑断言。
//
// 为什么需要它：早先表格用 toPrecision(6) —— 那是「6 位有效数字」，小数位会随量级漂移
// （149.976 只剩 3 位小数、4.5e6 干脆变 0 位），同一列小数点根本没法对齐；而一律 toFixed(4)
// 又会把 6.6e-9 抹成 0.0000（信息全丢）、把 4.5e6 写成 4506140.0000（假精度 + 列宽翻倍）。
// 折中：默认「自适应」，另给固定小数位 / 固定有效位数 / 科学计数法三档，由用户在设置页选。

/** 显示模式：auto 自适应 / decimal 固定小数位 / significant 固定有效位数 / sci 科学计数法 */
export type NumFmtMode = "auto" | "decimal" | "significant" | "sci";

/**
 * 每种模式各自的位数。
 * 分开存而不是共用一个数：小数位、有效位数、尾数小数位是三种不同量纲，
 * 共用一份会让「切回上一档」把用户调好的值悄悄改掉（4 位小数 ≠ 4 位有效数字）。
 */
export type NumFmtDigits = Record<NumFmtMode, number>;

export interface NumFmt {
  mode: NumFmtMode;
  digits: NumFmtDigits;
}

export const NUM_FMT_MODES: readonly NumFmtMode[] = ["auto", "decimal", "significant", "sci"];

/** 各模式位数的合法区间。auto 不接受调参（内部固定 4 位小数 + 超量级科学计数法） */
export const NUM_FMT_LIMITS: Record<NumFmtMode, { min: number; max: number }> = {
  auto: { min: 4, max: 4 },
  decimal: { min: 0, max: 10 },
  // 7 位有效数字 = 万用表「6 位半」的 7 位显示（149.9760）
  significant: { min: 1, max: 10 },
  // 科学计数法：尾数保留几位小数（1.50e+2 即 2 位）
  sci: { min: 0, max: 10 },
};

export const DEFAULT_NUM_FMT: NumFmt = {
  mode: "auto",
  digits: { auto: 4, decimal: 4, significant: 7, sci: 4 },
};

/** localStorage 里的值可能是旧版本/手改的脏数据，判断前先用它 */
export function isNumFmtMode(v: unknown): v is NumFmtMode {
  return typeof v === "string" && (NUM_FMT_MODES as readonly string[]).includes(v);
}

/** 把任意输入收敛到该模式的合法位数（取整；非法则回默认） */
export function clampDigits(mode: NumFmtMode, d: unknown): number {
  const lim = NUM_FMT_LIMITS[mode];
  const n = Math.round(Number(d));
  if (!Number.isFinite(n)) return DEFAULT_NUM_FMT.digits[mode];
  return Math.min(lim.max, Math.max(lim.min, n));
}

/** 容错解析：缺字段补默认、越界收敛、模式未知回 auto（loadSettings 用） */
export function normalizeNumFmt(raw: unknown): NumFmt {
  const r = (raw ?? {}) as { mode?: unknown; digits?: Record<string, unknown> | null };
  const mode = isNumFmtMode(r.mode) ? r.mode : DEFAULT_NUM_FMT.mode;
  const src = r.digits && typeof r.digits === "object" ? r.digits : {};
  const digits = { ...DEFAULT_NUM_FMT.digits };
  for (const m of NUM_FMT_MODES) digits[m] = clampDigits(m, src[m]);
  return { mode, digits };
}

/**
 * 按当前格式渲染一个数。
 * 非有限值（NaN / ±Inf）统一显示 "—"：统计表里没有样本时后端会给 null，不该显示 NaN。
 */
export function formatNumber(v: number, f: NumFmt = DEFAULT_NUM_FMT): string {
  if (!Number.isFinite(v)) return "—";
  const mode = isNumFmtMode(f?.mode) ? f.mode : DEFAULT_NUM_FMT.mode;
  const d = clampDigits(mode, f?.digits?.[mode]);
  let s: string;
  switch (mode) {
    case "decimal":
      s = v.toFixed(d);
      break;
    case "significant":
      // toPrecision 在量级超出位数时会自己转科学计数法（4506140 保留 6 位 → 4.50614e+6），
      // 这是想要的行为：有效位就是「总位数」，不该为了排版牺牲精度。
      s = v.toPrecision(d);
      break;
    case "sci":
      s = v.toExponential(d);
      break;
    default: {
      // 自适应：常规量级 4 位小数（列对齐），超出 [1e-3, 1e6) 退回科学计数法（不丢信息、不假精度）
      const a = Math.abs(v);
      s = a !== 0 && (a < 1e-3 || a >= 1e6) ? v.toExponential(4) : v.toFixed(4);
    }
  }
  // 四舍五入到零时抹掉负号："-0.0000" 看着像欠了什么，其实它就是 0
  if (s.startsWith("-") && Number(s) === 0) s = s.slice(1);
  return s;
}
