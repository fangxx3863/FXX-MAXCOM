// 工具页：左侧栏「工具」入口。以卡片目录 + 详情页方式提供嵌入式常用计算器。
// 每个工具注册一个 ToolDef（标题/图标/说明/构建器）。构建器返回 ToolController，负责自己的 DOM 与事件。
import { t } from "../i18n";
import { icon } from "../icons";
import "katex/dist/katex.min.css";
import { toolDiagram } from "../tools-diagrams";
import { esc } from "./tools/common";
import { TOOLS } from "./tools/registry";

export type { ToolController, ToolDef } from "./tools/common";

// 目录卡片与详情页标题/说明走 i18n：键为 tools.<id>.title / tools.<id>.desc
const tTitle = (id: string): string => t(`tools.${id}.title`);
const tDesc = (id: string): string => t(`tools.${id}.desc`);

// ── 页面 ──
export class ToolsPage {
  private root: HTMLElement;
  private activeId = "";
  private search = "";

  constructor(root: HTMLElement) {
    this.root = root;
    this.renderCatalog();
  }

  private q<T extends HTMLElement>(sel: string): T {
    return this.root.querySelector<T>(sel)!;
  }

  private renderCatalog(): void {
    this.activeId = "";
    this.search = "";
    this.root.innerHTML = `
      <div class="tools-page">
        <div class="tools-header">
          <h3>${t("tools.catalog")}</h3>
          <p>${t("tools.catalogSub")}</p>
          <div class="tools-search-wrap">${icon("search")}<input id="tools-search" class="tools-search" type="search" placeholder="${esc(t("tools.search"))}" autocomplete="off" /></div>
        </div>
        <div class="tools-grid" id="tools-grid"></div>
      </div>`;
    this.renderGrid();
    this.q<HTMLInputElement>("#tools-search").addEventListener("input", (e) => {
      this.search = (e.target as HTMLInputElement).value.trim().toLowerCase();
      this.renderGrid();
    });
  }

  private renderGrid(): void {
    const grid = this.root.querySelector<HTMLElement>("#tools-grid");
    if (!grid) return;
    const q = this.search;
    const list = TOOLS.filter(
      (tool) =>
        !q ||
        tTitle(tool.id).toLowerCase().includes(q) ||
        tDesc(tool.id).toLowerCase().includes(q) ||
        tool.id.toLowerCase().includes(q),
    );
    grid.innerHTML = list.length
      ? list
          .map((tool) => `
            <button class="tool-card" data-tool="${tool.id}">
              <span class="tool-icon">${icon(tool.icon)}</span>
              <span class="tool-title">${esc(tTitle(tool.id))}</span>
              <span class="tool-desc">${esc(tDesc(tool.id))}</span>
            </button>`).join("")
      : `<div class="tools-empty empty-state">${esc(t("tools.empty"))}</div>`;
    grid.querySelectorAll<HTMLButtonElement>(".tool-card").forEach((btn) =>
      btn.addEventListener("click", () => this.open(btn.dataset.tool!)),
    );
  }

  private open(id: string): void {
    const def = TOOLS.find((x) => x.id === id);
    if (!def) return;
    this.activeId = id;
    const diag = toolDiagram(id);
    this.root.innerHTML = `
      <div class="tools-page">
        <div class="tools-detail-head">
          <button id="tools-back" class="ghost">${icon("arrow-left")}<span>${t("tools.back")}</span></button>
          <div class="tools-title-line"><span class="tool-icon">${icon(def.icon)}</span><h3>${esc(tTitle(def.id))}</h3></div>
          <p>${esc(tDesc(def.id))}</p>
        </div>
        ${diag ? `<div class="tools-diagram"><img class="tool-diagram" src="${diag}" alt="${esc(tTitle(def.id))} ${t("tools.diagramAlt")}" /></div>` : ""}
        <div class="tools-detail-body" id="tools-host"></div>
      </div>`;
    this.q("#tools-back").addEventListener("click", () => this.renderCatalog());
    def.build(this.q("#tools-host"));
  }

  snapshot(): Record<string, string> {
    return this.activeId ? { __active: this.activeId } : {};
  }

  applySnapshot(snap: Record<string, string>): void {
    const id = snap["__active"];
    if (id && TOOLS.some((x) => x.id === id)) this.open(id);
  }
}

// 供 tools-dom-test.mjs 以真实 DOM 驱动各工具构建器（不影响页面）
export { TOOLS };
