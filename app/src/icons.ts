// 图标：手绘的一套扁平线性图标，替代各平台长相不一、又不随主题变色的 Emoji。
// 约定：24×24 画布、内容落在 2..22、统一线宽、圆头圆角、只用 currentColor；
// 除小圆点（dot()）外不填充。全部由本项目自绘，不引第三方图标库。
//
// 用法：
//   静态 HTML   <i data-icon="refresh" aria-hidden="true"></i> + applyIcons(root)
//   模板字符串  `${icon("close")}`
//   DOM 拼装    btn.append(...iconText("add", "添加")) / iconEl("close")
// 图标与文字必须是兄弟元素：data-i18n 会整体改写 textContent，混在一起会被冲掉。

/** 全套统一线宽（24 画布下的单位） */
const STROKE = 1.75;

const p = (d: string) => `<path d="${d}"/>`;
const c = (x: number, y: number, r: number) => `<circle cx="${x}" cy="${y}" r="${r}"/>`;
const r = (x: number, y: number, w: number, h: number, rx = 1.5) =>
  `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="${rx}"/>`;
/** 唯一允许的填充：小圆点（指示、刻度、焊点） */
const dot = (x: number, y: number, rad = 1.25) =>
  `<circle cx="${x}" cy="${y}" r="${rad}" fill="currentColor" stroke="none"/>`;

const SHAPES = {
  // ── 侧栏页面 ──
  terminal: r(3, 4, 18, 16, 2) + p("M7 9l3 3-3 3M12.5 15H17"),
  transfer: p("M4 8h16M16 4l4 4-4 4M20 16H4M8 12l-4 4 4 4"),
  plot: p("M4 4v16h16M7.5 14.5c1.3-5.5 3-7 4.5-3.5s3 3 4-0.5S18.5 6 20 6"),
  stats: p("M4 4v16h16M8.5 16v-3M13 16V8M17.5 16v-5.5"),
  flash: r(6, 6, 12, 12, 2) + p("M12 9v5.5M9.7 12.4L12 14.7l2.3-2.3M9.5 3v3M14.5 3v3M9.5 18v3M14.5 18v3M3 9.5h3M3 14.5h3M18 9.5h3M18 14.5h3"),
  protocol: r(9, 3, 6, 5) + r(3, 16, 6, 5) + r(15, 16, 6, 5) + p("M12 8v4M6 16v-4h12v4"),
  tools: r(3, 8, 18, 12, 2) + p("M8.5 8V6a2 2 0 0 1 2-2h3a2 2 0 0 1 2 2v2M3 13.5h6.5M14.5 13.5H21M9.5 12h5v3h-5z"),
  settings: p("M9.5 5.7L9.6 2.9L14.4 2.9L14.5 5.7L16.2 6.7L18.7 5.4L21.1 9.6L18.7 11L18.7 13L21.1 14.4L18.7 18.6L16.2 17.3L14.5 18.3L14.4 21.1L9.6 21.1L9.5 18.3L7.8 17.3L5.3 18.6L2.9 14.4L5.3 13L5.3 11L2.9 9.6L5.3 5.4L7.8 6.7z") + c(12, 12, 2.9),

  // ── 通用操作 ──
  refresh: p("M19.5 12a7.5 7.5 0 1 1-2.6-5.7L19.5 8.5M19.5 4v4.5H15"),
  close: p("M6 6l12 12M18 6L6 18"),
  add: p("M12 5v14M5 12h14"),
  minus: p("M5 12h14"),
  check: p("M5 12.5l4.5 4.5L19 7.5"),
  trash: p("M4 6.5h16M9 6.5V4h6v2.5M6 6.5l1 13.5h10l1-13.5M10 10.5v5.5M14 10.5v5.5"),
  search: c(10.5, 10.5, 6.5) + p("M15.3 15.3L20.5 20.5"),
  "zoom-in": c(10.5, 10.5, 6.5) + p("M15.3 15.3L20.5 20.5M10.5 7.8v5.4M7.8 10.5h5.4"),
  "zoom-out": c(10.5, 10.5, 6.5) + p("M15.3 15.3L20.5 20.5M7.8 10.5h5.4"),
  filter: p("M3.5 5h17l-6.5 8v6l-4 2v-8z"),
  send: p("M20.5 3.5L3.5 10l7 3.5 3.5 7zM20.5 3.5l-10 10"),
  "send-file": p("M12 21H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h6l5 5v3M13 3v5h5M12 16h9M17.5 12.5L21 16l-3.5 3.5"),
  save: p("M4 6a2 2 0 0 1 2-2h10l4 4v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2zM8 4v4.5h6.5V4M7.5 20v-6h9v6"),
  download: p("M12 4v11M7.5 10.5L12 15l4.5-4.5M4 16.5V20h16v-3.5"),
  upload: p("M12 15V4M7.5 8.5L12 4l4.5 4.5M4 16.5V20h16v-3.5"),
  image: r(3, 4, 18, 16, 2) + c(8.5, 9.5, 1.75) + p("M3.5 18l5-4.5 3 2.5 4.5-5 4.7 5"),
  "file-text": p("M7 3h7l5 5v11a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM14 3v5h5M8.5 12.5h7M8.5 16.5h5"),
  "file-csv": p("M7 3h7l5 5v11a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM14 3v5h5M8.5 13h7M8.5 16.7h7M12 11v7.5"),
  folder: p("M3 7a2 2 0 0 1 2-2h4.5l2 2.5H19a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"),
  copy: r(8.5, 8.5, 12, 12, 2) + p("M5.5 15.5a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2"),
  duplicate: r(8.5, 8.5, 12, 12, 2) + p("M5.5 15.5a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2M14.5 11.7v5.6M11.7 14.5h5.6"),
  cut: c(6, 6.5, 2.75) + c(6, 17.5, 2.75) + p("M8.4 8L20 17.5M8.4 16L20 6.5"),
  paste: r(5, 5, 14, 16, 2) + p("M9 5a2 2 0 0 1 2-2h2a2 2 0 0 1 2 2v2H9zM8.5 12h7M8.5 16h4.5"),
  "select-all": p("M4 7.5V6a2 2 0 0 1 2-2h1.5M16.5 4H18a2 2 0 0 1 2 2v1.5M20 16.5V18a2 2 0 0 1-2 2h-1.5M7.5 20H6a2 2 0 0 1-2-2v-1.5M10.8 4h2.4M10.8 20h2.4M4 10.8v2.4M20 10.8v2.4") + r(8, 8, 8, 8, 1),
  rename: p("M4 20l1-4.5L16 4.5l3.5 3.5-11 11zM13.5 7l3.5 3.5"),
  "close-others": r(3, 9, 12, 11, 2) + p("M7 9V6a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2M7 12.5l4 4M11 12.5l-4 4"),
  "close-right": r(3, 5.5, 8, 13, 1.5) + p("M14.5 9l6 6M20.5 9l-6 6"),
  pin: p("M8.5 3.5h7M9.5 3.5v6L6 13.5h12l-3.5-4v-6M12 13.5V21"),
  external: p("M10 5H6a2 2 0 0 0-2 2v11a2 2 0 0 0 2 2h11a2 2 0 0 0 2-2v-4M13.5 4H20v6.5M20 4l-9 9"),
  more: dot(5.5, 12, 1.5) + dot(12, 12, 1.5) + dot(18.5, 12, 1.5),
  help: c(12, 12, 9) + p("M9.3 9.6a2.7 2.7 0 1 1 4 2.4c-.9.5-1.3 1-1.3 2") + dot(12, 16.8),
  info: c(12, 12, 9) + p("M12 11v5.5") + dot(12, 7.7),
  warning: p("M12 4L2.8 19.5h18.4zM12 10v4.5") + dot(12, 17),
  plug: p("M9 3v5M15 3v5M6 8h12v3a6 6 0 0 1-12 0zM12 17v4"),

  // ── 方向 ──
  "arrow-up": p("M12 20V4.5M6 10.5l6-6 6 6"),
  "arrow-down": p("M12 4v15.5M6 13.5l6 6 6-6"),
  "arrow-left": p("M20 12H4.5M10.5 6l-6 6 6 6"),
  "arrow-right": p("M4 12h15.5M13.5 6l6 6-6 6"),
  "chevron-up": p("M6 15l6-6 6 6"),
  "chevron-down": p("M6 9l6 6 6-6"),
  "chevron-left": p("M15 6l-6 6 6 6"),
  "chevron-right": p("M9 6l6 6-6 6"),

  // ── 波形 / 视图控制 ──
  play: p("M7.5 4.5l11.5 7.5-11.5 7.5z"),
  pause: r(6, 5, 4, 14, 1) + r(14, 5, 4, 14, 1),
  stop: r(5.5, 5.5, 13, 13, 2),
  record: c(12, 12, 8) + dot(12, 12, 3.5),
  live: dot(12, 12, 2.25) + p("M8.1 8.1a5.5 5.5 0 0 0 0 7.8M15.9 8.1a5.5 5.5 0 0 1 0 7.8M5.3 5.3a9.5 9.5 0 0 0 0 13.4M18.7 5.3a9.5 9.5 0 0 1 0 13.4"),
  fit: p("M4 9V4h5M15 4h5v5M20 15v5h-5M9 20H4v-5M4.5 4.5l5 5M19.5 4.5l-5 5M19.5 19.5l-5-5M4.5 19.5l5-5"),
  crosshair: c(12, 12, 6) + p("M12 2.5v5M12 16.5v5M2.5 12h5M16.5 12h5") + dot(12, 12, 1),
  measure: p("M4 4v16M20 4v16M7.5 12h9M10.3 9.2L7.5 12l2.8 2.8M13.7 9.2l2.8 2.8-2.8 2.8"),
  layers: p("M12 3.5L3 8.5l9 5 9-5zM3.5 13l8.5 4.7 8.5-4.7M3.5 17l8.5 4.5 8.5-4.5"),
  rows: r(3, 4, 18, 7, 1.5) + r(3, 13, 18, 7, 1.5),
  bars: r(3.5, 11, 4.5, 9, 1) + r(9.75, 4, 4.5, 16, 1) + r(16, 8, 4.5, 12, 1),
  sliders: p("M4 6.5h8M17 6.5h3M4 12h2M11 12h9M4 17.5h9M18 17.5h2") + c(14.5, 6.5, 2.4) + c(8.5, 12, 2.4) + c(15.5, 17.5, 2.4),
  eye: p("M2.5 12C5 7.7 8.2 5.5 12 5.5s7 2.2 9.5 6.5c-2.5 4.3-5.7 6.5-9.5 6.5S5 16.3 2.5 12z") + c(12, 12, 3),
  "eye-off": p("M9.8 5.8A9.6 9.6 0 0 1 12 5.5c3.8 0 7 2.2 9.5 6.5a16 16 0 0 1-2.8 3.6M6.3 7.3A15 15 0 0 0 2.5 12c2.5 4.3 5.7 6.5 9.5 6.5 1.9 0 3.6-.5 5.2-1.6M10 9.8a3 3 0 0 0 4.2 4.2M4 4l16 16"),
  snowflake: p("M4.2 7.5L19.8 16.5M17.6 17.6L16.8 14.8L19.6 14M6.4 6.4L7.2 9.2L4.4 10M12 3L12 21M9.9 19.6L12 17.6L14.1 19.6M14.1 4.4L12 6.4L9.9 4.4M19.8 7.5L4.2 16.5M4.4 14L7.2 14.8L6.4 17.6M19.6 10L16.8 9.2L17.6 6.4"),
  lock: r(5, 11, 14, 9.5, 2) + p("M8 11V8a4 4 0 0 1 8 0v3M12 14.8v2.2"),
  unlock: r(5, 11, 14, 9.5, 2) + p("M8 11V7.5a4 4 0 0 1 7.6-1.7M12 14.8v2.2"),
  list: p("M8.5 6H20M8.5 12H20M8.5 18H20") + dot(4.5, 6) + dot(4.5, 12) + dot(4.5, 18),
  panel: r(3, 4, 18, 16, 2) + p("M15 4v16"),

  // ── 设置卡片 ──
  window: r(3, 4, 18, 16, 2) + p("M3 9h18") + dot(6.3, 6.5, 1) + dot(9.5, 6.5, 1),
  palette: p("M12 3.5a8.5 8.5 0 1 0 0 17c1.4 0 2-.8 2-1.8 0-1.6-1-1.7-1-3 0-1 .8-1.7 2-1.7h2.3c2 0 3.2-1.2 3.2-3C20.5 6.7 16.7 3.5 12 3.5z") + dot(7.5, 12.5) + dot(9, 8.2) + dot(13.3, 7) + dot(17, 9.6),
  decimal: r(2.5, 6, 6, 12, 3) + r(15.5, 6, 6, 12, 3) + dot(12, 17, 1.4),
  "log-capture": p("M5 11V5a2 2 0 0 1 2-2h7l5 5v3M14 3v5h5") + c(12, 17, 4.5) + dot(12, 17, 1.8),
  tiles: r(3, 4, 10, 16, 1.5) + r(15.5, 4, 5.5, 7, 1.5) + r(15.5, 13.5, 5.5, 6.5, 1.5),
  globe: c(12, 12, 9) + p("M3 12h18M12 3c-5 5-5 13 0 18M12 3c5 5 5 13 0 18"),
  robot: r(4, 8, 16, 12, 3) + p("M12 8V4.5M2 12.5v3M22 12.5v3M9.5 16.5h5") + dot(12, 3.7, 1.4) + dot(8.7, 12.5, 1.4) + dot(15.3, 12.5, 1.4),
  user: c(12, 8, 4) + p("M4 20.5c.6-4.3 3.7-6.5 8-6.5s7.4 2.2 8 6.5"),
  penguin: p("M12 3C8.9 3 7.5 5.2 7.5 8c0 3-2.5 4.5-2.5 7.5 0 3.5 3 5.5 7 5.5s7-2 7-5.5c0-3-2.5-4.5-2.5-7.5 0-2.8-1.4-5-4.5-5zM10.8 9.8L12 11.2l1.2-1.4M8.8 16.5a3.2 2.6 0 0 1 6.4 0 3.2 2.6 0 0 1-6.4 0z") + dot(10, 7.3, 1) + dot(14, 7.3, 1),

  // ── 工具页：器件与电路 ──
  "ic-555": r(6, 3, 12, 18, 1.5) + p("M10 3a2 2 0 0 0 4 0M3 7.5h3M3 12h3M3 16.5h3M18 7.5h3M18 12h3M18 16.5h3M9 15h1.5v-4.5h3V15H15"),
  attenuator: r(8, 3, 8, 5, 1) + r(2.5, 10, 4.5, 6.5, 1) + r(17, 10, 4.5, 6.5, 1) + p("M2 5.5h6M16 5.5h6M4.75 5.5V10M19.25 5.5V10M4.75 16.5V20.5M19.25 16.5V20.5M2 20.5h20"),
  battery: r(2, 7, 17, 10, 2) + p("M22 10.5v3M6 10.5v3M9.5 10.5v3M13 10.5v3"),
  capacitor: p("M2.5 12h7M14.5 12h7M9.5 5v14M14.5 5v14"),
  "capacitor-discharge": p("M12 2.5l8 3v6c0 5-3.3 8.3-8 10-4.7-1.7-8-5-8-10v-6zM7.5 12h2.8M13.7 12h2.8M10.3 8.5v7M13.7 8.5v7"),
  "current-divider": r(4, 9, 4.5, 6.5, 1) + r(15.5, 9, 4.5, 6.5, 1) + p("M12 2v3.5M6.25 9V5.5h11.5V9M6.25 15.5V21.5M17.75 15.5V21.5M4 19.25l2.25 2.25 2.25-2.25M15.5 19.25l2.25 2.25 2.25-2.25"),
  "voltage-divider": r(5, 4.5, 5, 5.5, 1) + r(5, 14, 5, 5.5, 1) + p("M7.5 2v2.5M7.5 10v4M7.5 19.5V22M7.5 12H17") + c(19, 12, 2) + dot(7.5, 12),
  antenna: p("M12 10v11M8 21h8M8.7 6.2a4.7 4.7 0 0 0 0 5.6M15.3 6.2a4.7 4.7 0 0 1 0 5.6M5.6 3.5a9 9 0 0 0 0 11M18.4 3.5a9 9 0 0 1 0 11") + dot(12, 9, 1.75),
  "log-linear": p("M4 4v16h16M8 16.5L19.5 5M5 17C5.5 9 10 5 19.5 5"),
  "rise-time": p("M2.5 19H8l7-14h6.5M8 5v3M8 11v2.5M15 11v2.5M15 16.5V19M8 21.7h7"),
  speaker: p("M3.5 9.5v5H7l5.5 4.5V5L7 9.5zM15.5 9a4.2 4.2 0 0 1 0 6M18.3 6.2a8.2 8.2 0 0 1 0 11.6"),
  led: p("M7 14.5V9a5 5 0 0 1 10 0v5.5M5 14.5h14M10 14.5V21M14 14.5V19M2.8 4.5l1.7 1.5M21.2 4.5L19.5 6M2 10h2M22 10h-2"),
  ohm: p("M4.5 20h5v-3a7.5 7.5 0 1 1 5 0v3h5"),
  "filter-curve": p("M4 4v16h16M7 8h5c4 0 3.5 7 7.5 8.5M12.5 11.5v1.5M12.5 15.5V17"),
  binary: r(4, 3.5, 6, 7, 2.5) + r(14, 13.5, 6, 7, 2.5) + p("M15.5 5l2-1.5v7M5.5 15l2-1.5v7"),
  "capacitor-parallel": p("M12 2v3.5M6 10V5.5h12V10M2.8 10h6.4M2.8 13.5h6.4M14.8 10h6.4M14.8 13.5h6.4M6 13.5v5h12v-5M12 18.5V22"),
  "resistor-parallel": r(3.75, 8.5, 4.5, 7, 1) + r(15.75, 8.5, 4.5, 7, 1) + p("M12 2v3.5M6 8.5v-3h12v3M6 15.5v3h12v-3M12 18.5V22"),
  reactance: p("M2 12h1.5a2.4 2.4 0 0 1 4.8 0 2.4 2.4 0 0 1 4.8 0H16M16 7v10M19.5 7v10M19.5 12H22"),
  "smd-resistor": r(2, 6.5, 20, 11, 1.5) + p("M6 6.5v11M18 6.5v11M9.2 10.7l1.3-.9v4.7") + r(12.5, 9.8, 2.8, 4.7, 1.4),
  "smd-capacitor": r(2, 6.5, 20, 11, 1.5) + p("M6 6.5v11M18 6.5v11M8.5 12h2.2M13.3 12h2.2M10.7 9.7v4.6M13.3 9.7v4.6"),
  "color-bands": r(5, 7.5, 14, 9, 3) + p("M2 12h3M19 12h3M9 7.5v9M12 7.5v9M15.5 7.5v9"),
  thermistor: r(5, 8.5, 14, 7, 1) + p("M2 12h3M19 12h3M4 20h3.5l10-16"),
  "rc-charge": p("M4 4v16h16M4.5 19.5C6 11 9.5 7 20 7M9.5 13.5v1.5M9.5 17v1"),
  "three-phase": p("M3 12C4 9.9 5 7.9 6 6.8C7 5.8 8 5.8 9 6.8C10 7.9 11 9.9 12 12C13 14.1 14 16.1 15 17.2C16 18.2 17 18.2 18 17.2C19 16.1 20 14.1 21 12M3 6.8C4 7.9 5 9.9 6 12C7 14.1 8 16.1 9 17.2C10 18.2 11 18.2 12 17.2C13 16.1 14 14.1 15 12C16 9.9 17 7.9 18 6.8C19 5.8 20 5.8 21 6.8M3 17.2C4 18.2 5 18.2 6 17.2C7 16.1 8 14.1 9 12C10 9.9 11 7.9 12 6.8C13 5.8 14 5.8 15 6.8C16 7.9 17 9.9 18 12C19 14.1 20 16.1 21 17.2"),
  wavelength: p("M3 9.5C4.5 7 6 4.5 7.5 4.5C9 4.5 10.5 7 12 9.5C13.5 12 15 14.5 16.5 14.5C18 14.5 19.5 12 21 9.5M3 17v4M21 17v4M3 19h18M5.5 17l-2.5 2 2.5 2M18.5 17l2.5 2-2.5 2"),
  "wire-gauge": c(12, 9, 6.5) + c(12, 6.8, 1.4) + c(10, 10.5, 1.4) + c(14, 10.5, 1.4) + p("M5.5 18v4M18.5 18v4M5.5 20h13"),
  microstrip: r(2.5, 10, 19, 7, 1) + r(5, 6, 5, 4, 0.5) + r(14, 6, 5, 4, 0.5) + p("M2.5 20.5h19"),
  "pcb-trace": r(3, 3, 18, 18, 2) + c(8, 8, 1.75) + c(16, 16, 1.75) + p("M9.75 8H13l3 3v3.25M3 13h3.5l4 4v4"),

  // ── 工具页：量纲换算与编码 ──
  ruler: r(2, 7.5, 20, 9, 1.5) + p("M6 7.5v3M10 7.5v4.5M14 7.5v3M18 7.5v4.5"),
  scale: p("M12 3.5V20M7.5 20h9M5 6.5h14M5.5 6.5L2.5 14M5.5 6.5l3 7.5M18.5 6.5l-3 7.5M18.5 6.5l3 7.5M2.5 14a3 2.6 0 0 0 6 0zM15.5 14a3 2.6 0 0 0 6 0z"),
  beaker: p("M5 3.5h14M7 3.5V18a2.5 2.5 0 0 0 2.5 2.5h5A2.5 2.5 0 0 0 17 18V3.5M7 11.5h10M13.5 7.5H17M13.5 15.5H17"),
  thermometer: p("M8 14.2V5.5a2.5 2.5 0 0 1 5 0v8.7a4 4 0 1 1-5 0zM10.5 9v7M16.5 5h3M16.5 8.5h2M16.5 12h3") + dot(10.5, 17.2, 1.6),
  gauge: p("M5.6 18.4a9 9 0 1 1 12.8 0M12 12l4-4.5M5.8 12h.7M17.5 12h.7M12 5.8v.7") + dot(12, 12, 1.6),
  bolt: p("M13.5 3L5.5 13.5H11L10 21l8.5-10.5H13z"),
  force: r(14, 6, 7.5, 12, 1.5) + p("M2.5 12h8M7.5 8.5L11 12l-3.5 3.5M2.5 21h19"),
  coil: p("M2 16h2.5V13a2.5 2.5 0 0 1 5 0 2.5 2.5 0 0 1 5 0 2.5 2.5 0 0 1 5 0v3H22M4.5 6.5h15"),
  fraction: p("M5.5 5.2L7.5 3.7v6.3M6 20L18 4M14.5 15.7c0-1.3 1-2.2 2.3-2.2s2.2.8 2.2 2c0 1.9-4.5 2.5-4.5 5h4.7"),
  checksum: p("M9 3.5L7 17M15.5 3.5L14.7 9.5M4 8h15.5M3 13h8.5M13 17.5l3 3 5.5-6"),
} as const satisfies Record<string, string>;

export type IconName = keyof typeof SHAPES;

export interface IconOptions {
  /** 像素尺寸；不给则由 CSS 的 --icon-size 决定（缺省 16px） */
  size?: number;
  /** 附加 class */
  cls?: string;
}

export const ICON_NAMES = Object.keys(SHAPES) as IconName[];

export function isIconName(name: string): name is IconName {
  return Object.prototype.hasOwnProperty.call(SHAPES, name);
}

/** 图标的 SVG 字符串。始终是装饰性的（aria-hidden），可读名称由按钮文字或 title 提供。 */
export function icon(name: IconName, opts: IconOptions = {}): string {
  const cls = `icon icon-${name}${opts.cls ? ` ${opts.cls}` : ""}`;
  const size = opts.size ? ` style="width:${opts.size}px;height:${opts.size}px"` : "";
  return (
    `<svg class="${cls}"${size} viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor"` +
    ` stroke-width="${STROKE}" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">` +
    `${SHAPES[name]}</svg>`
  );
}

/** 图标元素（DOM 拼装用） */
export function iconEl(name: IconName, opts?: IconOptions): SVGElement {
  const tpl = document.createElement("template");
  tpl.innerHTML = icon(name, opts);
  return tpl.content.firstElementChild as SVGElement;
}

/** 图标 + 独立文字元素：btn.append(...iconText("add", "添加")) */
export function iconText(name: IconName, text: string): [SVGElement, HTMLSpanElement] {
  const span = document.createElement("span");
  span.textContent = text;
  return [iconEl(name), span];
}

/**
 * 把 root 内的 `<i data-icon="…">` 占位填成 SVG；已填过的跳过，可重复调用。
 * 会话模板在克隆前先填好，之后每个标签页克隆出来就带图标，不会闪一下。
 */
export function applyIcons(root: ParentNode = document): void {
  root.querySelectorAll<HTMLElement>("[data-icon]").forEach((el) => {
    const name = el.dataset.icon ?? "";
    if (!isIconName(name) || el.querySelector(`svg.icon-${name}`)) return;
    el.innerHTML = icon(name);
  });
}
