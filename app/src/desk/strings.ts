// 新界面自己的文字：[中文, English]。其余沿用 i18n.ts 里已有的。
const S: Record<string, [string, string]> = {
  "common.cancel": ["取消", "Cancel"],

  // ── 原有文字里提到旧界面的位置、叫法的，在这里改说法 ──
  "log.captureBin.kept": ["没有保存，还在继续捕获。要放弃，右键点捕获按钮", "Not saved, still capturing. To discard, right-click the capture button"],
  "log.captureLog.kept": ["没有保存，还在继续捕获。要放弃，右键点捕获按钮", "Not saved, still capturing. To discard, right-click the capture button"],
  "flash.modemNotConnected": ["请先在左栏连上设备", "Connect to the device in the left column first"],
  "protocol.notConnected": ["还没连接", "Not connected"], "protocol.timeout": ["没有回应", "No reply"],
  "conn.badRttAddr": ["地址“{v}”写错了。填十六进制，如 0x20000000；留空会自动扫描", "Bad address “{v}”. Use hex such as 0x20000000, or leave empty to scan"],
  "plot.reason.too_many_values": ["一行数值太多，请切换到「整组」", "too many values on one line; switch to Block"],
  "ctx.popupReceive": ["放进置顶小窗", "Open in an always-on-top window"], "ctx.copyPng": ["复制图片", "Copy picture"],
  "stats.ch": ["通道（全部数据）", "Channel (all data)"],
  "settings.logSize": ["日志字号", "Log size"], "multistr.sent": ["已发 {content}", "Sent {content}"],
  "settings.langNote": ["切换后界面会重新载入，连接会断开；会话和设置都保留。", "The window reloads and connections are closed; sessions and settings are kept."],
  "settings.mcpNote": ["把端点加为 MCP 服务器，AI 助手就能列出串口、收发数据、烧录固件；它的连接和收发会显示在当前会话里。服务只监听本机回环地址；环境变量 MAXCOM_MCP=off 可永久关闭。", "Add the endpoint as an MCP server and AI assistants can list serial ports, exchange data and flash firmware; what they do appears in the current session. The server listens on loopback only; set MAXCOM_MCP=off to disable it permanently."],
  "plot.min": ["最小", "Min"], "plot.max": ["最大", "Max"], "plot.mean": ["均值", "Mean"], "desk.pp": ["峰峰", "P-P"],

  // ── 标题行 ──
  "desk.left": ["显示或收起左栏", "Show or hide the left column"],
  "desk.params": ["参数", "Panel"],
  "desk.params.title": ["显示或收起右栏：当前画面的参数", "Show or hide the right column: settings of this view"],
  "desk.warn.bad": ["{n} 行没认出数值，点开看原因", "{n} lines were not recognised; open to see why"], "desk.warn.skip": ["数据太快，波形跳过了一段", "Data came too fast; part of the waveform was skipped"],
  "desk.view.pick": ["换画面", "Switch view"],
  "desk.popout": ["把当前会话放进置顶小窗", "Open this session in an always-on-top window"],
  "desk.popout.off": ["连上以后才能放进置顶小窗", "Connect first to open an always-on-top window"],
  "desk.close": ["关闭 (Esc)", "Close (Esc)"],

  // ── 会话 ──
  "desk.sessions": ["会话", "Sessions"], "desk.sessMenu": ["对当前会话操作", "Actions for this session"], "desk.sessNew": ["新建会话 (Ctrl+T)", "New session (Ctrl+T)"],
  "desk.tile": ["平铺：同时看所有会话", "Tile: watch all sessions at once"], "desk.tileLayout": ["排法", "Arrangement"],
  "desk.tile.grid": ["均分", "Grid"], "desk.tile.master": ["主从", "Master"], "desk.tile.dwindle": ["螺旋", "Dwindle"],
  "desk.untile": ["退出", "Exit"], "desk.untile.title": ["退出平铺 (Esc)", "Leave tiling (Esc)"],
  "tools.555.mono": ["单稳态 (单触发)", "Monostable"], "tools.555.astable": ["非稳态 (自由运行)", "Astable"],
  "desk.tools.search": ["找工具", "Find a tool"], "desk.tools.data": ["数据", "Data"], "desk.tools.circuit": ["电路", "Circuits"], "desk.tools.mark": ["元件标识", "Component codes"], "desk.tools.pcb": ["PCB 与线材", "PCB & wire"], "desk.tools.signal": ["射频与信号", "RF & signal"], "desk.tools.unit": ["单位换算", "Units"],
  "desk.mb.slave": ["从站", "Slave"], "desk.mb.slave.title": ["从站地址，所有指令共用", "Slave address, shared by every command"], "desk.mb.addr": ["地址", "Address"], "desk.mb.value": ["个数或值", "Count / value"], "desk.mb.result": ["结果", "Result"],
  "desk.mb.addr.title": ["寄存器地址：十进制，或 0x 开头的十六进制", "Register address: decimal, or hex starting with 0x"], "desk.mb.count.title": ["读几个", "How many to read"], "desk.mb.value.title": ["写入的值：0–65535，或 0x 开头的十六进制", "Value to write: 0–65535, or hex starting with 0x"], "desk.mb.values.title": ["要写的几个值，用空格或逗号隔开", "Values to write, separated by spaces or commas"],
  "desk.mb.f01": ["读线圈", "Read coils"], "desk.mb.f02": ["读离散输入", "Read inputs"], "desk.mb.f03": ["读保持寄存器", "Read holding"], "desk.mb.f04": ["读输入寄存器", "Read in. regs"], "desk.mb.f05": ["写单个线圈", "Write coil"], "desk.mb.f06": ["写单个寄存器", "Write register"], "desk.mb.f10": ["写多个寄存器", "Write registers"],
  "desk.mb.write": ["写入", "Write"], "desk.mb.wait": ["等待回应…", "Waiting…"], "desk.mb.dropped": ["没等到回应，已改发下一条", "No reply before the next request"], "desk.mb.open": ["展开，看每个值的地址", "Expand to see the address of each value"], "desk.mb.one": ["地址 {a}", "Address {a}"], "desk.mb.any": ["任意指令", "Raw frame"], "desk.mb.raw.ph": ["十六进制，如 01 03 00 00 00 01", "Hex, e.g. 01 03 00 00 00 01"], "desk.mb.raw.title": ["按十六进制原样发出", "Sent as is, in hex"], "desk.mb.crc": ["补 CRC 发送", "Send + CRC"], "desk.mb.crc.title": ["末尾补上 CRC 再发", "Append the CRC, then send"],
  "desk.only": ["只看这一个", "Show only this one"], "desk.marks.more": ["打开左栏看全部", "Open the left column to see all"],
  "tab.max": ["最多同时开 {n} 个会话，先关掉不用的", "At most {n} sessions; close one you no longer need"],
  "tab.close.capturing": ["这个会话正在捕获，关闭将丢失未保存的捕获数据。确定要关闭吗？", "This session is capturing. Closing it loses the captured data that has not been saved. Close anyway?"],
  "tab.close.transfer": ["这个会话正在传输文件，关闭会中止传输，设备里的固件将不完整。确定要关闭吗？", "This session is transferring a file. Closing it stops the transfer and leaves incomplete firmware on the device. Close anyway?"],
  "tab.duplicate.hint": ["按现在的参数再开一个会话", "Open another session with the same settings"],
  "desk.closeBelow": ["关闭下面的", "Close those below"], "desk.closeOthers": ["关闭其他", "Close others"], "desk.dup": ["复制会话", "Duplicate session"],
  "desk.sess.close": ["关闭会话 (Ctrl+W)", "Close session (Ctrl+W)"],
  "tab.rename.hint": ["双击名字也可以", "Double-clicking the name works too"],
  "desk.sess.next": ["重连后换成 {to}", "After reconnecting: {to}"],

  // ── 连接 ──
  "desk.conn": ["连接", "Connection"], "desk.type": ["类型", "Type"], "desk.port": ["串口", "Port"], "desk.baud": ["波特", "Baud"], "desk.format": ["格式", "Bits"], "desk.flow": ["流控", "Flow"],
  "desk.flow.none": ["无", "None"], "desk.host": ["主机", "Host"], "desk.netport": ["端口", "Port"], "desk.user": ["用户", "User"], "desk.pass": ["密码", "Pass"], "desk.pass.ph": ["可以不填", "Optional"],
  "desk.probe": ["探针", "Probe"], "desk.chip": ["芯片", "Chip"], "desk.chan": ["通道", "Chan."], "desk.chan.up": ["收", "Up"], "desk.chan.down": ["发", "Down"],
  "desk.addr": ["地址", "Addr"], "desk.addr.ph": ["自动扫描", "Auto scan"], "desk.device": ["设备", "Device"], "desk.iface": ["接口", "Iface"], "desk.report": ["报告", "Report"],
  "desk.strip": ["收到时去掉报告号", "Strip report ID"],
  "desk.auto": ["自动重连", "Retry"], "desk.auto.title": ["断开后每隔几秒自动再连", "Try again every few seconds after a drop"],
  "desk.line.off": ["连接时会自动置为有效，连上后可改", "Asserted automatically on connect; can be changed once connected"],
  "desk.line.on": ["{n} 电平，点了马上生效", "{n} level, takes effect at once"],
  "desk.reconn": ["重连", "Reconnect"], "desk.reconn.title": ["断开，再按现在填的参数连接", "Disconnect, then connect with the values shown"],
  "desk.undoForm": ["还原", "Revert"], "desk.undoForm.title": ["不改了，参数变回正在用的", "Go back to the values in use"],
  "desk.pending": ["新参数还没生效", "Not in effect yet"],
  "desk.connTo": ["连接 {to}", "Connect to {to}"], "desk.cutFrom": ["断开 {to}", "Disconnect {to}"],
  "desk.st.off": ["未连接", "Offline"], "desk.st.on": ["已连接", "Online"], "desk.st.busy": ["连接中", "Connecting"], "desk.st.retry": ["重连中", "Retrying"], "desk.st.err": ["没连上", "Failed"],

  // ── 画面 ──
  "desk.modbus": ["Modbus", "Modbus"], "desk.pageOf": ["{name} 的{page}", "{page} of {name}"],
  "desk.tools": ["计算工具", "Calculators"], "desk.mcpOn": ["MCP 已开", "MCP on"],
  "desk.rx": ["收", "RX"], "desk.tx": ["发", "TX"], "desk.errs": ["错", "Err"], "desk.frame": ["帧", "Frame"],

  // ── 顶条 ──
  "desk.follow.title": ["自动滚到最新一行；往上滚会自己停下", "Keep the newest line in view; scrolling up stops it"],
  "desk.hex": ["HEX", "HEX"], "desk.hex.title": ["按十六进制显示", "Show bytes in hex"],
  "desk.clearLog": ["清空日志，8 秒内可以撤销", "Clear the log; can be undone for 8 s"], "desk.clearTerm": ["清屏，8 秒内可以撤销", "Clear the screen; can be undone for 8 s"], "desk.clearPlot": ["清空波形，8 秒内可以撤销", "Clear the waveform; can be undone for 8 s"],
  "desk.filter.ph": ["只看匹配", "Filter"], "desk.filter.title": ["只显示含有这些字的行，支持正则", "Show only matching lines; regular expressions work"], "desk.filter.clear": ["清除过滤", "Clear the filter"],
  "desk.filter.bad": ["正则写错了，现在按普通文字匹配", "Invalid expression, matching as plain text"],
  "desk.find.ph": ["查找", "Find"], "desk.find.clear": ["清空查找 (Esc)", "Clear find (Esc)"], "desk.find.open": ["查找 (Ctrl+F)", "Find (Ctrl+F)"],
  "desk.termCopy": ["复制终端里选中的内容", "Copy the selection in the terminal"], "desk.termPaste": ["粘贴到终端，直接发给设备", "Paste into the terminal, sent to the device"], "desk.termEcho.title": ["设备不回显时勾上：按键同时显示在终端里", "Tick when the device does not echo: shows your keystrokes"],
  "desk.sendbar": ["发送条", "Send bar"], "desk.sendbar.title": ["在终端下面显示或收起发送条", "Show or hide the send bar below the terminal"],
  "desk.hold": ["冻结", "Freeze"], "desk.hold.title": ["停住波形慢慢看，后台继续采集 (空格)", "Hold the waveform; data keeps coming in (Space)"], "desk.fit": ["适应", "Fit"], "desk.fit.title": ["显示全部数据 (F)", "Show all data (F)"], "desk.measure": ["测量", "Measure"], "desk.measure.title": ["两根光标量时间差和差值 (M)", "Two cursors for time and value differences (M)"],
  "desk.stream": ["逐点", "Stream"], "desk.stream.title": ["每收到一个数画一个点", "Each number is one point"], "desk.package": ["整组", "Block"], "desk.package.title": ["一次收到一整组，例如 MCU 算好的 FFT", "A whole array at a time, such as an FFT from the MCU"],
  "desk.plotLog": ["日志", "Log"], "desk.plotLog.title": ["在波形下面显示或收起日志", "Show or hide the log below the waveform"], "desk.grip": ["上下拖动，调整日志高度", "Drag to change the height of the log"], "desk.resize": ["拖动调整宽度", "Drag to change the width"],
  "desk.cap": ["捕获", "Capture"], "desk.cap.title": ["把收到的内容写进文件", "Write received data to a file"], "desk.capLog": ["捕获成可读的日志文件", "Capture to a readable log file"], "desk.capBin": ["捕获原始字节", "Capture raw bytes"],
  "desk.capLog.on": ["停止 {n} 行", "Stop {n}"], "desk.capBin.on": ["停止 {n}", "Stop {n}"], "desk.capLog.onS": ["停 {n} 行", "Stop {n}"], "desk.capBin.onS": ["停 {n}", "Stop {n}"], "desk.capLog.s": ["捕日志", "Cap log"], "desk.capBin.s": ["捕原始", "Cap raw"],
  "desk.cap.stop": ["停止并保存", "Stop and save"], "desk.cap.stopLog": ["停止并保存日志（{n} 行）", "Stop and save the log ({n} lines)"], "desk.cap.stopBin": ["停止并保存原始数据（{n}）", "Stop and save raw data ({n})"],
  "desk.capDrop": ["放弃捕获，不保存", "Discard the capture"], "desk.capDropped.log": ["放弃日志捕获，不保存", "Discard the log capture"], "desk.capDropped.bin": ["放弃二进制捕获，不保存", "Discard the raw capture"],

  // ── 日志 ──
  "desk.logEmpty": ["还没有日志\n连上设备后，收到的内容显示在这里", "Nothing received yet\nData appears here once a device is connected"],
  "desk.hid.box": ["过滤框藏了 {n} 行", "{n} lines hidden by the filter"], "desk.hid.box.title": ["点一下去改过滤框", "Click to edit the filter"],
  "desk.hid.rule": ["规则藏了 {n} 行", "{n} lines hidden by rules"], "desk.hid.rule.title": ["点一下去改过滤规则", "Click to edit the rules"],
  "desk.back": ["回到底部", "Back to bottom"], "desk.back.n": ["回到底部，新增 {n} 行", "Back to bottom, {n} new"],
  "desk.note.up": ["已连接 {to}", "Connected to {to}"], "desk.note.again": ["重新连上 {to}", "Connected again to {to}"], "desk.note.down": ["已断开 {to}", "Disconnected from {to}"], "desk.note.lost": ["掉线：{e}", "Connection lost: {e}"],
  "desk.modem.pct": ["发送 {pct}%", "Sending {pct}%"], "desk.note.modem": ["文件传输：{e}", "File transfer: {e}"], "desk.note.fileCut": ["文件 {name} 只发了 {pct}% 就停了", "File {name} stopped at {pct}%"],
  "desk.copied": ["已复制 {n} 个字符", "Copied {n} characters"], "desk.copy.none": ["还没有选中文字", "Nothing is selected"], "desk.selVisible": ["全选可见的行", "Select visible lines"], "desk.popout.menu": ["放进置顶小窗", "Open in an always-on-top window"],
  "desk.undo": ["撤销", "Undo"], "desk.undo.late": ["已经撤不回来了", "Too late to undo"], "desk.cleared.log": ["已清空 {n} 行", "Cleared {n} lines"], "desk.cleared.term": ["已清屏", "Screen cleared"], "desk.cleared.plot": ["已清空波形", "Waveform cleared"], "desk.cleared.rules": ["已清空 {n} 条规则", "Cleared {n} rules"], "desk.cleared.ms": ["已清空 {n} 条", "Cleared {n} entries"],

  // ── 右栏 ──
  "desk.addRow": ["添加一条", "Add an entry"],
  "desk.sec.chan": ["通道", "Channels"], "desk.chan.scope": ["按图上看得见的那一段统计", "Computed over the visible part of the plot"], "desk.gain0": ["原始值", "Raw values"], "desk.gain0.title": ["所有通道的倍率变回 1，偏移变回 0", "Reset every gain to 1 and offset to 0"], "desk.table": ["数值表", "Table"], "desk.table.title": ["在波形下面显示各通道的统计数值", "Show the statistics of every channel below the waveform"],
  "desk.sec.mbtx": ["发出的帧", "Frames sent"], "desk.sec.mbrx": ["收到的帧", "Frames received"],
  "desk.sec.fopt": ["烧录选项", "Flash options"], "desk.fopt.title": ["点一下打开右栏的烧录选项", "Open the flash options in the right column"], "desk.base": ["基址", "Base"], "desk.base.ph": ["默认地址", "Default"], "desk.verify": ["校验", "Verify"], "desk.reset": ["烧完复位", "Reset when done"],
  "desk.fopt.verify": ["校验", "verify"], "desk.fopt.reset": ["复位", "reset"], "desk.fopt.erase": ["整片擦除", "erase all"], "desk.fopt.none": ["不校验、不复位", "no verify, no reset"], "desk.fopt.base": ["基址 {a}", "base {a}"], "desk.sep": ["、", ", "], "desk.colon": ["：", ": "],
  "desk.ms.loop": ["循环", "Loop"], "desk.ms.loop.title": ["按顺序反复发送勾选的各条", "Send the ticked entries over and over"], "desk.ms.content": ["内容", "Content"], "desk.ms.delay": ["间隔 ms", "Gap ms"], "desk.ms.clear": ["清空多字符串，8 秒内可以撤销", "Clear the entries; can be undone for 8 s"], "desk.ms.empty": ["还没有，点右上角的加号添加", "None yet; use + above to add"], "desk.ms.sum": ["{n} 条", "{n}"],
  "desk.sec.pdisp": ["波形显示", "Waveform"], "desk.view": ["图形", "Chart"], "desk.yaxis": ["纵轴", "Y axis"], "desk.range": ["范围", "Range"], "desk.to": ["到", "to"],
  "desk.sec.parse": ["解析", "Parsing"], "desk.prefix.ph": ["不过滤", "Any"], "desk.header": ["帧头", "Header"], "desk.bytes": ["字节", "bytes"], "desk.checksum": ["末字节是累加和", "Last byte is a checksum"], "desk.bad": ["坏行", "Bad"],
  "desk.sec.xaxis": ["横轴", "X axis"], "desk.got": ["实收", "Actual"], "desk.buffer": ["保留", "Keep"], "desk.points": ["点", "pts"], "desk.xstart": ["起点", "Start"],
  "desk.sec.exp": ["导出", "Export"], "desk.exp.scope": ["通道", "Channel"], "desk.exp.style": ["图片", "Picture"], "desk.exp.png": ["复制图片", "Copy picture"], "desk.png.ok": ["已复制图片", "Picture copied"], "desk.png.saved": ["剪贴板不能用，图片已存成文件", "Clipboard unavailable; saved the picture as a file"], "desk.png.hidden": ["{name} 没有显示，先在“通道”里勾上", "{name} is hidden; show it under Channels first"], "desk.png.overlay": ["单图叠加时各通道画在一起，已复制整张图", "Channels share one plot here; copied the whole picture"], "desk.png.bars": ["柱状不能复制成图片，先换回波形图", "Bars cannot be copied; switch back to the waveform first"], "desk.exp.csv.title": ["导出缓冲区里的全部数据", "Export everything in the buffer"], "desk.exp.csvView": ["CSV（可见范围）", "CSV (visible)"], "desk.exp.all": ["全部通道", "All channels"],
  "desk.sec.num": ["数值格式", "Number format"], "desk.num.auto": ["自动", "Automatic"], "desk.num.decimal": ["固定小数位", "Fixed decimals"], "desk.num.sig": ["有效数字", "Significant digits"], "desk.num.sci": ["科学计数", "Scientific"],
  "desk.sec.disp": ["日志显示", "Log display"], "desk.encoding.title": ["收到的文字按哪种编码解读", "How received text is decoded"], "desk.split": ["分行", "Lines"], "desk.hexSplit": ["HEX 时固定", "Fixed in HEX"], "desk.idle": ["空闲", "Idle"], "desk.idle.unit": ["ms 算一行", "ms ends a line"],
  "desk.sec.flt": ["过滤规则", "Filter rules"], "desk.flt.clear": ["清空过滤规则，8 秒内可以撤销", "Clear the filter rules; can be undone for 8 s"], "desk.flt.empty": ["没有规则，所有行都显示", "No rules, every line is shown"],
  "desk.sec.color": ["染色规则", "Colour rules"], "desk.color.on": ["启用", "On"], "desk.color.on.title": ["关掉后所有染色规则都不起作用", "Turns all colour rules on or off"], "desk.color.yield": ["让位给设备颜色", "Device colours win"], "desk.color.yield.title": ["设备自己带了 ANSI 颜色的地方不再染色", "Text that already has ANSI colours is left alone"], "desk.color.clear": ["清空染色规则，8 秒内可以撤销", "Clear the colour rules; can be undone for 8 s"], "desk.color.empty": ["没有规则", "No rules"],
  "desk.sum.off": ["已关闭", "off"], "desk.sum.n": ["{n} 条", "{n}"],
  "desk.sec.save": ["保存", "Save"], "desk.capFmt": ["时间", "Time"], "desk.capFmt.follow": ["同日志显示", "Same as the log"], "desk.capFmt.title": ["捕获的日志文件里用哪种时间", "Time format used in captured log files"], "desk.saveNow": ["保存已有内容…", "Save what is shown…"], "desk.saveNow.title": ["把现在看到的日志存成文件", "Save the log as shown to a file"],
  "desk.sec.help": ["鼠标和快捷键", "Mouse and keys"],

  // ── 发送条 ──
  "desk.send": ["发送", "Send"], "desk.send.title": ["发给 {name}", "Send to {name}"], "desk.send.off": ["还没连接，不能发送", "Not connected"],
  "desk.box.off": ["还没连接，连上后才能发送", "Not connected; connect before sending"], "desk.box.offS": ["还没连接", "Not connected"], "desk.box.to": ["发给 {name}", "Send to {name}"],
  "desk.box.enter": ["回车发送，Shift+回车换行，↑↓ 翻历史", "Enter sends, Shift+Enter new line, ↑↓ history"], "desk.box.ctrl": ["Ctrl+回车发送，↑↓ 翻历史", "Ctrl+Enter = send, ↑↓ = history"],
  "desk.mode.text": ["文本", "Text"], "desk.mode.title": ["发送内容按文本还是十六进制", "Send as text or as hex bytes"],
  "desk.badHex": ["HEX 内容写错了：每个字节写两位，例如 AA 55 01", "Invalid hex: write two digits per byte, e.g. AA 55 01"],
  "desk.hist": ["发过的内容", "Send history"], "desk.hist.none": ["还没有发过内容", "Nothing sent yet"],
  "desk.nl.none": ["不加结尾", "No ending"], "desk.nl.title": ["发送时在结尾加", "Added to the end of what you send"], "desk.nl.add": ["结尾加 {v}", "Append {v}"],
  "desk.timer.title": ["每隔一段时间发一次。勾上那一刻框里的内容就固定下来", "Send repeatedly. The content is fixed at the moment you tick this"], "desk.timer.on": ["正在定时发“{v}”。改输入框不影响它", "Repeating “{v}”. Editing the box does not change it"],
  "timer.empty": ["先写好要发的内容，再开定时", "Write what to send first, then start the timer"],
  "timer.stale": ["定时仍在发原来的内容，点一次“发送”换成新的", "The timer still sends the old content; press Send once to switch to the new one"],
  "desk.swap": ["更新定时", "Update timer"], "desk.swap.title": ["定时还在发“{v}”。点一下换成框里的内容", "Still repeating “{v}”. Click to switch to what is in the box"],
  "desk.direct.title": ["点一下日志，之后按的键直接发给设备", "Click the log; keystrokes then go straight to the device"], "desk.echo": ["回显", "Echo"], "desk.echo.title": ["在日志里显示发出的内容", "Show what you send in the log"],
  "desk.file": ["文件…", "File…"], "desk.file.title": ["把文件原样发出去。X/Y/ZMODEM 在“烧录”里", "Send a file as it is. X/Y/ZMODEM is under Flash"], "desk.file.on": ["停 {pct}%", "Stop {pct}%"], "desk.file.stop": ["正在发 {name}，点一下停止", "Sending {name}; click to stop"], "desk.file.stopped": ["{name} 只发了 {pct}%", "{name} stopped at {pct}%"],
  "desk.sendMore": ["更多发送选项", "More send options"], "desk.more.hex": ["按 HEX 发送", "Send as HEX"], "desk.more.direct": ["直通：在日志里按键就发出去", "Direct: keystrokes in the log are sent"], "desk.more.echo": ["在日志里显示发出的内容", "Show what you send in the log"], "desk.more.file": ["发文件…", "Send a file…"], "desk.more.fileStop": ["停止发文件", "Stop sending the file"],
  "desk.how": ["回车键做什么", "What Enter does"], "desk.how.enter": ["回车发送，Shift+回车换行", "Enter sends, Shift+Enter new line"], "desk.how.ctrl": ["回车换行，Ctrl+回车发送", "Enter new line, Ctrl+Enter sends"],

  // ── 会话上的标记 ──
  "desk.mark.flash": ["烧", "Fl"], "desk.mark.file": ["传", "Tx"], "desk.mark.timer": ["定", "Tm"], "desk.mark.loop": ["循", "Lp"], "desk.mark.cap": ["捕", "Cap"],
  "desk.run.flash": ["正在烧录，点一下去看", "Flashing; click to look"], "desk.run.modem": ["正在传文件，点一下去看", "Sending a file; click to look"], "desk.run.file": ["正在发 {name} {pct}%，点一下去看", "Sending {name} {pct}%; click to look"],
  "desk.run.timer": ["每 {ms} ms 发一次“{v}”，点一下停止", "Sends “{v}” every {ms} ms; click to stop"], "desk.run.loop": ["多字符串循环发送，点一下停止", "Looping entries; click to stop"], "desk.run.cap": ["正在捕获，点一下停止并保存", "Capturing; click to stop and save"],

  // ── 终端 ──
  "desk.term.off": ["还没连接。连上以后点这里，按的键直接发给设备", "Not connected. Once connected, click here and keystrokes go straight to the device"],
  "settings.numFmtDigitsDecimal": ["小数位", "Decimals"], "settings.numFmtDigitsSignificant": ["有效位", "Digits"], "settings.numFmtDigitsSci": ["小数位", "Decimals"],

  // ── 烧录 ──
  "desk.modem": ["传文件", "File"], "desk.modem.send": ["发送上面的文件", "Send the file above"], "desk.modem.title": ["通过当前连接把上面的文件发给 Bootloader；发送期间独占链路", "Send the file above to a bootloader over this connection, which it occupies meanwhile"],

  // ── 设置 ──
  "desk.tab.general": ["通用", "General"], "desk.tab.look": ["外观", "Appearance"], "desk.tab.text": ["收发与终端", "Log and terminal"], "desk.tab.mcp": ["AI 接入", "AI access"], "desk.tab.about": ["关于", "About"],
  "desk.remember": ["记住窗口的大小和位置", "Remember window size and position"], "desk.logFont": ["日志字体", "Log font"], "desk.dirNote": ["勾了“回显”时，每行前面标出是收到的还是发出的", "With Echo on, marks each line as received or sent"],
  "desk.about.app": ["程序", "Program"], "desk.setHint": ["改了马上生效", "Changes apply at once"],
};
const pick = (i: 0 | 1) => Object.fromEntries(Object.entries(S).map(([k, v]) => [k, v[i]]));
export const deskZh = pick(0);
export const deskEn = pick(1);
