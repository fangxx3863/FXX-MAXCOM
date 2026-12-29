// 与 Rust 侧 DTO 逐字段对齐（serde 序列化形态），改 Rust 必须同步这里

export type Parity = "none" | "even" | "odd";
export type StopBits = "1" | "2";
export type FlowControl = "none" | "software" | "hardware";

export interface SshForward {
  local_port: number;
  remote_port: number;
}

/** 桌面端显式连接选项，独立于通用 ConnConfig。 */
export interface SshOptions {
  sshKey?: { path: string; passphrase?: string };
  sshForwards: SshForward[];
}

export type ConnConfig =
  | { type: "serial"; port: string; baud: number; data_bits: number; parity: Parity; stop_bits: StopBits; flow_control: FlowControl }
  | { type: "tcp_client"; host: string; port: number }
  | { type: "tcp_server"; host: string; port: number }
  | { type: "udp_client"; host: string; port: number }
  | { type: "ssh"; host: string; port: number; username: string; password?: string; cols?: number; rows?: number }
  | { type: "telnet"; host: string; port: number; cols?: number; rows?: number }
  | { type: "rtt"; probe_selector: string; chip: string; up_channel: number; down_channel: number; rtt_address?: number | null }
  // WinUSB/libusb 类原始 USB：interface=null 自动挑接口；out_ep/in_ep 0=自动；serial 同 hid
  | { type: "winusb"; vid: number; pid: number; interface?: number | null; out_ep?: number; in_ep?: number; serial?: string | null }
  // HID：serial 非空按序列号精确匹配；interface / usage 区分复合设备的各部分，null = 第一个相符的
  | { type: "hid"; vid: number; pid: number; serial?: string | null; report_id?: number; strip_report_id?: boolean; interface?: number | null; usage_page?: number | null; usage?: number | null };

/** 枚举到的 USB 接口（winusb 设备下拉：选设备后选接口） */
export interface UsbInterfaceInfo {
  number: number;
  class: number;
  subclass: number;
  protocol: number;
}

/** 枚举到的 USB 设备（winusb 设备下拉） */
export interface UsbDeviceInfo {
  vid: number;
  pid: number;
  manufacturer: string;
  product: string;
  serial: string;
  interfaces: UsbInterfaceInfo[];
}

/** 枚举到的 HID 设备（hid 设备下拉） */
export interface HidDeviceInfo {
  vid: number;
  pid: number;
  manufacturer: string;
  product: string;
  serial: string;
  usage_page: number;
  usage: number;
  interface_number: number;
}

export interface FlashConfig {
  probe_selector: string;
  chip: string;
  path: string;
  /** "auto" 或 "elf" / "hex" / "bin" / "uf2" */
  format?: string;
  /** BIN 基址（仅 format=bin 时有效） */
  bin_base_address?: number | null;
  verify?: boolean;
  reset?: boolean;
  /** 先擦除整片（连同 bootloader、参数区）；默认只擦固件覆盖到的扇区 */
  chip_erase?: boolean;
}

/** 串口文件传输协议（烧录页 BL 交互，复用当前会话连接） */
export type ModemProtocol = "xmodem" | "ymodem" | "zmodem";

/** 烧录进度事件（后端 flashing::FlashProgressDto → flash://progress 事件负载） */
export interface FlashProgressDto {
  /** 事件类型：layout | add | started | progress | finished | failed | message */
  kind: string;
  /** 操作阶段：erase | fill | program | verify | ""（未知） */
  operation: string;
  /** progress 时已处理字节；finished 时为该阶段总字节 */
  size: number;
  /** 操作总量（未知为 0，前端据此显示不确定进度） */
  total: number;
  /** 附加消息（DiagnosticMessage / failed 详情） */
  message: string;
}

export interface ProbeInfo {
  selector: string;
  identifier: string;
  vendor_id: string;
  product_id: string;
  serial: string;
}

/** probe-rs 内置芯片家族（家族 → 目标芯片变体），对应 `list_chips` */
export interface ChipFamilyInfo {
  family: string;
  variants: string[];
}

export interface PortInfo {
  device: string;
  description: string;
  usb_product?: string;
  system_generic?: boolean;
}

export interface SendPayload {
  text?: string;
  hex?: string;
  newline: string;
  /** 本次发送是否参与本地回显（收发模式「本地回显」开关；发文件/终端/Modbus 不传） */
  echo?: boolean;
}

export interface ColoredSegment {
  text: string;
  fg?: string;
  bg?: string;
  bold?: boolean;
}

export interface LogEntryDto {
  ts_ms: number;
  text: string;
  segments: ColoredSegment[];
  /** 续行后按整行重算的染色段。text、raw_hex、segments 仍然只含本次增量。 */
  repaint?: ColoredSegment[];
  raw_hex: string;
  /** 未换行结束的部分行（line 分包空闲封行刷出）：应续接到当前行，而非断行 */
  partial?: boolean;
  /**
   * 数据来源方向：`rx` = 设备发来（缺省），`tx` = 本机发送后由「本地回显」回流。
   * 收发区据此在时间戳后标 ←/→ 区分两条来源（同一管线上跑的字节，不标就分不出来）。
   */
  dir?: "rx" | "tx";
  /** 不为 0：不是数据，而是缺口——引擎来不及处理，此处跳过了这么多字节 */
  skipped?: number;
}

export interface EntriesBatch {
  epoch_anchor_ms: number; // absolute 模式：wall = anchor + ts_ms
  items: LogEntryDto[];
}

/** 连接阶段（引擎上报；驱动连接按钮与指示灯状态机） */
export type ConnPhase =
  | "disconnected"
  | "connecting" // 正在建立连接（按钮 = 取消 + 转圈）
  | "reconnecting" // 掉线后自动重连中（按钮 = 取消 + 转圈）
  | "connected"
  | "failed" // 异常结束且不会自动恢复
  | "cancelled"; // 用户主动取消本次连接尝试

export interface ConnState {
  /** 链路是否可用（自动重连退避期间为 false） */
  connected: boolean;
  label: string;
  error?: string;
  phase?: ConnPhase;
  /** 自动重连已尝试次数（phase = reconnecting 时有意义） */
  attempt?: number;
  /**
   * 实际链路类型（后端 `ConnConfig::kind()` 的取值，与 ConnConfig 的 type 判别值一致）。
   * 仅在链路建立 / 重连中时给出 —— 顶栏「连接类型」下拉据此回填，
   * 因为连接可能是 MCP/AI 侧发起的，未必等于用户上次在下拉里的选择。
   */
  kind?: ConnKind | "replay"; // 回放是只读输入源，不能回填成下一次连接的传输类型
  /** TCP 服务器的当前客户端。监听中但尚未接入时为空。 */
  tcp_peer?: string;
  /** 链路正常但需要用户知道的状况（目标停在断点、RTT 因烧录暂停等）；解除后随下一条状态消失 */
  notice?: string;
}

/** 连接类型 = ConnConfig 的 `type` 判别值（与后端 `ConnConfig::kind()` 逐字一致） */
export type ConnKind = ConnConfig["type"];

export interface StatsSnapshot {
  rx_bytes: number;
  tx_bytes: number;
  rx_rate_kbs: number;
  tx_rate_kbs: number;
  crc_errors: number;
  frame_errors: number;
}

export type DType = "int8" | "uint8" | "int16" | "uint16" | "int32" | "uint32" | "int64" | "uint64" | "float32" | "float64";

export type DataFormat =
  | { type: "simple_binary"; channel_count: number; dtype: DType; byte_order: "little" | "big" }
  | {
      type: "ascii_delimited";
      /** 空或 auto = 自动识别 */
      delimiter: string;
      filter_prefix?: string;
      /** channel=逐点：每行给各通道追加一个点（默认）；package=分包：一行是一整组数据，整组替换 */
      split?: "channel" | "package";
      channel_count: number;
    }
  | {
      type: "custom_frame";
      frame_header: string;
      /** 定长载荷字节数；null/省略 = 载荷首字节为长度 */
      frame_length?: number | null;
      dtype: DType;
      byte_order: "little" | "big";
      checksum?: "none" | "checksum" | "crc16";
      channel_count: number;
    };

export interface ChannelMetrics {
  count: number;
  /** 当前值（缓冲内最新样本） */
  last: number;
  mean: number;
  std: number;
  variance: number;
  min: number;
  max: number;
  peak_to_peak: number;
  rms: number;
  /** 最小 / 最大值所在的绝对序号 */
  min_at: number;
  max_at: number;
}

/** 绘图视图查询：`last` 优先（0 = 全部），否则取绝对序号 [start, end) */
export interface PlotViewQuery {
  start?: number;
  end?: number;
  last?: number;
  max_points: number;
  /** 查冻结快照 */
  held: boolean;
  /** 上次相同查询得到的 [epoch, rev]；内容没变就只回 unchanged */
  since?: [number, number];
}

export interface PlotChannelDto {
  name: string;
  unit: string;
  last: number | null;
  len: number;
  /** 分包模式：已收到的组数 */
  seq: number;
}

/** 最近一行的解析结果，供用户核对格式 */
export interface PlotLinePreview {
  raw: string;
  fields: { name: string; value: number | null; unit: string }[];
  accepted: boolean;
  /** 未出图的原因代码，文案见 i18n 的 plot.reason.* */
  reason: string | null;
}

/** 绘图视图：第 i 个点的绝对序号 = x0 + i * dx */
export interface PlotViewDto {
  package: boolean;
  epoch: number;
  rev: number;
  unchanged: boolean;
  held: boolean;
  /** 冻结期间新到的样本（组）数 */
  pending: number;
  first: number;
  head: number;
  start: number;
  end: number;
  /** 抽稀桶大小，1 = 原始样本 */
  bucket: number;
  x0: number;
  dx: number;
  capacity: number;
  errors: number;
  /** 来不及解析而跳过的字节数 */
  skipped?: number;
  config_error: string | null;
  channels: PlotChannelDto[];
  series: (number | null)[][];
  metrics: (ChannelMetrics | null)[];
  preview: PlotLinePreview | null;
}

export interface PlotCsvQuery {
  start?: number;
  end?: number;
  held: boolean;
  /** 空 = 全部通道 */
  channels: number[];
  /** 非空时多输出一列换算后的横坐标 */
  x_name?: string;
  x_start?: number;
  x_step?: number;
}

export interface PlotSnapshotDto {
  channel_count: number;
  total_points: number;
  series: (number | null)[][];
  metrics: (ChannelMetrics | null)[];
  /** ASCII 表头智能识别的通道名（无表头为空，回退 CHn） */
  channel_names?: string[];
}

/** 内嵌 MCP 服务状态（对应 src-tauri 的 mcp_status / mcp_set_enabled） */
export interface McpStatus {
  /** 界面开关意图：用户是否希望服务开启 */
  enabled: boolean;
  /** 服务是否真的在监听（启动失败时 enabled 为 true 而 running 为 false） */
  running: boolean;
  /** MCP 端点：客户端配置里填这个（未运行时给出「若开启会是这个地址」） */
  endpoint: string;
  /**
   * **实际**监听端口。与 `requested_port` 不同即说明发生过「端口被占用 → 自动 +1」，
   * 此时界面必须提示用户按实际端口配客户端，否则客户端会连到没人监听的端口。
   */
  port: number;
  /** 请求（期望）的端口：来自界面设置或环境变量 */
  requested_port: number;
  /** 请求端口是否被环境变量 MAXCOM_MCP_PORT 锁定（锁定后界面不可改） */
  port_locked_by_env: boolean;
  /** 最近一次启动失败原因；成功为 null */
  error: string | null;
  /** 安全说明：服务只绑定回环地址 */
  bind_scope: string;
}
