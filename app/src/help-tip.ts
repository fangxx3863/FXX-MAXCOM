// 统一的「?」悬停帮助提示：全局共用一个浮层挂在 body 下（position: fixed），
// 不会被卡片 overflow / 窄列裁切，也不随标签页克隆重复创建浮层节点。
import { icon, iconEl } from "./icons";

function escAttr(s: string): string {
  return s
    .replaceAll("&", "&amp;")
    .replaceAll('"', "&quot;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;");
}

/** 模板字符串用：生成一个带悬停提示的「?」图标占位（无需额外绑定事件） */
export function helpTip(text: string): string {
  const safe = escAttr(text);
  return `<span class="help-tip" tabindex="0" role="button" data-tip="${safe}" aria-label="${safe}">${icon("help")}</span>`;
}

/** DOM 拼装用：生成一个带悬停提示的「?」图标元素 */
export function helpTipEl(text: string): HTMLSpanElement {
  const el = document.createElement("span");
  el.className = "help-tip";
  el.tabIndex = 0;
  el.setAttribute("role", "button");
  el.dataset.tip = text;
  el.setAttribute("aria-label", text);
  el.append(iconEl("help"));
  return el;
}

let wired = false;

/** 装配全局悬停 / 聚焦 / 触控点击事件（在 main.ts 启动时调用一次） */
export function wireHelpTips(): void {
  if (wired) return;
  wired = true;

  const pop = document.createElement("div");
  pop.className = "help-popover hidden";
  pop.setAttribute("role", "tooltip");
  document.body.append(pop);

  let active: HTMLElement | null = null;
  let pinned = false;

  const hide = () => {
    active?.classList.remove("active");
    active = null;
    pinned = false;
    pop.classList.remove("open");
    pop.classList.add("hidden");
  };

  const show = (trigger: HTMLElement) => {
    const text = trigger.dataset.tip?.trim();
    if (!text) return;
    if (active && active !== trigger) active.classList.remove("active");
    active = trigger;
    trigger.classList.add("active");
    pop.textContent = text;
    pop.classList.remove("hidden");
    const tr = trigger.getBoundingClientRect();
    const pr = pop.getBoundingClientRect();
    const margin = 8;
    const gap = 6;
    let left = tr.left + tr.width / 2 - pr.width / 2;
    left = Math.max(margin, Math.min(left, window.innerWidth - pr.width - margin));
    let top = tr.top - pr.height - gap;
    if (top < margin) top = tr.bottom + gap;
    pop.style.left = `${Math.round(left)}px`;
    pop.style.top = `${Math.round(top)}px`;
    pop.classList.add("open");
  };

  const findTrigger = (target: EventTarget | null): HTMLElement | null =>
    target instanceof Element ? target.closest<HTMLElement>(".help-tip[data-tip]") : null;

  document.addEventListener("pointerover", (e) => {
    if (e.pointerType === "touch") return;
    const trigger = findTrigger(e.target);
    if (trigger && trigger !== active) {
      pinned = false;
      show(trigger);
    }
  });

  document.addEventListener("pointerout", (e) => {
    if (e.pointerType === "touch" || !active || pinned) return;
    const trigger = findTrigger(e.target);
    if (!trigger || trigger !== active) return;
    const next = findTrigger(e.relatedTarget);
    if (next === active) return;
    hide();
  });

  document.addEventListener("focusin", (e) => {
    const trigger = findTrigger(e.target);
    if (trigger) show(trigger);
  });

  document.addEventListener("focusout", (e) => {
    const trigger = findTrigger(e.target);
    if (trigger && trigger === active && !pinned) hide();
  });

  document.addEventListener("click", (e) => {
    const trigger = findTrigger(e.target);
    if (!trigger) {
      if (active) hide();
      return;
    }
    e.preventDefault();
    e.stopPropagation();
    if (active === trigger && pinned) hide();
    else {
      pinned = true;
      show(trigger);
    }
  });

  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && active) hide();
    else if ((e.key === "Enter" || e.key === " ") && active && findTrigger(e.target) === active) {
      e.preventDefault();
      if (pinned) hide();
      else pinned = true;
    }
  });

  document.addEventListener("scroll", () => { if (active) hide(); }, true);
  window.addEventListener("resize", () => { if (active) hide(); });
}
