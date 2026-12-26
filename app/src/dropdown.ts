// 自绘下拉组件：原生 <select> 的 option 弹层无法完全定制（系统高亮色/边框），
// 这里用 div 实现；editable 模式 = 可输入 + 候选过滤（波特率等场景）。

import { DESK } from "./skin";
import { viewH, viewW } from "./viewport";

export interface DropdownItem {
  value: string;
  label: string;
}

export interface DropdownHandle {
  el: HTMLElement;
  get value(): string;
  setValue(v: string): void;
  setItems(items: DropdownItem[]): void;
}

export interface DropdownOptions {
  items: DropdownItem[];
  value?: string;
  editable?: boolean;
  placeholder?: string;
  width?: number;
  onChange?: (v: string) => void;
}

let openDropdown: HTMLElement | null = null;
let openRoot: HTMLElement | null = null;
let placeOpen = () => {};

/** 收起当前展开的列表（切页面 / 切标签时列表还开着，就会飘在别的内容上） */
export function closeDropdown() {
  // 隐藏而非移除：remove 会让节点游离出 DOM，二次 open 操作的是游离节点 → 永远打不开
  if (openDropdown && openRoot) {
    openDropdown.classList.add("hidden");
    // 若弹层被 portal 到 body（爆炸视图 tile 内裁剪问题），还原回 .dd，避免游离孤儿节点
    if (openDropdown.parentElement !== openRoot) openRoot.appendChild(openDropdown);
    // 清掉 portal 时写入的内联定位，避免下次以非 portal 方式打开时残留 fixed/left/zIndex
    openDropdown.style.position = "";
    openDropdown.style.left = "";
    openDropdown.style.minWidth = "";
    openDropdown.style.zIndex = "";
    openDropdown.style.maxHeight = "";
  }
  openDropdown = null;
  openRoot = null;
}
// 点在 .dd 根或弹层内部都视为菜单内，不关闭。捕获阶段监听：不受别处 stopPropagation 影响
const onOutside = (e: Event) => {
  if (openDropdown && !openRoot?.contains(e.target as Node) && !openDropdown.contains(e.target as Node)) closeDropdown();
};
document.addEventListener("pointerdown", onOutside, true);
document.addEventListener("click", onOutside, true);
window.addEventListener(
  "keydown",
  (e) => {
    if (!openDropdown || (e.key !== "Escape" && e.key !== "Tab")) return;
    closeDropdown();
    if (e.key === "Tab") return; // 焦点照常移到下一项
    e.preventDefault();
    e.stopPropagation(); // 一次 Esc 只收列表，不顺带退出查找或爆炸视图
  },
  true,
);
window.addEventListener("resize", () => placeOpen());
// 所在的页面滚动时：弹层在 .dd 里就重新摆放（可用高度变了），移到外层的不会跟着走，收起
document.addEventListener(
  "scroll",
  (e) => {
    if (!openDropdown || !(e.target as Node).contains(openRoot)) return;
    const r = openRoot!.getBoundingClientRect();
    const range = clipRange(openRoot!);
    // 控件自己滚出了视野：列表没有依附的地方，收起。新界面的列表都在最外层，跟着控件挪
    if ((DESK || openDropdown.parentElement === openRoot) && r.bottom > range.top && r.top < range.bottom) placeOpen();
    else closeDropdown();
  },
  true,
);

/** 弹层留在 .dd 里时能露出来的上下范围：窗口与各层会裁剪的祖先取交集 */
function clipRange(root: HTMLElement): { top: number; bottom: number } {
  let top = 8;
  let bottom = viewH() - 8;
  for (let p = root.parentElement; p && p !== document.body; p = p.parentElement) {
    const cs = getComputedStyle(p);
    if (/^(visible)?$/.test(cs.overflowY)) continue; // 只要有一轴裁剪，另一轴的计算值就不会是 visible
    const r = p.getBoundingClientRect();
    top = Math.max(top, r.top);
    bottom = Math.min(bottom, r.bottom);
  }
  return { top, bottom };
}

export function createDropdown(opts: DropdownOptions): DropdownHandle {
  let items = [...opts.items];
  let value = opts.value ?? items[0]?.value ?? "";
  const root = document.createElement("div");
  root.className = "dd";
  if (opts.width) root.style.width = `${opts.width}px`;

  // 控件面：editable 用 input，否则按钮
  const face = document.createElement(opts.editable ? "input" : "button");
  if (face instanceof HTMLInputElement) {
    face.type = "text";
    face.className = "dd-face dd-input";
    face.value = value;
    face.placeholder = opts.placeholder ?? "";
    face.spellcheck = false;
  } else {
    face.type = "button";
    face.className = "dd-face";
    face.innerHTML = `<span class="dd-label"></span><span class="dd-arrow"></span>`;
  }
  root.appendChild(face);

  const popup = document.createElement("div");
  popup.className = "dd-popup hidden";
  root.appendChild(popup);

  // 可编辑框失焦 / 点选都会走到这里：值真的变了才通知，否则点一下波特率框就会断开重连
  let committed = value;
  const commit = () => {
    if (face instanceof HTMLInputElement && value === committed) return;
    committed = value;
    opts.onChange?.(value);
  };
  // 点选项时不让输入框先失焦，避免一次选择提交两回
  popup.addEventListener("mousedown", (e) => {
    if (face instanceof HTMLInputElement) e.preventDefault();
  });

  const renderLabel = () => {
    if (face instanceof HTMLInputElement) return;
    const item = items.find((i) => i.value === value);
    const labelEl = face.querySelector<HTMLElement>(".dd-label")!;
    // 没有可选项时 value 是空串：显示占位提示，而不是一个空白框
    labelEl.textContent = item?.label || value || opts.placeholder || "";
    labelEl.classList.toggle("placeholder", !item?.label && !value);
    labelEl.title = labelEl.textContent ?? "";
  };

  const renderPopup = (filter: string) => {
    popup.replaceChildren(
      ...items
        .filter((i) => !filter || i.label.toLowerCase().includes(filter.toLowerCase()) || i.value === filter)
        .map((i) => {
          const el = document.createElement("div");
          el.className = "dd-item" + (i.value === value ? " active" : "");
          el.textContent = i.label;
          el.addEventListener("click", () => {
            value = i.value;
            if (face instanceof HTMLInputElement) face.value = i.label;
            renderLabel();
            closeDropdown();
            commit();
          });
          return el;
        }),
    );
  };

  // open 可带过滤词：聚焦/点击时全量展示，仅键入时过滤（否则打开即被当前值筛剩 1~2 项）
  const open = (filter = "") => {
    closeDropdown();
    renderPopup(filter);
    popup.classList.remove("hidden");
    openDropdown = popup;
    openRoot = root;
    placeOpen = place;
    place();
  };

  /** 摆放弹层：放得下就在下方，否则朝上，两边都放不下取宽裕的一边并限高（列表内滚动） */
  const place = () => {
    if (openDropdown !== popup) return;
    if (popup.parentElement !== root) root.appendChild(popup);
    popup.style.cssText = "";
    const rect = root.getBoundingClientRect();
    const k = rect.height / root.offsetHeight || 1; // 界面缩放（CSS zoom）下 rect 是放大后的尺寸
    popup.style.maxWidth = `${(viewW() - 12) / k}px`; // 历史地址可能很长
    const height = popup.offsetHeight * k + 2 * k;
    let range = clipRange(root);
    // 弹层默认留在 .dd 内 absolute 定位；控制条横滚时（爆炸视图、很矮的窗口）会把它裁在条内看不见，
    // 此时移到外层容器。用 absolute 相对容器定位而非 fixed：同处一个 zoom 坐标系，任意缩放下都准确。
    // 新界面的参数都在窄栏里，列表比栏宽，一律挂到最外层
    let host = DESK ? document.body : root.closest<HTMLElement>("#explode-overlay");
    if (!host && Math.max(range.bottom - rect.bottom, rect.top - range.top) < Math.min(height, 100)) host = root.closest<HTMLElement>(".session-ui");
    if (host) {
      range = { top: 8, bottom: viewH() - 8 };
      popup.style.position = "absolute";
      popup.style.minWidth = `${root.offsetWidth}px`;
      popup.style.zIndex = "10000";
      host.appendChild(popup);
    }
    const below = range.bottom - rect.bottom;
    const above = rect.top - range.top;
    const up = below < height && above > below;
    if (Math.max(below, above) < height) popup.style.maxHeight = `${Math.max(60, (up ? above : below) / k - 2)}px`;
    const hr = host?.getBoundingClientRect();
    if (hr) {
      popup.style.left = `${(rect.left - hr.left) / k}px`;
      if (up) popup.style.bottom = `${(hr.bottom - rect.top) / k + 2}px`;
      else popup.style.top = `${(rect.bottom - hr.top) / k + 2}px`;
    } else if (up) popup.style.bottom = "calc(100% + 2px)";
    else popup.style.top = "calc(100% + 2px)";
    // 靠右的控件：列表往左挪进窗口
    const over = popup.getBoundingClientRect().right - (viewW() - 4);
    if (over > 0) popup.style.left = `${(rect.left - (hr?.left ?? rect.left) - over) / k}px`;
  };

  face.addEventListener("click", () => {
    if (openDropdown !== popup) open();
    else if (!(face instanceof HTMLInputElement)) closeDropdown();
  });
  if (face instanceof HTMLInputElement) {
    face.addEventListener("focus", () => open());
    face.addEventListener("input", () => {
      value = face.value; // 自由输入即值（波特率）
      open(face.value); // 仅键入时按内容过滤候选
    });
    const settle = () => {
      // 若精确匹配候选项则取其规范 label
      const hit = items.find((i) => i.value === face.value || i.label === face.value);
      if (hit) {
        value = hit.value;
        face.value = hit.label;
      }
      commit();
    };
    face.addEventListener("blur", settle);
    if (DESK)
      face.addEventListener("keydown", (e) => {
        if (e.key !== "Enter" || e.isComposing) return;
        e.preventDefault();
        settle();
        if (openDropdown === popup) closeDropdown();
      });
  }

  renderLabel();

  return {
    el: root,
    get value() {
      return value;
    },
    setValue(v: string) {
      value = committed = v;
      if (face instanceof HTMLInputElement) {
        const hit = items.find((i) => i.value === v);
        face.value = hit?.label ?? v;
      }
      renderLabel();
    },
    setItems(next: DropdownItem[]) {
      items = [...next];
      if (!items.some((i) => i.value === value)) value = items[0]?.value ?? "";
      committed = value;
      renderLabel();
    },
  };
}
