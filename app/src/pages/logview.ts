// 传统收发页（模式 B）：时间戳 + 自动染色 + 过滤 + 发送面板
// 控件所有权在 main.ts（自绘下拉），本类只收：视图、自动滚动框、时间戳模式取值器
//
// ── 渲染模型（超大日志不丢行、不滞后）──
// 数据层：entries 保留在 this.rows（每行 { ts, tsText, text, segments, rawHex }），
// partial 续行在入队时合并进同一行（文本/段/HEX 拼接，跨批正确），时间戳串在入队时
// 按当时的时间戳模式生成并随行存储 → 重渲染不会污染 delta 基准。
// DOM 层：#log-view 按 rowsPerPage 行分页（.log-chunk），每页始终有一个容器，但只挂载
// 视口前后各 2 页的内容，其余容器是按实测 / 估算高度撑开的空占位 → 滚动高度稳定、
// append 成本恒定。被快捷过滤掉的行不建 DOM。
// 上限：只保留最近 10 万行（ADR-0010），超出 5% 时从最前面整页丢弃（见 trim），视图顶部注明
// 丢了多少。行下标（rows / findHits / Anchor…）一律相对现存第一行；dataset.row 是累计行号。
//
// 限流：建一行约 0.14 ms、重画一屏约 16 ms（WebKitGTK），每秒 5000 行时逐批渲染就占满主线程，
// 事件越积越多，窗口不再响应。因此渲染完要歇两倍于它所花的时间，期间到的数据只入 rows；
// 跟随中一次积了很多行时，注定一闪而过的行不建 DOM。
//
// 数据进视图只有一条路：append 改数据 → sync() 把新行 / 续接行反映到已挂载的页、给其余页
// 记占位高度 → alignWindow() 按滚动位置装卸。**每一批都要走 alignWindow**：只追加不卸载，
// 视图不可见或停在顶部时 DOM 会无限增长，几分钟后整个窗口卡死。
// 装卸与重测会改变视口上方的高度，因此都围着「锚点行」做：跟随时贴底，否则把视口顶部那一行
// 放回原处。
//
// ── 粘底（自动滚动）──
// 「自动滚动」复选框是唯一权威状态，只在用户主动表态时改写：滚轮/触屏向上、↑、PageUp、Home
// → 解锁；滚轮/触屏向下且已在底部 → 恢复跟随；拖滚动条期间跟手；手动勾选/取消即时生效。
// 数据增长、程序性 scrollToBottom、分页装卸产生的 scroll 一律不改开关，突发数据冲不掉它。
// 两条容易漏的「内容变高」路径也在这里兜住：① partial 续接（同一行越写越长，没有新增行）；
// ② 切标签页/切页面（display:none 期间尺寸为 0，量不出贴底目标）——后者由 resync() 补齐。
import type { EntriesBatch, LogEntryDto } from "../types";
import { t } from "../i18n";

/** 最多保留的行数（ADR-0010） */
const MAX_ROWS = 100_000;
/** 正文 + HEX 串的总字符上限。二进制流一行可达 4 KB，只按行数限不住内存：10 万行要 1.6 GB。
    折合 32 MB 原始数据；平均每行不超过 320 字节的日志碰不到它 */
const MAX_CHARS = 128_000_000;
/** 一行最多续接到多长。设备从不换行又时断时续时，引擎只会一直续接同一行，不封顶就无限变长 */
const MAX_LINE_CHARS = 16_384;
/** 一页的字符数上限（正文 + HEX 串）：二进制流一行可达 4 KB，500 行一页光布局就要好几秒 */
const MAX_PAGE_CHARS = 800_000;
/** 一次渲染超过这么久(ms)才开始限流：平常每批数据都立即显示 */
const RENDER_FREE_MS = 8;

interface QuickFilter {
  regex?: RegExp;
  text?: string;
}

/** 单行数据（partial 续行已在入队时合并） */
interface Row {
  /** 单调时间戳偏移(ms)：wall = anchor + ts */
  ts: number;
  /** 该行所属 batch 的墙钟锚点(ms)：absolute 模式据此转墙钟，改格式历史重算也需要 */
  anchor: number;
  /** 当前时间戳模式下的时间戳串（none 模式为 ""）；切换模式时按 anchor+ts 重算 */
  tsText: string;
  text: string;
  segments: LogEntryDto["segments"];
  rawHex: string;
  /** 行来源方向：rx = 设备发来，tx = 本地回显的本机发送内容（续行沿用首段的方向） */
  dir: "rx" | "tx";
  /** 通过快捷过滤（false = 不建 DOM、不参与查找） */
  vis: boolean;
  /** 不是收到的内容，而是界面的说明（「跳过了 N 行」「已断开」）：没有方向，不受过滤、HEX 显示与时间戳格式影响 */
  note?: boolean;
  /** 到达的先后：分几次清空、不按顺序撤销时，靠它放回原来的位置 */
  no: number;
}

/** 一页：容器常在 DOM 里，内容按需装卸 */
interface Page {
  el: HTMLElement;
  mounted: boolean;
  /** 占用高度：挂载且可测量时为实测值，否则为估算值（未挂载时即容器的 min-height） */
  h: number;
}

/** 阅读位置：视口顶部那一行、其上缘相对视口上缘的偏移(px)、记录时的行高（折行变了偏移就要收敛）。
    row < 0：那一行已被丢弃 → 停在现存内容的最顶部 */
interface Anchor {
  row: number;
  off: number;
  h: number;
}

function compileQuickFilter(pattern: string): QuickFilter | null {
  const p = pattern.trim();
  if (!p) return null;
  try {
    return { regex: new RegExp(p) };
  } catch {
    return { text: p }; // 非法正则 → 按子串匹配
  }
}

/** 转义正则元字符：查找词非法时退化为字面子串匹配（与快捷过滤同策略） */
function escapeRegExp(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

export class LogViewPage {
  private view: HTMLElement;
  private autoscroll: HTMLInputElement;
  private getTsMode: () => string;
  private hexDisplay = false;
  /** 时间戳后是否标 ←/→ 方向（设置开关 ∧ 本地回显，由 main 计算后下发） */
  private dirMark = false;
  private lastTs: number | null = null;
  private quickFilter: QuickFilter | null = null;
  private rowCss = "";
  /** 行高是字号的几倍（旧界面 1.5，新界面更密） */
  private leading = 1.5;

  // ── 查找（Ctrl+F）──
  // 设计前提：查找**不过滤任何行**，全部日志原样保留；命中的行加高亮、命中片段加 <mark>。
  // 这样用户能直接看出命中「散布在日志的哪几段」——这是定位分布的前提条件。
  private findRegex: RegExp | null = null;
  private findText = "";
  /** 命中行下标（升序，预先全量扫出 → 计数与分布刻度都不必等渲染） */
  private findHits: number[] = [];
  /** 当前命中在 findHits 中的序号（-1 = 无） */
  private findCur = -1;
  /** 命中变化回调（main 用它刷新计数与刻度；分布刻度 DOM 由 main 持有） */
  private onFindChange: (() => void) | null = null;
  /** 数据流引起的命中变化合并通知（每批都重画刻度轨会拖住主线程） */
  private findTimer: number | null = null;

  // ── 粘底（自动滚动）状态机 ──
  // autoscroll.checked 是「是否跟随最新数据」的唯一权威状态，只在**用户主动表态**时改写：
  //   · 手动勾选 / 取消勾选（change）
  //   · 滚轮 / 触屏滑动 向上 → 解锁（用户要看历史）
  //   · 滚轮 / 触屏滑动 向下且此刻已在底部 → 恢复跟随
  //   · 按住原生滚动条拖拽期间随位置实时跟手（拖拽一定是用户造成的）
  // 判定全部在输入事件内部同步完成，不依赖后续 scroll 事件 → 不存在"这次 scroll 到底是谁
  // 造成的"归因歧义。数据增长、程序性 scrollToBottom、分页装卸引发的 scroll 一律不改开关：
  // 否则突发数据会在「内容已变高、尚未重新贴底」的那一帧被误判为离开底部，把开关冲掉。
  /** 是否正按住原生滚动条拖拽（拖拽期间 scroll 均由用户造成） */
  private dragging = false;
  /** 拖拽兜底定时器：万一收不到 pointerup，到时自动解除 dragging */
  private dragGuard: number | null = null;
  /** 是否允许「滚回底部即恢复跟随」。手动取消勾选时置否，用户确实离开过底部后置是，
   *  避免刚取消就在原地被一次不产生位移的滚轮悄悄勾回去。 */
  private relockAllowed = true;
  /** 上一次触屏触点 Y（判定滑动方向；手指下移 = 内容上移 = 看历史） */
  private lastTouchY = 0;

  // ── 选中态暂停（selection pause）──
  // 症状：收发区持续收到数据时，按住左键拖选一段文本，只要中途来一条新数据，
  //       **选区会被拽回顶部**，正在做的选择当场报废（想复制一段历史几乎不可能）。
  // 成因：高频实时流下「尾页重渲染 + 程序性贴底」两条路径都会动 DOM：
  //   · 续接行会整行重建、远离视口的页会被卸载 —— 用户正在拖选的节点可能就在其中；
  //   · append 的贴底会把 scrollTop 顶到最新 → 用户视口被搬走，拖选跟着跳。
  // 修法：**只要视图里有非空选区，就把实时流的 DOM 更新整段延后**（append 照常入队数据
  //       与时间戳，只不碰 DOM），待 selectionchange 报「选区消失」再一次性补渲染 + 补贴底。
  //       —— 用户看得见的内容在此期间完全静止，选区因此不可能被冲掉。
  // 边界（都刻意保留）：
  //   · 用户手动滚动 / 拖滚动条照常工作（那正是「我要离开底部」的表态），本机制只冻结渲染；
  //   · 用户主动改开关（粘底/HEX/时间戳/过滤/查找）仍然立即生效，不因暂停而失灵；
  //   · 暂停期间行数照常增长（数据不丢），恢复时从 synced 起一次补齐；
  //   · selectionchange 不保证在 headless/桩环境里派发 → 另加 mousedown 同步兜底与轮询兜底，
  //     保证暂停态一定能解除（见 hasLiveSelection / armSelectionProbe）。
  /** 左键正按在视图内容区（拖选进行中）。selectionchange 是异步派发的，
      从按下到选区成形有一帧空窗——这期间到达的数据仍会动 DOM，必须在
      pointerdown 那一刻就同步暂停，否则正是用户报的「刚选上就被冲掉」。 */
  private pointerSelecting = false;
  /** 探针轮询句柄（selectionchange 缺失环境的兜底；正常浏览器从不启动） */
  private selProbe: number | null = null;

  // ── 数据模型 ──
  /** 现存的行（最近 maxRows 行，见 trim） */
  private rows: Row[] = [];
  private readonly maxRows: number;
  private readonly maxChars: number;
  /** 现存行的正文 + HEX 总字符数 */
  private chars = 0;
  private nextNo = 0;
  /** 自清空以来从最前面丢弃的行数 */
  private cut = 0;
  /** 最后一条被丢弃的行的时间戳：差值模式重算历史时，现存第一行仍以它为基准 */
  private cutTs: number | null = null;
  /** 顶部的「更早的行已丢弃」说明（没丢过 = null） */
  private cutNote: HTMLElement | null = null;
  /** 尚未结束的行下标（-1 = 无 pending；后续 partial/结束条目续接到它） */
  private pendingIdx = -1;

  // ── 分页窗口 ──
  private pages: Page[] = [];
  /** 已反映到布局里的行数（选中态暂停期间落后于 rows.length） */
  private synced = 0;
  /** 已反映过、之后又被续接改写的行（-1 = 无；只可能是未结束的那一行） */
  private dirtyRow = -1;
  /** 每页行数：平时等于设置值，行普遍很长时自动减少（fitPages） */
  private rowsPerPage = 500;
  private setRpp = 500;
  /** 限流：到这个时刻(performance.now)之前的数据攒到一次渲染 */
  private restUntil = 0;
  private renderTimer: number | null = null;
  /** 积满半页就合并后续批次，跟随时只挂载视口内的页 */
  private flooded = false;

  // ── 容器尺寸（侧栏开合 / 窗口缩放 / 浮窗拉伸 / 切标签页）──
  /** 上次观察到的滚动容器内部尺寸，用于判重（ResizeObserver 会连发多次） */
  private lastW = 0;
  private lastH = 0;
  /** 最近一次「可见且可测量」时的阅读位置。display:none 期间量不出布局、scrollTop 写了也不
   *  生效，换容器还会把 scrollTop 归零，宽度变了同一个 scrollTop 又不再是同一行
   *  → 恢复可见 / 尺寸变化时按行还原，不按像素。 */
  private readPos: Anchor | null = null;
  private ro: ResizeObserver | null = null;
  /** document / window 上的监听，dispose 时一起摘掉。取 window 上的构造器：jsdom 只认自己的 AbortSignal */
  private off = new (globalThis.window?.AbortController ?? AbortController)();

  /** maxRows / maxChars 仅供测试改小，正式界面一律用默认上限 */
  constructor(
    view: HTMLElement,
    opts: { autoscroll: HTMLInputElement; getTsMode: () => string; maxRows?: number; maxChars?: number; lineHeight?: number },
  ) {
    this.leading = opts.lineHeight ?? 1.5;
    this.view = view;
    this.maxRows = opts.maxRows ?? MAX_ROWS;
    this.maxChars = opts.maxChars ?? MAX_CHARS;
    this.autoscroll = opts.autoscroll;
    this.getTsMode = opts.getTsMode;
    // scroll 只用于懒加载窗口对齐；粘底开关的改判另看输入事件（测试桩可能传纯对象，做能力守卫）
    if (typeof this.view.addEventListener === "function") {
      // 翻页键的平滑滚动还没停就勾上自动滚动：余下的动画会把视图带离底部，停稳后补贴
      this.view.addEventListener("scrollend", () => {
        if (this.following() && !this.isAtBottom()) this.alignWindow(true);
      });
      this.view.addEventListener("scroll", () => this.onScroll());
      this.view.addEventListener("wheel", (e: WheelEvent) => this.onUserWheel(e), { passive: true });
      this.view.addEventListener("keydown", (e: KeyboardEvent) => this.onUserKey(e));
      this.view.addEventListener("pointerdown", (e: PointerEvent) => this.onUserPointerDown(e));
      this.view.addEventListener("touchstart", (e: TouchEvent) => this.onUserTouchStart(e), { passive: true });
      this.view.addEventListener("touchmove", (e: TouchEvent) => this.onUserTouchMove(e), { passive: true });
      // 选中态暂停的解除入口：选区一消失就把暂停期间欠下的渲染补齐。
      // 另有 mousedown 同步兜底（下方）——selectionchange 在某些 WebView 组合里不派发。
      if (typeof document !== "undefined" && typeof document.addEventListener === "function") {
        document.addEventListener("selectionchange", () => this.onSelectionMaybeChanged(), { signal: this.off.signal });
      }
      // 按下左键（非滚动条）即进入「选择中」：同步暂停，堵住 selectionchange 的一帧空窗
      this.view.addEventListener("mousedown", (e: MouseEvent) => {
        if (e.button !== 0) return;
        const rect = typeof this.view.getBoundingClientRect === "function" ? this.view.getBoundingClientRect() : null;
        if (rect) {
          const onVertBar = e.clientX - rect.left >= this.view.clientWidth;
          const onHorzBar = e.clientY - rect.top >= this.view.clientHeight;
          if (onVertBar || onHorzBar) return; // 滚动条拖拽不是选择，照常实时渲染
        }
        this.pointerSelecting = true;
      });
      // 松手即重判：拖出选区 → 继续暂停（用户要复制）；只是点一下 → 立即恢复实时
      const endPointerSelect = () => {
        this.pointerSelecting = false;
        this.onSelectionMaybeChanged();
      };
      if (typeof window !== "undefined" && typeof window.addEventListener === "function") {
        for (const ev of ["pointerup", "pointercancel", "blur"]) window.addEventListener(ev, endPointerSelect, { signal: this.off.signal });
      }
      // 鼠标按下也清一次「待补渲染」：双击选中、拖选结束后的下一次点击会先走这里，
      // 即便 selectionchange 不来，视口也会在用户下一次交互时立刻恢复最新。
      this.view.addEventListener("mouseup", () => this.onSelectionMaybeChanged());
    }
    if (typeof this.autoscroll.addEventListener === "function") {
      this.autoscroll.addEventListener("change", () => {
        // 手动勾选/取消 = 用户显式表态。程序性赋值 .checked 不派发 change，不会自激。
        this.relockAllowed = this.autoscroll.checked;
        if (this.autoscroll.checked) this.alignWindow(true);
        else this.saveReadPos();
      });
    }
    // 松手/失焦即结束滚动条拖拽（此后残留的 scroll 不再当作拖拽）
    if (typeof window !== "undefined" && typeof window.addEventListener === "function") {
      const endDrag = () => this.endDrag();
      for (const ev of ["pointerup", "pointercancel", "blur"]) window.addEventListener(ev, endDrag, { signal: this.off.signal });
    }
    this.refreshRowHeight();
    this.observeSize();
  }

  /** 关闭标签页：全局监听、尺寸观察与定时器不停，整页日志都会被它们留住 */
  dispose(): void {
    this.off.abort();
    this.ro?.disconnect();
    this.ro = null;
    this.endDrag();
    this.onFindChange = null;
    window.clearTimeout(this.tail?.timer);
    this.tail = null;
    if (this.findTimer !== null) window.clearTimeout(this.findTimer);
    this.findTimer = null;
    this.clear();
  }

  /** 设置每页行数（设置页「每页行数」）：重新分页，阅读位置不变 */
  setRowsPerPage(n: number): void {
    const v = Math.max(50, Math.min(5000, Math.floor(n) || 500));
    this.setRpp = v;
    this.repage(v);
  }

  getRowsPerPage(): number {
    return this.setRpp;
  }

  /** 行普遍很长 → 每页少放几行，直到清空或改设置 */
  private fitPages(): void {
    const perRow = this.chars / this.rows.length;
    let n = this.rowsPerPage;
    while (n > 25 && Math.min(n, this.rows.length) * perRow > MAX_PAGE_CHARS) n = Math.ceil(n / 2);
    this.repage(n);
  }

  private repage(v: number): void {
    if (v === this.rowsPerPage) return;
    this.reflow(() => {
      this.rowsPerPage = v;
      for (const page of this.pages) page.el.remove();
      this.pages = [];
      this.synced = 0;
      this.sync();
    });
  }

  /** 立即拉到底部（取整到整数设备像素，粘性滚动要求） */
  scrollToBottom() {
    const el = this.view;
    const dpr = (typeof window !== "undefined" && window.devicePixelRatio) || 1;
    const maxCss = el.scrollHeight - el.clientHeight;
    el.scrollTop = Math.round(maxCss * dpr) / dpr;
  }

  /** 每行格子高度钉成「整数设备像素」：xterm 固定行高原理。
    任意 DPR/缩放下每行都占整数个设备像素 → 累计高度为整数 → scrollTop 不抖。
    行高变了（改字号 / 换到不同 DPR 的屏）→ 各页高度全部作废重测。 */
  refreshRowHeight() {
    // 非浏览器环境（node 测试等）无 DOM/DPR，直接跳过
    if (typeof window === "undefined" || typeof window.getComputedStyle !== "function") return;
    const fs = parseFloat(window.getComputedStyle(this.view).fontSize);
    if (!Number.isFinite(fs) || fs <= 0) return;
    const dpr = window.devicePixelRatio || 1;
    const natural = fs * this.leading;
    const rowCss = Math.ceil(natural * dpr) / dpr;
    const key = rowCss.toFixed(3);
    if (key === this.rowCss) return;
    this.reflow(() => {
      this.rowCss = key;
      this.view.style.lineHeight = rowCss + "px";
      // 空行条目会坍缩成 0 高：用 --log-row-h 钉一行高作 min-height
      this.view.style.setProperty("--log-row-h", rowCss + "px");
    }, false, false);
  }

  /** 是否已滚动到底部（粘性自动滚动的判定） */
  private isAtBottom(): boolean {
    const el = this.view;
    // 三个量在页面缩放下各自取整，合计可差到 1.5px
    return el.scrollTop + el.clientHeight >= el.scrollHeight - 2;
  }

  // ── 用户意图 ──

  /**
   * 统一的「想往上翻 / 想往下翻」判定。全部在输入事件内同步完成，不依赖后续 scroll 事件，
   * 因此内容增长不会污染结论。
   *   up=true  → 用户要看历史：解锁
   *   up=false → 用户要看最新：仅当此刻确实已在底部、且此前确实离开过底部时才恢复跟随
   */
  private onUserScrollIntent(up: boolean): void {
    const atBottom = this.isAtBottom();
    if (!atBottom) this.relockAllowed = true; // 确实离开过底部 → 允许"滚回底部即恢复跟随"
    if (up) this.setSticky(false);
    else if (atBottom && this.relockAllowed) this.setSticky(true);
  }

  private onUserWheel(e: WheelEvent): void {
    if (!e.deltaX && !e.deltaY) return;
    this.onUserScrollIntent(e.deltaY < 0);
  }

  /** 键盘翻页（视图可聚焦时） */
  private onUserKey(e: KeyboardEvent): void {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    switch (e.key) {
      case "PageUp":
      case "ArrowUp":
      case "Home":
        this.onUserScrollIntent(true);
        break;
      case "PageDown":
      case "ArrowDown":
      case "End":
      case " ":
        this.onUserScrollIntent(false);
        break;
      default:
        break;
    }
  }

  /** 触屏滑动：手指下移 = 内容上移 = 看历史（与滚轮同构） */
  private onUserTouchStart(e: TouchEvent): void {
    const t = e.touches?.[0];
    if (t) this.lastTouchY = t.clientY;
  }

  private onUserTouchMove(e: TouchEvent): void {
    const t = e.touches?.[0];
    if (!t) return;
    const dy = t.clientY - this.lastTouchY;
    this.lastTouchY = t.clientY;
    if (Math.abs(dy) < 1) return;
    this.onUserScrollIntent(dy > 0);
  }

  /** 按住原生滚动条时，随后的 scroll 才算用户手势（点正文/选文本不当作滚动意图） */
  private onUserPointerDown(e: PointerEvent): void {
    const rect = typeof this.view.getBoundingClientRect === "function" ? this.view.getBoundingClientRect() : null;
    if (!rect) return;
    const onVertBar = e.clientX - rect.left >= this.view.clientWidth; // 右缘竖向滚动条
    const onHorzBar = e.clientY - rect.top >= this.view.clientHeight;
    if (!onVertBar && !onHorzBar) return;
    this.dragging = true;
    // 兜底：拖拽被系统接管等异常下收不到 pointerup，超时自动解除，
    // 否则「scroll 改判开关」这条路径会常开 → 正是本次要修掉的病症。
    if (typeof window !== "undefined" && typeof window.setTimeout === "function") {
      if (this.dragGuard !== null) window.clearTimeout(this.dragGuard);
      this.dragGuard = window.setTimeout(() => this.endDrag(), 10_000);
    }
  }

  private endDrag(): void {
    this.dragging = false;
    if (this.dragGuard !== null && typeof window !== "undefined") {
      window.clearTimeout(this.dragGuard);
      this.dragGuard = null;
    }
  }

  /**
   * 视图内是否存在**非空**选区（含跨出视图的锚点/焦点在视图内的情况）。
   * 返回 false 时调用方可以安全地动 DOM（重渲染、贴底）而不会打断用户的选择。
   * 叠加 pointerSelecting：从按下左键到选区成形之间 selectionchange 还没来得及派发，
   * 这段空窗必须当作「正在选择」处理，否则第一批数据仍会把刚成形的选区冲掉。
   * 能力守卫：selectionchange 之外的桩环境（jsdom）可能没有 getSelection。
   */
  private hasLiveSelection(): boolean {
    if (this.pointerSelecting) return true;
    const sel = typeof window !== "undefined" && typeof window.getSelection === "function" ? window.getSelection() : null;
    if (!sel) return false;
    if (sel.isCollapsed) return false;
    const node = sel.anchorNode ?? sel.focusNode;
    if (!node) return false;
    if (typeof this.view.contains !== "function") return false;
    const el = node instanceof Node ? (node.nodeType === Node.TEXT_NODE ? node.parentElement : (node as Element)) : null;
    return !!(el && this.view.contains(el));
  }

  /**
   * 选中态开始/结束的监听入口。
   * 只在「有非空选区 → 无」的跳变上做补渲染，中间态一律忽略：拖选过程中浏览器会
   * 连发多次 selectionchange，若每次都去补渲染就等于没有暂停。
   * 桩环境无 selectionchange 时启用轮询兜底（见 armSelectionProbe）。
   */
  private onSelectionMaybeChanged(): void {
    if (this.hasLiveSelection()) {
      this.armSelectionProbe();
      return;
    }
    this.flushPausedRenders();
  }

  /** selectionchange 缺失时的兜底：60ms 轮询一次选区是否消失（与 60fps 渲染节奏同量级） */
  private armSelectionProbe(): void {
    if (this.selProbe !== null) return;
    if (typeof window === "undefined" || typeof window.setInterval !== "function") return;
    this.selProbe = window.setInterval(() => {
      if (this.hasLiveSelection()) return;
      this.stopSelectionProbe();
      this.flushPausedRenders();
    }, 60);
  }

  private stopSelectionProbe(): void {
    if (this.selProbe === null) return;
    if (typeof window !== "undefined" && typeof window.clearInterval === "function") {
      window.clearInterval(this.selProbe);
    }
    this.selProbe = null;
  }

  /** 选区消失后一次性补齐暂停期间欠下的 DOM 更新（幂等：无欠账即空转） */
  private flushPausedRenders(): void {
    this.stopSelectionProbe();
    // 粘底：暂停期间开关未被改写，这里补上被延后的贴底
    this.catchUp();
    // 只改过窗口大小、没来新数据时也要补：否则停在离末行差一截的地方，直到下一批数据
    if (this.following() && !this.isAtBottom()) this.alignWindow(true);
  }

  /** 滚动事件：懒加载窗口对齐 + 仅「拖拽滚动条」期间跟手改判粘底开关 */
  private onScroll(): void {
    const atBottom = this.isAtBottom();
    if (!atBottom) this.relockAllowed = true;
    // 非拖拽产生的 scroll（程序性贴底、数据增长、分页装卸）一律不改开关
    if (this.dragging) this.setSticky(atBottom && this.relockAllowed);
    // 已在底部时，装载出来的内容比估算高也要留在底部；其余情况保持视口顶部那一行不动
    this.alignWindow(atBottom, true);
    this.saveReadPos();
  }

  /** 设置粘底开关（幂等）。程序性赋值 .checked 不派发 change，不会与 change 处理器自激。 */
  private setSticky(on: boolean): void {
    if (this.autoscroll.checked !== on) this.autoscroll.checked = on;
  }

  setHexDisplay(on: boolean) {
    if (on === this.hexDisplay) return;
    // HEX/文本切换影响所有行的渲染内容（数据层 text/rawHex 都保留，可随时切）；
    // 检索面也随之改变，正在查找时重扫
    this.reflow(() => {
      this.hexDisplay = on;
      this.scanFind();
    }, true);
    if (this.findRegex) this.onFindChange?.();
  }

  /**
   * 时间戳后是否标方向（← 接收 / → 发送）。
   *
   * 只影响渲染，不改数据层：方向是逐行事实（`Row.dir`），开关随时可来回切。
   * 只重渲染当前已挂载的页，未挂载的占位容器在装载时按新开关渲染。
   */
  setDirMark(on: boolean) {
    if (on === this.dirMark) return;
    this.reflow(() => (this.dirMark = on), true);
  }

  /** 当前是否标方向（供测试/调试） */
  get dirMarkEnabled(): boolean {
    return this.dirMark;
  }

  /** 当前是否 HEX 显示模式（日志捕获据此决定写 raw_hex 还是 text） */
  get hexView(): boolean {
    return this.hexDisplay;
  }

  /** 现存行数 */
  get lineCount(): number {
    return this.rows.length;
  }

  /** 自清空以来收到的总行数，含已丢弃的：只增不减，可以拿来算「新到了几行」 */
  get total(): number {
    return this.rows.length + this.cut;
  }

  /** 内容不满一屏，没有可以往回翻的 */
  get fits(): boolean {
    return this.view.scrollHeight <= this.view.clientHeight + 2;
  }

  /** 快捷过滤的写法有错，暂按普通文字匹配 */
  get filterInvalid(): boolean {
    return !!this.quickFilter && !this.quickFilter.regex;
  }

  /** 自清空以来因超出上限而丢弃的行数 */
  get droppedCount(): number {
    return this.cut;
  }

  /** 「更早的 n 行已丢弃」的说明文字（没丢过 = 空串） */
  get cutText(): string {
    return this.cut ? t("log.cut", { n: fmtCount(this.cut), max: fmtCount(this.maxRows) }) : "";
  }

  /**
   * 快捷过滤：命中才显示（空 = 全显）。
   * 每页高度都随可见行数变，必须整体重估：留着旧高度会撑出大片空白，把命中行挤出视口。
   */
  setQuickFilter(pattern: string) {
    this.reflow(() => {
      this.quickFilter = compileQuickFilter(pattern);
      for (const row of this.rows) row.vis = this.rowVisible(row);
      this.scanFind();
    }, true);
    if (this.findRegex) this.onFindChange?.();
  }

  // ── 查找（Ctrl+F）：定位分布 ──
  // 与「快捷过滤」相反：过滤是从视图中剔除，查找是**全部保留 + 高亮命中**。
  // 因此这里只往命中行加类、给片段套 <mark>，行数与会话内容完全不变。

  /** 注入变更回调（分布刻度与计数文案由 main 统一渲染） */
  bindFindUi(onChange: () => void): void {
    this.onFindChange = onChange;
  }

  /** 命中行下标（供 main 画分布刻度与计数） */
  get findMatches(): readonly number[] {
    return this.findHits;
  }

  get findCurrent(): number {
    return this.findCur;
  }

  /** 当前查找词（用于状态提示） */
  get findQuery(): string {
    return this.findText;
  }

  /** 该行是否命中（被快捷过滤掉的行不算，跳过去也看不见） */
  private rowHits(row: Row): boolean {
    const re = this.findRegex;
    if (!re || !row.vis) return false;
    re.lastIndex = 0;
    return re.test(this.rowSearchText(row));
  }

  /** 查找的检索面：与当前显示一致（HEX 模式检索 HEX 串，否则检索解码文本） */
  private rowSearchText(row: Row): string {
    return this.hexDisplay && !row.note ? row.rawHex || "" : row.text;
  }

  /**
   * 设置查找词并全量重扫。
   * 全量扫描（而非仅扫已挂载 chunk）是刻意的：只有扫完全部行，才能算出总命中数与
   * 分布刻度；代价是 O(行数) 的正则匹配，对数万行日志仍在毫秒级。
   */
  setFind(pattern: string) {
    const p = pattern.trim();
    if (!p) {
      this.clearFind();
      return;
    }
    // 与快捷过滤同策略：非法正则退化为转义后的子串匹配
    try {
      this.findRegex = new RegExp(p, "gi");
    } catch {
      this.findRegex = new RegExp(escapeRegExp(p), "gi");
    }
    this.findText = p;
    this.reflow(() => this.scanFind(), true);
    this.onFindChange?.();
  }

  clearFind() {
    if (!this.findRegex) return;
    this.reflow(() => {
      this.findRegex = null;
      this.findText = "";
      this.scanFind();
    }, true);
    this.onFindChange?.();
  }

  /** 全量重扫命中行 */
  private scanFind(): void {
    const hits: number[] = [];
    if (this.findRegex) {
      for (let i = 0; i < this.rows.length; i++) {
        if (this.rowHits(this.rows[i])) hits.push(i);
      }
    }
    this.findHits = hits;
    this.clampFindCur();
  }

  /** findCur 的语义是「在 findHits 中的序号」（findStep/渲染计数都按序号用），命中集变化后只需
      夹回有效范围：改词时尽量停留在同一命中附近，而不是拿序号去和「行号」比对。 */
  private clampFindCur(): void {
    const n = this.findHits.length;
    this.findCur = n ? Math.min(Math.max(this.findCur, 0), n - 1) : -1;
  }

  /** 新到 / 续接的最后一行：增量更新命中集（行号递增，只可能动末尾） */
  private updateFindTail(rowIdx: number): void {
    const hits = this.findHits;
    const had = hits.length > 0 && hits[hits.length - 1] === rowIdx;
    const has = this.rowHits(this.rows[rowIdx]);
    if (has && !had) hits.push(rowIdx);
    else if (!has && had) hits.pop();
    if (has !== had) this.clampFindCur();
  }

  /** 数据流引起的命中 / 总行数变化：合并到每秒几次再通知 */
  private notifyFindSoon(): void {
    if (!this.findRegex || this.findTimer !== null) return;
    if (typeof window === "undefined" || typeof window.setTimeout !== "function") return;
    this.findTimer = window.setTimeout(() => {
      this.findTimer = null;
      this.onFindChange?.();
    }, 250);
  }

  /** 在命中之间跳转：dir=1 下一个 / -1 上一个。返回是否发生跳转 */
  findStep(dir: 1 | -1): boolean {
    if (this.renderPending) this.renderNow(); // 命中可能在还没渲染的行里
    if (!this.findHits.length) return false;
    const n = this.findHits.length;
    if (this.findCur < 0) {
      this.findCur = dir > 0 ? 0 : n - 1;
    } else {
      this.findCur = (this.findCur + dir + n) % n;
    }
    const rowIdx = this.findHits[this.findCur];
    // 只挪「当前命中」标记，不重渲染整窗；目标行若未挂载，装载时自会带上
    for (const el of Array.from(this.view.querySelectorAll(".log-line.find-current"))) el.classList.remove("find-current");
    this.lineAt(rowIdx)?.classList.add("find-current");
    this.scrollRowIntoView(rowIdx);
    this.onFindChange?.();
    return true;
  }

  /**
   * 滚动到指定行：先把所在页挂载并量出真实高度，再滚进视口。
   *
   * **不要用 `chunk.offsetTop + line.offsetTop` 求目标位置**：`.log-chunk` 是 `position: static`，
   * 两者相对同一个定位祖先，相加等于把偏移算两遍，跨页就翻倍偏下。一律用 `yOf()`（相对视口）。
   * 滚动后装载窗口随之变化，`alignWindow` 保证视口顶部那一行不动，落点因此不会漂。
   */
  private scrollRowIntoView(rowIdx: number) {
    if (rowIdx < 0 || rowIdx >= this.synced || !this.view.clientHeight) return;
    this.mountPage(Math.floor(rowIdx / this.rowsPerPage));
    const line = this.lineAt(rowIdx);
    if (!line) return;
    const y = this.yOf(line);
    const h = this.view.clientHeight;
    // 不在视口内 → 放到视口上 1/3 处，让上下文（前后各若干行）同时可见
    if (y < 0 || y + line.offsetHeight > h) this.view.scrollTop += y - Math.floor(h / 3);
    this.alignWindow(false);
    // 跳到历史命中 = 用户要看那里：不解锁的话，下一批数据就把视图拽回底部
    if (!this.isAtBottom()) {
      this.relockAllowed = true;
      this.setSticky(false);
    }
    this.saveReadPos();
  }

  /** 当前窗口的历史快照：沿用当前时间戳、HEX 显示、方向标记及快捷过滤状态 */
  historyText(): string {
    const lines: string[] = this.cut ? [t("log.cut.saved", { n: fmtCount(this.cut) })] : [];
    const head = lines.length;
    for (const row of this.rows) {
      if (!row.vis) continue;
      if (row.note) {
        lines.push(row.tsText ? `${row.tsText} ${row.text}` : row.text);
        continue;
      }
      const body = this.hexDisplay ? row.rawHex || t("log.empty") : row.text;
      const mark = this.dirMark ? dirGlyph(row.dir) + " " : "";
      lines.push(row.tsText ? row.tsText.padEnd(12) + " " + mark + body : mark + body);
    }
    return lines.length > head ? lines.join("\n") + "\n" : "";
  }

  /** 收到批量日志条目：入队数据模型 + 追加/刷新渲染（成本恒定，与总行数无关） */
  append(batch: EntriesBatch, skipped = 0) {
    this.holdTail();
    if (skipped) this.noteSkipped(t("log.skipped", { n: fmtCount(skipped) }), batch.epoch_anchor_ms);
    this.refreshRowHeight();
    // 选中态暂停：视图里有非空选区时，本批只入队数据、不动 DOM（延后到 flushPausedRenders）。
    // 否则续接行被重建、视口被贴底搬走，用户的选区当场报废。行数照常增长 → 数据不丢，只是晚显示。
    let paused = this.hasLiveSelection();
    for (const item of batch.items) {
      if (item.skipped) {
        this.noteSkipped(t("log.lost", { n: fmtCount(item.skipped) }), batch.epoch_anchor_ms);
        continue;
      }
      const isPartial = !!item.partial;
      if (this.pendingIdx >= 0 && this.pendingIdx < this.rows.length) {
        // 续接 pending 行（文本/段/HEX 都累积，渲染模式切换时两种数据都在）
        const row = this.rows[this.pendingIdx];
        const before = rowChars(row);
        row.text += item.text;
        if (row.rawHex && item.raw_hex) row.rawHex += " ";
        row.rawHex += item.raw_hex;
        for (const seg of item.segments) appendSegment(row.segments, seg);
        this.chars += rowChars(row) - before;
        row.vis = this.rowVisible(row);
        if (this.pendingIdx < this.synced) this.dirtyRow = this.pendingIdx;
        if (this.findRegex) this.updateFindTail(this.pendingIdx);
        if (!isPartial || isFull(row)) this.pendingIdx = -1;
        continue;
      }
      // 新行：初始时间戳串按入队时刻的模式生成；anchor 一并记录以便切换模式时重算历史
      const row: Row = {
        ts: item.ts_ms,
        anchor: batch.epoch_anchor_ms,
        tsText: this.formatTs(item.ts_ms, batch.epoch_anchor_ms),
        text: item.text,
        segments: item.segments.slice(),
        rawHex: item.raw_hex,
        dir: item.dir === "tx" ? "tx" : "rx", // 缺省/未知一律按接收，老后端也能用
        vis: true,
        no: this.nextNo++,
      };
      row.vis = this.rowVisible(row);
      this.rows.push(row);
      this.chars += rowChars(row);
      if (isPartial && !isFull(row)) this.pendingIdx = this.rows.length - 1;
      if (this.findRegex) this.updateFindTail(this.rows.length - 1);
    }
    this.notifyFindSoon();
    if (paused && (this.rows.length > this.maxRows * 2 || this.chars > this.maxChars * 2)) {
      // 选区一直留着，trim 就只能丢它前面的页：攒到两倍上限时放弃选区，内存优先
      this.pointerSelecting = false;
      window.getSelection?.()?.removeAllRanges();
      paused = false;
    }
    if (paused) this.trim(true);
    // 旧行在渲染时才丢：主线程忙到定时器迟迟轮不到时，超出两成就不再等
    else if (this.rows.length > Math.max(this.maxRows * 1.2, this.maxRows + this.rowsPerPage * 2) || this.chars > this.maxChars * 1.2)
      this.renderNow();
    else this.renderSoon();
  }

  /** 界面自己的一行说明（连上、断开…），带当时的时刻；设备发来的内容不受影响 */
  note(text: string): void {
    this.flushTail();
    this.writeNote(text, Date.now());
  }
  private writeNote(text: string, at: number): void {
    this.refreshRowHeight();
    this.noteSkipped(text, at);
    this.rows[this.rows.length - 1].tsText = clock(at);
    this.renderSoon();
  }

  /** 等着写的断开说明 */
  private tail: { text: string; at: number; timer: number } | null = null;
  /**
   * 断开的说明。断开的消息比旧链路最后几条数据先到，马上写会插进没收完的半行中间，
   * 所以等数据停下 0.4 秒再写（最多等 2 秒），时刻仍是断开的那一刻。
   */
  noteAfterTail(text: string): void {
    this.flushTail();
    this.tail = { text, at: Date.now(), timer: 0 };
    this.holdTail();
  }
  private holdTail(): void {
    if (!this.tail) return;
    window.clearTimeout(this.tail.timer);
    this.tail.timer = window.setTimeout(() => this.flushTail(), Math.max(0, Math.min(400, this.tail.at + 2000 - Date.now())));
  }
  private flushTail(): void {
    if (!this.tail) return;
    const { text, at, timer } = this.tail;
    window.clearTimeout(timer);
    this.tail = null;
    this.writeNote(text, at);
  }

  /** 被快捷过滤藏起来的行数 */
  get filteredCount(): number {
    if (!this.quickFilter) return 0;
    let n = 0;
    for (const row of this.rows) if (!row.vis) n++;
    return n;
  }

  /** 数据太快，此处跳过了一部分：占一行注明，不留看不出来的缺口。随本批一起渲染 */
  private noteSkipped(text: string, anchor: number): void {
    this.pendingIdx = -1;
    const row: Row = { ts: 0, anchor, tsText: "", text, segments: [{ text }], rawHex: "", dir: "rx", vis: true, note: true, no: this.nextNo++ };
    this.rows.push(row);
    this.chars += rowChars(row);
  }

  /** 渲染欠下的数据：歇够了立即做，否则等到点（见文件头「限流」） */
  private renderSoon(): void {
    if (this.renderTimer !== null) return;
    const wait = this.restUntil - performance.now();
    // 没有 ResizeObserver = 不做布局的桩环境，渲染成本没有意义，一律同步
    if (wait <= 0 || !this.ro) this.renderNow();
    else this.renderTimer = window.setTimeout(() => this.renderNow(), wait);
  }

  private renderNow(): void {
    this.stopRenderTimer();
    if (this.hasLiveSelection()) return this.trim(true); // 等待期间开始了选择：留给 flushPausedRenders
    const start = performance.now();
    this.fitPages();
    const calmed = this.flooded;
    // 恰好半页的连续批次也会挤满主线程，不能只靠单批渲染耗时触发限流。
    this.flooded = !!this.ro && this.rows.length - this.synced >= this.rowsPerPage / 2;
    this.catchUp();
    if (calmed && !this.flooded) this.alignWindow(this.autoscroll.checked); // 缓下来了：补回视口外的预渲染
    const end = performance.now();
    const cost = end - start;
    const rest = cost > RENDER_FREE_MS ? Math.min(cost * 2, 1000) : 0;
    this.restUntil = end + rest;
    // 数据可能就此停了，再来一次才知道
    if (this.flooded) this.renderTimer = window.setTimeout(() => this.renderNow(), Math.max(rest, 100));
  }

  private stopRenderTimer(): void {
    if (this.renderTimer !== null) window.clearTimeout(this.renderTimer);
    this.renderTimer = null;
  }

  /** 有数据还没渲染出来（限流等待中；测试用） */
  get renderPending(): boolean {
    return this.renderTimer !== null;
  }

  /** 把欠下的数据搬进布局、丢掉超出上限的旧行，再落位 */
  private catchUp(): void {
    // 粘底：只看开关，不看「原来是否在底部」——否则用户刻意取消勾选后，只要恰好停在底部就会被
    // 下一批数据拽走。partial 续接同样算「内容变高」：设备不换行、一直往同一行里灌数据时，
    // 一行都没新增，这一行却会折成几十上百个视觉行。
    if (!this.sync()) return;
    this.trim();
    this.alignWindow(this.autoscroll.checked);
    // 视图原本是空的（刚清空 / 过滤得一行不剩）时，新行出现不伴随滚动事件，得在这里记
    if (!this.autoscroll.checked) this.saveReadPos();
  }

  /**
   * 链路（重新）建立：上一条链路没写完的半行就此结束，新链路的第一行另起一行。
   * 在「建立」而非「断开」时调用：断开事件先于旧链路的最后几条日志到达，那时收尾会把一行拆成两行。
   */
  closeOpenRow(): void {
    this.flushTail();
    this.pendingIdx = -1;
  }

  /**
   * 超出上限 → 从最前面整页丢弃。攒够 5%（且至少一页）才丢一次，平摊到每行的开销可以忽略。
   * 视口里的内容不动；正在看的那几行恰好被丢掉时，停在新的最顶部。
   * paused（有选区）：只丢还没挂载的页，选区所在的节点不能动。
   */
  private trim(paused = false): void {
    const rpp = this.rowsPerPage;
    const overRows = this.rows.length >= this.maxRows + Math.max(this.maxRows * 0.05, rpp);
    if (!overRows && this.chars < this.maxChars * 1.05) return;
    let pages = overRows ? Math.floor((this.rows.length - this.maxRows) / rpp) : 0;
    let chars = this.chars;
    let most = this.pages.length - 1; // 最后一页总要留着
    if (paused) {
      const mounted = this.pages.findIndex((p) => p.mounted);
      if (mounted >= 0) most = Math.min(most, mounted);
    }
    let n = 0;
    for (let ci = 0; ci < most && (ci < pages || chars > this.maxChars); ci++) {
      for (const end = n + rpp; n < end; n++) chars -= rowChars(this.rows[n]);
    }
    pages = n / rpp;
    if (!pages) return;

    const anchor = this.following() ? null : this.captureAnchor();
    this.cutTs = this.rows[n - 1].ts;
    this.rows.splice(0, n);
    this.chars = chars;
    this.cut += n;
    this.synced -= n;
    if (this.pendingIdx >= 0) this.pendingIdx -= n;
    this.dirtyRow = Math.max(-1, this.dirtyRow - n);
    if (this.readPos) this.readPos.row = Math.max(-1, this.readPos.row - n);
    for (const page of this.pages.splice(0, pages)) page.el.remove();
    this.pages.forEach((page, ci) => (page.el.dataset.chunk = String(ci)));
    this.cutFindHits(n);
    this.showCutNote();
    if (anchor) {
      anchor.row -= n;
      this.restoreAnchor(anchor);
    }
  }

  /** 前 n 行没了：命中集同步前移。当前命中还在就仍是它，不在了落到现存的第一个命中 */
  private cutFindHits(n: number): void {
    if (!this.findHits.length) return;
    let gone = 0;
    while (gone < this.findHits.length && this.findHits[gone] < n) gone++;
    this.findHits = this.findHits.slice(gone).map((i) => i - n);
    const lost = this.findCur < gone;
    this.findCur -= gone;
    this.clampFindCur();
    if (lost && this.findCur >= 0) this.lineAt(this.findHits[this.findCur])?.classList.add("find-current");
    this.notifyFindSoon();
  }

  /** 视图最顶部的一行说明：更早的 n 行已丢弃 */
  private showCutNote(): void {
    if (!this.cutNote) {
      this.cutNote = document.createElement("div");
      this.cutNote.className = "log-cut";
      this.cutNote.title = t("log.cut.title");
      this.view.prepend(this.cutNote);
    }
    this.cutNote.textContent = this.cutText;
  }

  /**
   * 把尚未反映的数据变化搬进布局：续接过的行就地重建，新行接到已挂载的页尾，
   * 其余页只记占位高度（一批几万行也只多几个空容器）。返回是否有变化。
   */
  private sync(): boolean {
    const from = this.synced;
    const to = this.rows.length;
    const dirty = this.dirtyRow;
    if (dirty < 0 && from === to) return false;
    const rowH = this.typicalRowHeight(); // 趁行数与实测高度还对得上时取
    this.dirtyRow = -1;
    this.synced = to;
    const touched: Page[] = [];
    if (dirty >= 0) {
      const page = this.pages[Math.floor(dirty / this.rowsPerPage)];
      if (page.mounted) {
        const old = this.lineAt(dirty);
        if (!this.rows[dirty].vis) old?.remove();
        else if (!old) page.el.appendChild(this.createLine(dirty)); // 续接的总是已反映的最后一行，新行还没接上来
        else this.extendLine(old, dirty);
        touched.push(page);
      }
    }
    for (let ci = Math.floor(from / this.rowsPerPage); ci * this.rowsPerPage < to; ci++) {
      let page = this.pages[ci];
      if (!page) {
        const el = document.createElement("div");
        el.className = "log-chunk";
        el.dataset.chunk = String(ci);
        this.view.appendChild(el);
        page = this.pages[ci] = { el, mounted: false, h: 0 };
      }
      const start = Math.max(from, ci * this.rowsPerPage);
      const end = Math.min(to, (ci + 1) * this.rowsPerPage);
      // 跟随中，后面还有整整一页以上：这一页马上要滚出视口，别建了又拆
      if (page.mounted && to - end > this.rowsPerPage && this.following()) this.unmount(page);
      if (page.mounted) {
        page.el.appendChild(this.renderRows(start, end));
        touched.push(page);
      } else {
        this.setPlaceholder(page, page.h + this.visibleCount(start, end) * rowH);
      }
    }
    for (const page of touched) this.measure(page);
    return true;
  }

  /** rows[start, end) 中可见行的 DOM */
  private renderRows(start: number, end: number): DocumentFragment {
    const frag = document.createDocumentFragment();
    for (let i = start; i < end; i++) if (this.rows[i].vis) frag.appendChild(this.createLine(i));
    return frag;
  }

  private visibleCount(start: number, end: number): number {
    let n = 0;
    for (let i = start; i < end; i++) if (this.rows[i].vis) n++;
    return n;
  }

  /** 第 ci 页已反映到布局里的行区间 */
  private pageRange(ci: number): [number, number] {
    const start = ci * this.rowsPerPage;
    return [start, Math.min(start + this.rowsPerPage, this.synced)];
  }

  /** 行对应的 DOM（未挂载 / 被过滤 → undefined）。页内按行号升序，过滤时有缺号 → 二分 */
  private lineAt(rowIdx: number): HTMLElement | undefined {
    if (rowIdx < 0) return undefined;
    const page = this.pages[Math.floor(rowIdx / this.rowsPerPage)];
    if (!page?.mounted) return undefined;
    const lines = page.el.children;
    let lo = 0;
    let hi = lines.length - 1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      const at = this.rowOf(lines[mid] as HTMLElement);
      if (at === rowIdx) return lines[mid] as HTMLElement;
      if (at < rowIdx) lo = mid + 1;
      else hi = mid - 1;
    }
    return undefined;
  }

  /** DOM 行 → rows 下标 */
  private rowOf(line: HTMLElement): number {
    return Number(line.dataset.row) - this.cut;
  }

  /** 快捷过滤命中判定：渲染与导出共用，保证保存内容等同当前窗口。 */
  private rowVisible(row: Row): boolean {
    const f = this.quickFilter;
    if (!f || row.note) return true;
    return f.regex ? f.regex.test(row.text) : row.text.includes(f.text!);
  }

  /** 已挂载各页的平均行高（含折行）；还没有实测值时用单行高 */
  private typicalRowHeight(): number {
    let sum = 0;
    let rows = 0;
    for (let ci = 0; ci < this.pages.length; ci++) {
      if (!this.pages[ci].mounted) continue;
      const n = this.visibleCount(...this.pageRange(ci));
      if (n) sum += this.pages[ci].h;
      rows += n;
    }
    return rows > 0 && sum > 0 ? sum / rows : parseFloat(this.rowCss) || 0;
  }

  private setPlaceholder(page: Page, h: number): void {
    page.h = h;
    page.el.style.minHeight = h > 0 ? `${h}px` : "";
  }

  /** 实测已挂载页的高度。带小数读取：offsetHeight 取整，页数多了误差会累积成好几屏 */
  private measure(page: Page): void {
    if (!page.mounted || !this.view.clientHeight) return; // 不可见时量不出来，保留估算
    if (!page.el.childElementCount) {
      page.h = 0;
      return;
    }
    const h = parseFloat(window.getComputedStyle(page.el).height) || page.el.offsetHeight;
    page.h = h > 0 ? h : page.el.childElementCount * (parseFloat(this.rowCss) || 0); // 无布局环境按单行高估
  }

  /** 装载一页内容。高度由内容决定，撤掉占位；量不出布局时 h 沿用估算值 */
  private fillPage(ci: number): void {
    const page = this.pages[ci];
    page.el.replaceChildren(this.renderRows(...this.pageRange(ci)));
    page.el.style.minHeight = "";
    page.mounted = true;
  }

  /** 卸载内容，留下等高的占位 */
  private unmount(page: Page): void {
    page.mounted = false;
    page.el.replaceChildren();
    this.setPlaceholder(page, page.h);
  }

  private mountPage(ci: number): void {
    if (this.pages[ci].mounted) return;
    this.fillPage(ci);
    this.measure(this.pages[ci]);
  }

  /** 应当挂载的页区间；null = 保持现状 */
  private pageWindow(): [number, number] | null {
    const n = this.pages.length;
    const el = this.view;
    let first = n - 1;
    let last = n - 1;
    if (el.clientHeight) {
      // 用各页实际高度累加定位：长行折行、过滤后各页高度相差悬殊，不能按等高折算
      const top = el.scrollTop;
      const bottom = top + el.clientHeight;
      let y = this.cutNote?.offsetHeight ?? 0;
      first = -1;
      last = 0;
      for (let i = 0; i < n && y < bottom; i++) {
        y += this.pages[i].h;
        if (first < 0 && y > top) first = i;
        last = i;
      }
      if (first < 0) first = last;
    } else if (!this.autoscroll.checked) {
      return null; // 不可见且不跟随：新页只有占位，已挂载的页不会变多
    }
    // 视口上下各预渲染 2 页；每页行数设得很大时 1 页已足够，免得 DOM 上万行；数据来得很猛时不预渲染
    const buffer = this.flooded && this.following() ? 0 : this.rowsPerPage > 1000 ? 1 : 2;
    return [Math.max(0, first - buffer), Math.min(n - 1, last + buffer)];
  }

  /**
   * 装卸各页使窗口覆盖视口前后各 2 页，并守住位置：bottom = 贴底，否则视口顶部那一行不动。
   * 装载把估算高度换成实测值，几何随之改变，落点可能又到了窗口之外 → 迭代到不再装卸为止。
   * scrolling：由滚动事件触发，位置本来就对，没有装卸就不写 scrollTop（免得打断惯性 / 回弹）。
   */
  private alignWindow(bottom: boolean, scrolling = false): void {
    if (!this.pages.length) {
      if (bottom) this.scrollToBottom();
      return;
    }
    for (let round = 0; round < 6; round++) {
      if (bottom && !(scrolling && round === 0)) this.scrollToBottom();
      const win = this.pageWindow();
      if (!win) return;
      const add: number[] = [];
      const drop: Page[] = [];
      for (let i = 0; i < this.pages.length; i++) {
        const inWin = i >= win[0] && i <= win[1];
        if (inWin !== this.pages[i].mounted) inWin ? add.push(i) : drop.push(this.pages[i]);
      }
      if (!add.length && !drop.length) return;
      const anchor = bottom ? null : this.captureAnchor();
      for (const page of drop) this.measure(page);
      for (const ci of add) this.fillPage(ci);
      for (const page of drop) this.unmount(page);
      for (const ci of add) this.measure(this.pages[ci]);
      if (anchor) this.restoreAnchor(anchor);
    }
    if (bottom) this.scrollToBottom();
  }

  /**
   * 改变显示参数（过滤 / HEX / 时间戳 / 字号 / 分页…）后整体重排：阅读位置按行守住。
   * 用户主动改的，选中态暂停中也立即生效，先把欠下的数据补进来。
   */
  private reflow(change: () => void, refill = false, laidOut = true): void {
    this.sync();
    const bottom = this.following();
    // laidOut = false：布局在调用前就变了（字号），现量的已是另一行，用之前记下的
    const anchor = bottom ? null : (laidOut ? this.captureAnchor() : null) ?? this.readPos;
    change();
    if (refill) {
      for (let ci = 0; ci < this.pages.length; ci++) if (this.pages[ci].mounted) this.fillPage(ci);
    }
    this.remeasure();
    this.settle(bottom, anchor);
  }

  /** 已挂载的页按当前布局重测，未挂载的页按新的平均行高重估 */
  private remeasure(): void {
    for (const page of this.pages) this.measure(page);
    const rowH = this.typicalRowHeight();
    for (let ci = 0; ci < this.pages.length; ci++) {
      const page = this.pages[ci];
      const est = this.visibleCount(...this.pageRange(ci)) * rowH;
      if (!page.mounted) this.setPlaceholder(page, est);
      else if (!this.view.clientHeight) page.h = est;
    }
  }

  /** 重排后的落位：贴底，或把锚点行放回原处 */
  private settle(bottom: boolean, anchor: Anchor | null): void {
    // 两遍：下方各页还是偏矮的占位时，第一遍会被 scrollTop 上限截住，装载后才放得回去（已就位则空转）
    for (let i = 0; i < 2; i++) {
      if (!bottom && anchor && this.visible()) this.restoreAnchor(anchor);
      this.alignWindow(bottom);
    }
    if (bottom) return;
    this.readPos = anchor;
    this.saveReadPos();
  }

  private visible(): boolean {
    return this.view.clientHeight > 0;
  }

  /** 正在跟随最新（有选区时冻结视口，不贴底） */
  private following(): boolean {
    return this.autoscroll.checked && !this.hasLiveSelection();
  }

  /** 元素上缘相对视口上缘的偏移，单位与 scrollTop 一致（浏览器里的 CSS zoom 会放大 rect） */
  private yOf(el: HTMLElement): number {
    const view = this.view.getBoundingClientRect();
    const zoom = view.height / this.view.offsetHeight || 1;
    return (el.getBoundingClientRect().top - view.top) / zoom - this.view.clientTop;
  }

  /** 视口顶部那一行。落在未挂载的占位上时按比例折算成行号 */
  private captureAnchor(): Anchor | null {
    if (!this.visible()) return null;
    const top = this.view.scrollTop;
    let y = this.cutNote?.offsetHeight ?? 0;
    for (let ci = 0; ci < this.pages.length; ci++) {
      const page = this.pages[ci];
      const h = page.h;
      y += h;
      if (y <= top - 8 || !h) continue; // 容差：视口内边距 + 取整
      if (!page.mounted) {
        if (y <= top) continue;
        const [start, end] = this.pageRange(ci);
        const frac = Math.max(0, (top - (y - h)) / h);
        // 页首就在视口里（前面只有说明行 / 内边距）时保留这段距离，否则最顶部会被顶出去
        const off = Math.max(0, this.yOf(page.el));
        return { row: Math.min(end - 1, start + Math.floor(frac * (end - start))), off, h: 0 };
      }
      const lines = page.el.children;
      let lo = 0;
      let hi = lines.length;
      while (lo < hi) {
        const mid = (lo + hi) >> 1;
        const line = lines[mid] as HTMLElement;
        // 只在上内边距里露个边的不算：拿它守位，它一折行，真正在读的那行就被推走了
        if (this.yOf(line) + line.offsetHeight > 6) hi = mid;
        else lo = mid + 1;
      }
      const line = lines[lo] as HTMLElement | undefined;
      if (line) return { row: this.rowOf(line), off: this.yOf(line), h: line.offsetHeight };
    }
    return null;
  }

  /** 把锚点行放回原来的视口位置；该行已被过滤掉则取其后（没有则其前）最近的可见行 */
  private restoreAnchor(a: Anchor): void {
    if (a.row < 0) {
      this.view.scrollTop = 0;
      return;
    }
    let row = Math.min(a.row, this.synced - 1);
    if (row < 0) return;
    while (row < this.synced && !this.rows[row].vis) row++;
    if (row >= this.synced) row = Math.min(a.row, this.synced - 1);
    while (row >= 0 && !this.rows[row].vis) row--;
    if (row < 0) return;
    this.mountPage(Math.floor(row / this.rowsPerPage));
    const line = this.lineAt(row);
    if (!line) return;
    let off = row === a.row ? a.off : Math.max(0, a.off);
    // 原来只露出下半截的长行，重新折行后可能变矮：至少留一行高在视口里
    if (line.offsetHeight !== a.h) off = Math.max(off, Math.min(0, (parseFloat(this.rowCss) || 1) - line.offsetHeight));
    const delta = this.yOf(line) - off;
    if (Math.abs(delta) >= 0.5) this.view.scrollTop += delta;
  }

  private saveReadPos(): void {
    this.readPos = this.captureAnchor() ?? this.readPos; // 过滤得一行不剩时留着旧位置，取消过滤后回得去
  }

  /**
   * 监听滚动容器自身的尺寸变化，并在**宽度**变化时作废高度缓存。
   *
   * 为什么必须盯着它：`Page.h` 与占位容器的 `min-height` 都来自**实测值**，
   * 而实测高度取决于当时的容器宽度（长行折不折行）。宽度一变（开合侧栏、缩放窗口、
   * 拉伸浮窗），这些值就不再代表真实布局，而且**没有任何其他代码会知道**——
   * 行本身没变、数据没来、滚动事件也不会因为一次纯布局变化而必然发生。
   *
   * 不修的症状（2026-10 真实浏览器复现）：侧栏打开时某页被记成 2071px，关闭侧栏后
   * 宽布局下真实只有 950px，但占位容器仍按 2071px 撑着 —— scrollHeight 虚高 1824px，
   * 而"跟随最新"会一路贴底，正好落进这段被撑出来的空隙：收发区一行都看不见，
   * 数据却仍在到达、开关也没被关掉。点开侧栏（宽度又变）才会歪打正着地重新可见。
   *
   * jsdom 不做布局、也没有 ResizeObserver，此路径只能由真实浏览器回归覆盖
   * （见 scripts/log-resize-test.mjs）。
   */
  private observeSize() {
    if (this.ro) return; // 重复 observe 会叠加回调
    if (typeof ResizeObserver === "undefined") return;
    this.lastW = this.contentWidth();
    this.lastH = this.view.clientHeight;
    this.ro = new ResizeObserver(() => this.onViewResize());
    this.ro.observe(this.view);
  }

  /** 正文可用宽度。clientWidth 含内边距，而打开查找栏正是靠加内边距给刻度轨让位的 */
  private contentWidth(): number {
    const w = this.view.clientWidth;
    if (!w) return 0;
    const cs = window.getComputedStyle(this.view);
    return Math.max(1, w - (parseFloat(cs.paddingLeft) || 0) - (parseFloat(cs.paddingRight) || 0));
  }

  /** 容器尺寸变化：宽度变化 / 刚恢复可见 → 作废高度重测；仅高度变化 → 重排装载窗口即可 */
  private onViewResize(force = false) {
    const w = this.contentWidth();
    const h = this.view.clientHeight;
    if (!force && w === this.lastW && h === this.lastH) return;
    // 刚从 display:none 恢复（切标签页 / 切页面 / 浮窗收起）：隐藏期间尺寸是 0，高度全是估算。
    // resync() 会先把 lastW/lastH 归零来强制走这条分支：隐藏与恢复可能被 RO 合并掉，
    // 那时尺寸「看起来没变」，但该做的事一件没少。
    const resumed = this.lastW === 0 || this.lastH === 0;
    const widthChanged = this.lastW > 0 && w !== this.lastW;
    this.lastW = w;
    this.lastH = h;
    if (!this.rows.length) return;
    if (!w || !h) return; // 仍不可见：量不出任何东西，等下一次恢复
    // 位置以变化前记下的为准：此刻的 scrollTop 可能已被归零（换容器），也可能已对着另一行（重新折行）
    const bottom = this.following();
    const anchor = this.readPos;
    if (widthChanged || resumed) {
      this.refreshRowHeight(); // 字号可能随缩放一起变 → 先钉行高，再谈测量
      this.remeasure();
    }
    this.settle(bottom, anchor);
    if (this.findRegex) this.onFindChange?.(); // 刻度按轨道高度归一，隐藏期间轨道高度是 0
  }

  /**
   * 视图重新可见（切标签页 / 切页面 / 从爆炸视图或浮窗换容器）时由外部调用。
   *
   * 这是调用方对**事实**的断言（「刚才是隐藏的，现在可见了」），不能靠几何去推断：
   * `display:none` 期间主线程可能一直被占满（高频续接、大批量重渲染），于是
   * `ResizeObserver` 会把「隐藏 0×0」与「恢复」**合并成一次净变化为零的观测**——
   * 一次回调都不派发。若 `resync()` 仍按「尺寸变了才算恢复」判断，就会得出
   * 「什么都没变」而直接返回，贴底当场丢掉（macOS CI 上的失败即此）。
   * 因此这里先自报「无有效测量」，强制走重测 + 复位那条路。
   */
  resync(): void {
    this.lastW = 0;
    this.lastH = 0;
    this.onViewResize(true);
  }

  /** 新建一行 DOM（dataset.raw 供测试用；dataset.row 是累计行号，丢弃旧行后不变，供按行定位） */
  private createLine(rowIdx: number): HTMLElement {
    const row = this.rows[rowIdx];
    const div = document.createElement("div");
    div.className = "log-line";
    div.dataset.raw = row.text;
    div.dataset.row = String(this.cut + rowIdx);
    div.classList.toggle("log-note", !!row.note);
    // 查找高亮：命中行淡底，当前命中行重底（行本身照常显示，不做任何剔除）
    if (this.findRegex && this.rowHits(row)) {
      div.classList.add("find-hit");
      if (this.findHits[this.findCur] === rowIdx) div.classList.add("find-current");
    }
    if (row.tsText) {
      const ts = document.createElement("span");
      ts.className = "log-ts";
      ts.textContent = row.tsText;
      div.appendChild(ts);
    }
    // 方向列：定宽（见 styles.css .log-dir），所以有/无标记的行内容列都对齐。
    // 时间戳模式为 none 时时间戳列不存在，标记自然顶到行首 —— 仍输出（方向是行的事实，
    // 与"是否显示时间戳"无关）。
    if (this.dirMark && !row.note) {
      const dir = document.createElement("span");
      dir.className = "log-dir " + (row.dir === "tx" ? "dir-tx" : "dir-rx");
      dir.dataset.dir = row.dir;
      dir.textContent = dirGlyph(row.dir);
      dir.title = row.dir === "tx" ? t("log.dir.tx") : t("log.dir.rx");
      div.appendChild(dir);
    }
    const content = document.createElement("div");
    content.className = "log-content";
    div.appendChild(content);
    this.appendContentTo(content, row);
    return div;
  }

  /** 续接后更新已有的行。设备长时间不换行时一行可达上万段，纯文本显示只补新段，不整行重建 */
  private extendLine(line: HTMLElement, rowIdx: number): void {
    const row = this.rows[rowIdx];
    const content = line.lastElementChild!;
    const from = content.childElementCount - 1; // 最后一段可能被接长了
    if (this.hexDisplay || this.findRegex || from < 0) {
      line.replaceWith(this.createLine(rowIdx));
      return;
    }
    line.dataset.raw = row.text;
    content.children[from].textContent = row.segments[from].text;
    this.appendContentTo(content as HTMLElement, row, from + 1);
  }

  /** 把行内容（HEX 或第 from 段起的染色段）追加到给定内容块 */
  private appendContentTo(content: HTMLElement, row: Row, from = 0) {
    if (this.hexDisplay && !row.note) {
      // HEX 模式：原始字节十六进制（染色让位——二进制没有"颜色语义"）
      const s = document.createElement("span");
      s.className = "log-hex";
      const hex = row.rawHex || t("log.empty");
      if (this.findRegex) this.appendMarked(s, hex);
      else s.textContent = hex;
      content.appendChild(s);
      return;
    }
    for (let i = from; i < row.segments.length; i++) {
      const seg = row.segments[i];
      const s = document.createElement("span");
      // 自带底色的片段按原始 ANSI 色成对显示；其余字色随主题取可读的一套
      if (seg.fg) s.style.color = cssColor(seg.fg, !!seg.bg);
      if (seg.bg) s.style.backgroundColor = cssColor(seg.bg, true);
      if (seg.bold) s.classList.add("seg-bold");
      // 查找高亮：在**段落内部**套 <mark>，因此同一行的多个命中片段各自独立高亮，
      // 且不破坏 ANSI 染色（<mark> 为 inline，颜色继承自外层 span）。
      if (this.findRegex) this.appendMarked(s, seg.text);
      else s.textContent = seg.text;
      content.appendChild(s);
    }
  }

  /** 把 text 写入 parent，命中片段包 <mark class="find-mark">。
      按匹配位置切，不用 split()：检索词自带捕获组时，split 会把组内容也插进结果，正文就多出字来。 */
  private appendMarked(parent: HTMLElement, text: string) {
    const re = this.findRegex!;
    re.lastIndex = 0; // matchAll 从 lastIndex 起找，而 rowHits() 的 test() 会把它推后
    let at = 0;
    for (const m of text.matchAll(re)) {
      if (!m[0]) continue; // 空匹配（如 a*、^）没有可高亮的片段
      if (m.index > at) parent.appendChild(document.createTextNode(text.slice(at, m.index)));
      const mark = document.createElement("mark");
      mark.className = "find-mark";
      mark.textContent = m[0];
      parent.appendChild(mark);
      at = m.index + m[0].length;
    }
    if (at < text.length) parent.appendChild(document.createTextNode(text.slice(at)));
  }

  /** 生成时间戳串（入队时调用一次；重渲染复用 row.tsText，不重算 delta 基准） */
  private formatTs(tsMs: number, anchorMs: number): string {
    switch (this.getTsMode()) {
      case "relative":
        return `+${tsMs}ms`;
      case "delta": {
        const base = this.lastTs ?? tsMs;
        const d = tsMs - base;
        this.lastTs = tsMs;
        return d >= 0 ? `Δ+${d}ms` : `Δ${d}ms`;
      }
      case "none":
        return "";
      default: {
        // absolute：anchor(墙钟) + monotonic 偏移
        return clock(anchorMs + tsMs);
      }
    }
  }

  /** 时间戳模式切换：对全量历史按新模式重算时间戳串并重渲染（改格式对历史数据也生效）。
     delta 模式按行到达顺序重算差值链；链尾 lastTs 保留，新来的行继续接在链尾。 */
  setTsMode() {
    this.reflow(() => {
      this.lastTs = this.cutTs;
      for (const row of this.rows) if (!row.note) row.tsText = this.formatTs(row.ts, row.anchor);
    }, true);
  }

  /** 清空；返回撤销：把清掉的行按到达的先后放回去 */
  clear(): () => void {
    const { rows, chars, cut, cutTs } = this;
    this.reset();
    let used = false;
    return () => {
      if (used || !rows.length) return;
      used = true;
      const now = { rows: this.rows, chars: this.chars, cut: this.cut, cutTs: this.cutTs, lastTs: this.lastTs, open: this.pendingIdx };
      const later = now.rows.findIndex((r) => r.no > rows[0].no);
      const at = later < 0 ? now.rows.length : later; // 前面可能已有更早一次清空后放回来的行
      this.reset();
      this.rows = now.rows.slice(0, at).concat(rows, now.rows.slice(at));
      this.chars = chars + now.chars;
      this.cut = cut + now.cut;
      this.cutTs = at ? now.cutTs : cutTs;
      if (now.open >= 0) this.pendingIdx = now.open + (now.open >= at ? rows.length : 0);
      // 清空之后可能换过时间戳格式或过滤条件：按现在的重算
      this.setTsMode();
      if (!this.rows.some((r) => !r.note)) this.lastTs = now.lastTs;
      for (const row of this.rows) row.vis = this.rowVisible(row);
      if (this.cut) this.showCutNote();
      this.scanFind();
      this.renderNow();
      if (this.findRegex) this.onFindChange?.();
    };
  }

  private reset() {
    this.stopRenderTimer();
    this.flooded = false;
    this.restUntil = 0;
    this.view.replaceChildren();
    this.cutNote = null;
    this.cut = 0;
    this.cutTs = null;
    this.chars = 0;
    this.rows = [];
    this.rowsPerPage = this.setRpp;
    this.pages = [];
    this.synced = 0;
    this.dirtyRow = -1; // 选中态暂停的欠账一并作废：行都没了
    this.pendingIdx = -1;
    this.lastTs = null;
    this.readPos = null;
    this.stopSelectionProbe();
    // 检索词保留（新来的行照样查），旧命中作废
    this.findHits = [];
    this.findCur = -1;
    if (this.findRegex) this.onFindChange?.();
  }
}

/** 墙钟时刻：14:02:11.123 */
function clock(ms: number): string {
  const d = new Date(ms);
  const p = (n: number, w = 2) => String(n).padStart(w, "0");
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}.${p(d.getMilliseconds(), 3)}`;
}

/** 一行占用的字符数（总量上限按它累计） */
function rowChars(row: Row): number {
  return row.text.length + row.rawHex.length;
}

/** 已长到不能再续接（HEX 串每字节 3 字符） */
function isFull(row: Row): boolean {
  return row.text.length >= MAX_LINE_CHARS || row.rawHex.length >= MAX_LINE_CHARS * 3;
}

/** 千分位：105000 → 105,000 */
function fmtCount(n: number): string {
  return n.toLocaleString("en-US");
}

/** 续接一段：与末段同样式就并进去（逐字符到达的长行不会攒出成千上万个 span）。
    段对象与批数据共享，不能就地改 */
function appendSegment(segments: Row["segments"], seg: Row["segments"][number]): void {
  const last = segments[segments.length - 1];
  if (last && last.fg === seg.fg && last.bg === seg.bg && !last.bold === !seg.bold) {
    segments[segments.length - 1] = { ...last, text: last.text + seg.text };
  } else {
    segments.push(seg);
  }
}

/** 方向标记字形：← 接收（设备 → 主机）/ → 发送（主机 → 设备）。渲染与导出共用同一字形。 */
function dirGlyph(dir: "rx" | "tx"): string {
  return dir === "tx" ? "→" : "←";
}

/** 命名色 → CSS 颜色。色名与 Rust Palette 的 ANSI16 表一致；实际色值优先取 colors.css 的
    --ansi-*（随深浅主题调过对比度），这里的表是没有样式表时的兜底。 */
const NAMED_RGB: Record<string, string> = {
  black: "#000000", red: "#cc0000", green: "#00cc00", yellow: "#cccc00",
  blue: "#0000cc", magenta: "#cc00cc", cyan: "#00cccc", white: "#cccccc",
  gray: "#666666", bright_red: "#ff3333", bright_green: "#33ff33",
  bright_yellow: "#ffff33", bright_blue: "#3333ff", bright_magenta: "#ff33ff",
  bright_cyan: "#33ffff", bright_white: "#ffffff",
};

function cssColor(name: string, raw = false): string {
  if (name.startsWith("#")) return name;
  const rgb = NAMED_RGB[name];
  if (raw && rgb) return rgb;
  return rgb ? `var(--ansi-${name.replace("_", "-")}, ${rgb})` : "inherit";
}
