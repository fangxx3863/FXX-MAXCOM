// 过滤与染色规则编辑面板：多会话版——每标签页独立实例，
// 数据由 SessionApp 注入/收集（随标签页快照持久化），变更即推本会话引擎热更新。
import { checkPatterns, type SessionApi } from "../api";
import { createDropdown } from "../dropdown";
import { t } from "../i18n";
import { iconEl } from "../icons";

export interface FilterRuleUi {
  enabled: boolean;
  pattern: string;
  action: "show" | "hide";
  mode?: "regex" | "string";
}

export interface ColorRuleUi {
  enabled: boolean;
  pattern: string;
  target: "line" | "match";
  color: string;
  bold: boolean;
  priority?: number;
  /** 匹配语义：regex=正则(默认)；string=字面量（推送前转义成正则字面量，防 [D] 被当字符类） */
  mode?: "regex" | "string";
}

export interface RulesSnapshot {
  filters: FilterRuleUi[];
  colors: ColorRuleUi[];
  master: boolean;
  ansiYield: boolean;
}

const PALETTE = ["#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#d19a66", "#abb2bf"];

export class RulesPanel {
  private filters: FilterRuleUi[];
  private colors: ColorRuleUi[];
  private master: boolean;
  private ansiYield: boolean;
  // 爆炸视图会把收发页搬出本会话的根节点，之后再从根节点查就找不到了：构造时就取好
  private panel: HTMLElement;
  private filterRows: HTMLElement;
  private colorRows: HTMLElement;
  private checkTurn = 0; // 连续编辑时只认最后一次检查的结果

  constructor(
    root: HTMLElement,
    private api: SessionApi,
    initial: Partial<RulesSnapshot>,
    private onChange: () => void,
    /** 清空了规则：n 条，undo 放回来 */
    private onCleared?: (n: number, undo: () => void) => void,
  ) {
    this.filters = initial.filters ?? [];
    this.colors = initial.colors ?? [];
    this.master = initial.master ?? true;
    this.ansiYield = initial.ansiYield ?? true;

    const q = <T extends HTMLElement>(sel: string): T => root.querySelector<T>(sel)!;
    this.panel = q("#rules-panel");
    this.filterRows = q("#flt-rows");
    this.colorRows = q("#color-rows");

    q<HTMLButtonElement>("#toggle-rules")?.addEventListener("click", () => {
      this.panel.classList.toggle("hidden");
    });
    // 面板内关闭按钮
    q<HTMLButtonElement>("#rules-close")?.addEventListener("click", () => {
      this.panel.classList.add("hidden");
    });

    const masterChk = q<HTMLInputElement>("#color-master");
    const yieldChk = q<HTMLInputElement>("#color-yield");
    masterChk.checked = this.master;
    yieldChk.checked = this.ansiYield;
    masterChk.addEventListener("change", () => {
      this.master = masterChk.checked;
      this.changed();
    });
    yieldChk.addEventListener("change", () => {
      this.ansiYield = yieldChk.checked;
      this.changed();
    });

    q<HTMLButtonElement>("#flt-add").addEventListener("click", () => {
      this.filters.push({ enabled: true, pattern: "", action: "hide", mode: "regex" });
      this.renderFilters();
      this.changed();
    });
    q<HTMLButtonElement>("#flt-clear").addEventListener("click", () => {
      const was = this.filters;
      const put = (l: FilterRuleUi[]) => {
        this.filters = l;
        this.renderFilters();
        this.changed();
      };
      put([]);
      if (was.length) this.onCleared?.(was.length, () => put([...was, ...this.filters]));
    });
    q<HTMLButtonElement>("#color-add").addEventListener("click", () => {
      this.colors.push({
        enabled: true,
        pattern: "",
        target: "match",
        color: PALETTE[this.colors.length % PALETTE.length],
        bold: false,
        mode: "regex",
      });
      this.renderColors();
      this.changed();
    });
    q<HTMLButtonElement>("#color-clear").addEventListener("click", () => {
      const was = this.colors;
      const put = (l: ColorRuleUi[]) => {
        this.colors = l;
        this.renderColors();
        this.changed();
      };
      put([]);
      if (was.length) this.onCleared?.(was.length, () => put([...was, ...this.colors]));
    });

    this.renderFilters();
    this.renderColors();
    this.push(); // 创建时同步引擎
    void this.markBad();
  }

  /** 收集当前规则（标签页快照持久化用） */
  snapshot(): RulesSnapshot {
    const cp = <T,>(v: T): T => JSON.parse(JSON.stringify(v)) as T;
    return { filters: cp(this.filters), colors: cp(this.colors), master: this.master, ansiYield: this.ansiYield };
  }

  private changed() {
    this.onChange();
    this.push();
    void this.markBad();
  }

  /** 表达式编译不过的规则引擎只会跳过，用红框标出来；写法对不对由引擎的正则库说了算 */
  private async markBad() {
    const turn = ++this.checkTurn;
    const rows = [
      ...[...this.filterRows.querySelectorAll(".ms-content")].map((el, i) => ({ el, rule: this.filters[i] })),
      ...[...this.colorRows.querySelectorAll(".ms-content")].map((el, i) => ({ el, rule: this.colors[i] })),
    ] as { el: HTMLInputElement; rule: FilterRuleUi | ColorRuleUi }[];
    const ok = await checkPatterns(rows.map((r) => enginePattern(r.rule))).catch(() => null);
    if (!ok || turn !== this.checkTurn) return;
    rows.forEach(({ el }, i) => {
      el.classList.toggle("bad", !ok[i]);
      el.title = ok[i] ? "" : t("rules.badRegex");
    });
  }

  private push() {
    void this.api.setFilters(
      this.filters
        .filter((r) => r.pattern)
        .map((r, i) => ({
          name: `f${i}`,
          pattern: enginePattern(r),
          action: r.action,
          enabled: r.enabled,
        })),
    );
    void this.api.setColorRules(
      this.master,
      this.ansiYield,
      this.colors
        .filter((r) => r.pattern)
        .map((r, i) => ({
          name: `u${i}`,
          bg_color: null,
          pattern: enginePattern(r),
          target: r.target,
          color: r.color,
          bold: r.bold,
          enabled: r.enabled,
        })),
    );
  }

  private renderFilters() {
    this.filterRows.replaceChildren(
      ...this.filters.map((rule, idx) => {
        const div = div_("flt-row");
        const chk = checkbox(rule.enabled, (v) => {
          rule.enabled = v;
          this.changed();
        });
        const input = textInput(rule.pattern, t("rules.filterRegex.placeholder"), (v) => {
          rule.pattern = v;
          this.changed();
        });
        const mode = createDropdown({
          items: [
            { value: "regex", label: t("rules.mode.regex") },
            { value: "string", label: t("rules.mode.string") },
          ],
          value: rule.mode ?? "regex",
          width: 96,
          onChange: (v) => {
            rule.mode = v as "regex" | "string";
            this.changed();
          },
        });
        const dd = createDropdown({
          items: [
            { value: "hide", label: t("rules.hide") },
            { value: "show", label: t("rules.show") },
          ],
          value: rule.action,
          width: 76,
          onChange: (v) => {
            rule.action = v as "show" | "hide";
            this.changed();
          },
        });
        const del = delBtn(() => {
          this.filters.splice(idx, 1);
          this.renderFilters();
          this.changed();
        });
        div.append(chk, input, mode.el, dd.el, del);
        return div;
      }),
    );
  }

  private renderColors() {
    this.colorRows.replaceChildren(
      ...this.colors.map((rule, idx) => {
        const div = div_("color-row");
        const chk = checkbox(rule.enabled, (v) => {
          rule.enabled = v;
          this.changed();
        });
        const input = textInput(rule.pattern, t("rules.colorRegex.placeholder"), (v) => {
          rule.pattern = v;
          this.changed();
        });
        const mode = createDropdown({
          items: [
            { value: "regex", label: t("rules.mode.regex") },
            { value: "string", label: t("rules.mode.string") },
          ],
          value: rule.mode ?? "regex",
          width: 96,
          onChange: (v) => {
            rule.mode = v as "regex" | "string";
            this.changed();
          },
        });
        const target = createDropdown({
          items: [
            { value: "match", label: t("rules.match") },
            { value: "line", label: t("rules.line") },
          ],
          value: rule.target,
          width: 88,
          onChange: (v) => {
            rule.target = v as "line" | "match";
            this.changed();
          },
        });
        const color = document.createElement("input");
        color.type = "color";
        color.value = rule.color;
        color.title = t("rules.color");
        color.addEventListener("input", () => {
          rule.color = color.value;
          this.changed();
        });
        const boldLabel = document.createElement("label");
        boldLabel.className = "chk";
        const bold = checkbox(rule.bold, (v) => {
          rule.bold = v;
          this.changed();
        });
        boldLabel.append(bold, document.createTextNode(t("rules.bold")));
        const del = delBtn(() => {
          this.colors.splice(idx, 1);
          this.renderColors();
          this.changed();
        });
        div.append(chk, input, mode.el, target.el, color, boldLabel, del);
        return div;
      }),
    );
  }
}

function div_(cls: string): HTMLDivElement {
  const el = document.createElement("div");
  el.className = cls;
  return el;
}
function checkbox(checked: boolean, onChange: (v: boolean) => void): HTMLInputElement {
  const el = document.createElement("input");
  el.type = "checkbox";
  el.checked = checked;
  el.addEventListener("change", () => onChange(el.checked));
  return el;
}
function textInput(value: string, placeholder: string, onChange: (v: string) => void): HTMLInputElement {
  const el = document.createElement("input");
  el.className = "ms-content";
  el.value = value;
  el.placeholder = placeholder;
  el.spellcheck = false;
  el.addEventListener("change", () => onChange(el.value));
  return el;
}
function delBtn(onClick: () => void): HTMLButtonElement {
  const el = document.createElement("button");
  el.className = "icon-btn close";
  el.append(iconEl("close"));
  el.title = t("common.deleteRow");
  el.addEventListener("click", onClick);
  return el;
}

/** 发给引擎的表达式：引擎只认正则，「字符串匹配」先转义 */
function enginePattern(r: { pattern: string; mode?: "regex" | "string" }): string {
  return (r.mode ?? "regex") === "string" ? escapeRegex(r.pattern) : r.pattern;
}

/** 正则元字符转义：「字符串匹配」模式把用户输入当字面量，避免 [D] 被当成字符类 */
function escapeRegex(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}
