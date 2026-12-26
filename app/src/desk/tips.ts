// 轻提示：贴在数据区的顶边或底边，4 秒收起。带动作的（撤销）留 8 秒，不会被后来的普通提示顶掉。
import { t } from "../i18n";

export interface TipOpts {
  err?: boolean;
  act?: [string, () => void];
  ms?: number;
}

/** box：会话里的 .tips 锚点。返回收起函数 */
export function tip(box: HTMLElement, text: string, o: TipOpts = {}): () => void {
  const el = document.createElement("div");
  el.className = `tip${o.err ? " err" : ""}${o.act ? " act" : ""}`;
  el.setAttribute("role", "status");
  const words = document.createElement("span");
  words.textContent = text;
  words.title = text;
  el.append(words);
  const close = () => {
    window.clearTimeout(timer);
    el.remove();
  };
  if (o.act) {
    const [label, run] = o.act;
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = label;
    b.addEventListener("click", () => {
      close();
      run();
    });
    el.append(b);
  } else {
    for (const old of [...box.querySelectorAll(".tip:not(.act)")]) old.remove();
  }
  while (box.childElementCount > 2) box.lastElementChild!.remove();
  box.prepend(el);
  const timer = window.setTimeout(close, o.ms ?? 4000);
  return close;
}

/** 做完了、8 秒内可以反悔的事 */
export const undoTip = (box: HTMLElement, text: string, undo: () => void) => tip(box, text, { ms: 8000, act: [t("desk.undo"), undo] });
