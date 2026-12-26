// 两三个选项并排的选择：和下拉（dropdown.ts）同一套接口，可以直接顶替。
import type { DropdownHandle, DropdownItem } from "../dropdown";

export function createSegment(opts: { items: DropdownItem[]; value: string; title?: string; onChange?: (v: string) => void }): DropdownHandle {
  const el = document.createElement("span");
  el.className = "seg";
  el.setAttribute("role", "group");
  if (opts.title) el.title = opts.title;
  let value = opts.value;
  let items = opts.items;
  const paint = () => {
    for (const b of el.children as HTMLCollectionOf<HTMLButtonElement>) {
      const on = b.dataset.value === value;
      b.classList.toggle("on", on);
      b.setAttribute("aria-pressed", String(on));
    }
  };
  const build = () => {
    el.replaceChildren(
      ...items.map((it) => {
        const b = document.createElement("button");
        b.type = "button";
        b.dataset.value = it.value;
        b.textContent = it.label;
        b.addEventListener("click", () => {
          if (value === it.value) return;
          value = it.value;
          paint();
          opts.onChange?.(value);
        });
        return b;
      }),
    );
    paint();
  };
  build();
  return {
    el,
    get value() {
      return value;
    },
    setValue(v: string) {
      value = v;
      paint();
    },
    setItems(next: DropdownItem[]) {
      items = next;
      build();
    },
  };
}
