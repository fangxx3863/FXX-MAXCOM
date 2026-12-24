/**
 * 读数字框：空 / 非数字取 fallback，超出 min / max 属性的收回到边界，并把结果写回框里。
 * type=number 的 min / max 只影响微调按钮，手输的越界值照样能读到 —— 不写回就会「显示 999、按 28 生效」。
 */
export function clampInput(el: HTMLInputElement, fallback: number, integer = true): number {
  let v = el.value.trim() === "" ? NaN : Number(el.value);
  if (!Number.isFinite(v)) v = fallback;
  if (integer) v = Math.trunc(v);
  if (el.max !== "") v = Math.min(v, Number(el.max));
  if (el.min !== "") v = Math.max(v, Number(el.min));
  if (el.value !== String(v)) el.value = String(v);
  return v;
}
