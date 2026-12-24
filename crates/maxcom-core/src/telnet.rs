//! Telnet 协议状态机（RFC 854/855/1143）：字节进 → 数据出 + 待回应字节，**不做任何 IO**。
//!
//! 为什么自己写（ADR-0026）：TCP 是字节流，IAC 序列可能在任意位置被拆到两次读取里，
//! 所以解析状态必须跨调用保留。原先用的 `telnet` crate 把状态放在局部变量里、
//! 每次读取都从头开始，拆包即乱码；它也从不回应协商，NAWS / TTYPE 无从谈起。
//!
//! 约定：
//! - 只**回应**协商，从不主动发起 —— 很多人拿 Telnet 去连裸 TCP 服务，开场白会变成对端的乱码。
//! - 对端一条 IAC 命令都没发过时按裸 TCP 看待：收发两个方向都不做 CR NUL 处理，
//!   只保留 0xFF 双写这一条。

const SE: u8 = 240;
const SB: u8 = 250;
const WILL: u8 = 251;
const WONT: u8 = 252;
const DO: u8 = 253;
const DONT: u8 = 254;
const IAC: u8 = 255;

/// 选项号（RFC 856 / 857 / 858 / 1091 / 1073）
const OPT_BINARY: u8 = 0;
const OPT_ECHO: u8 = 1;
const OPT_SGA: u8 = 3;
const OPT_TTYPE: u8 = 24;
const OPT_NAWS: u8 = 31;

const TTYPE_IS: u8 = 0;
const TTYPE_SEND: u8 = 1;
/// 与内置终端（xterm.js）能力一致
const TERMINAL_TYPE: &[u8] = b"xterm-256color";

/// 子协商载荷上限。我们认识的子协商都只有几个字节；超过即判定不是真的子协商
/// （例如裸二进制流里恰好出现 `FF FA`），放弃它并回到数据态，避免后续数据全被吞掉。
const SB_CAP: usize = 4096;

/// 接收解析位置。`Copy` 小状态，跨 [`TelnetCodec::decode`] 调用保留。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rx {
    Data,
    /// 刚收到 IAC
    Iac,
    /// 刚收到 IAC + WILL/WONT/DO/DONT，等选项号
    Negotiate(u8),
    /// 刚收到 IAC SB，等选项号
    SbOption,
    /// 子协商载荷中（载荷在 `sb`）
    Sb(u8),
    /// 子协商载荷中刚收到 IAC
    SbIac(u8),
}

#[derive(Debug)]
pub struct TelnetCodec {
    rx: Rx,
    sb: Vec<u8>,
    /// 上一个数据字节是 CR（NVT 下紧随其后的 NUL 是填充，要丢）
    after_cr: bool,
    /// 我方已启用的选项（发过 WILL）/ 对方已启用的选项（回过 DO）。
    /// RFC 1143：我们从不主动发起，故只有 YES / NO 两态，不需要 WANTYES / WANTNO；
    /// 「状态没变就不回应」正是避免协商打转的关键。
    us: [bool; 256],
    him: [bool; 256],
    /// 对端发过任何 IAC 命令 = 它确实在讲 Telnet
    peer_speaks_telnet: bool,
    cols: u16,
    rows: u16,
}

impl TelnetCodec {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self {
            rx: Rx::Data,
            sb: Vec::new(),
            after_cr: false,
            us: [false; 256],
            him: [false; 256],
            peer_speaks_telnet: false,
            cols,
            rows,
        }
    }

    /// 喂入收到的字节：纯数据追加到 `out`，需要回给对端的协商字节追加到 `reply`。
    /// 结果与 `input` 如何切分无关。
    pub fn decode(&mut self, input: &[u8], out: &mut Vec<u8>, reply: &mut Vec<u8>) {
        for &b in input {
            self.rx = match self.rx {
                Rx::Data if b == IAC => Rx::Iac,
                Rx::Data => {
                    self.push_data(b, out);
                    Rx::Data
                }
                Rx::Iac => self.command(b, out),
                Rx::Negotiate(verb) => {
                    self.negotiate(verb, b, reply);
                    Rx::Data
                }
                Rx::SbOption => {
                    self.sb.clear();
                    Rx::Sb(b)
                }
                Rx::Sb(opt) if b == IAC => Rx::SbIac(opt),
                Rx::Sb(opt) => self.push_sb(opt, b),
                Rx::SbIac(opt) if b == IAC => self.push_sb(opt, IAC),
                Rx::SbIac(opt) if b == SE => {
                    self.subnegotiation(opt, reply);
                    Rx::Data
                }
                // 子协商没收尾就来了别的命令：对端出错。丢弃残缺的子协商，命令照常处理，
                // 免得一直等一个不会来的 SE。
                Rx::SbIac(_) => self.command(b, out),
            };
        }
    }

    /// 编码要发送的用户数据，追加到 `out`：0xFF 双写；NVT 下裸 CR 补 NUL（RFC 854），
    /// CR LF 原样。
    ///
    /// CR 落在末尾时立即补 NUL，不等下一次调用：`CR NUL LF` 与 `CR LF` 对端看到的数据相同，
    /// 而终端回车恰好就是单独一个 CR，等下去等于回车不生效。
    /// 对端从未发过 IAC（多半是裸 TCP 服务）时不补，否则每次回车都会多塞一个 0x00 给它。
    pub fn encode(&self, data: &[u8], out: &mut Vec<u8>) {
        let pad_cr = self.peer_speaks_telnet && !self.us[OPT_BINARY as usize];
        out.reserve(data.len());
        for (i, &b) in data.iter().enumerate() {
            out.push(b);
            if b == IAC {
                out.push(IAC);
            } else if b == b'\r' && pad_cr && data.get(i + 1) != Some(&b'\n') {
                out.push(0);
            }
        }
    }

    /// 更新窗口尺寸；NAWS 已启用且尺寸确有变化时把上报报文追加到 `reply`。
    pub fn resize(&mut self, cols: u16, rows: u16, reply: &mut Vec<u8>) {
        if (self.cols, self.rows) == (cols, rows) {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        if self.us[OPT_NAWS as usize] {
            self.push_naws(reply);
        }
    }

    fn push_data(&mut self, b: u8, out: &mut Vec<u8>) {
        let nul_pad =
            b == 0 && self.after_cr && self.peer_speaks_telnet && !self.him[OPT_BINARY as usize];
        self.after_cr = b == b'\r';
        if !nul_pad {
            out.push(b);
        }
    }

    fn push_sb(&mut self, opt: u8, b: u8) -> Rx {
        if self.sb.len() >= SB_CAP {
            self.sb = Vec::new();
            return Rx::Data;
        }
        self.sb.push(b);
        Rx::Sb(opt)
    }

    /// 处理 IAC 之后的字节
    fn command(&mut self, b: u8, out: &mut Vec<u8>) -> Rx {
        if b == IAC {
            self.push_data(IAC, out);
            return Rx::Data;
        }
        self.peer_speaks_telnet = true;
        match b {
            WILL | WONT | DO | DONT => Rx::Negotiate(b),
            SB => Rx::SbOption,
            // NOP / DM / BRK / IP / AO / AYT / EC / EL / GA / 落单的 SE：客户端无事可做
            _ => Rx::Data,
        }
    }

    fn negotiate(&mut self, verb: u8, opt: u8, reply: &mut Vec<u8>) {
        let i = opt as usize;
        match verb {
            WILL if self.him[i] => {}
            WILL => {
                // 远端回显（终端默认就靠它）、免 GA、8 位透明
                let accept = matches!(opt, OPT_ECHO | OPT_SGA | OPT_BINARY);
                self.him[i] = accept;
                reply.extend([IAC, if accept { DO } else { DONT }, opt]);
            }
            WONT if self.him[i] => {
                self.him[i] = false;
                reply.extend([IAC, DONT, opt]);
            }
            DO if self.us[i] => {}
            DO => {
                let accept = matches!(opt, OPT_SGA | OPT_BINARY | OPT_TTYPE | OPT_NAWS);
                self.us[i] = accept;
                reply.extend([IAC, if accept { WILL } else { WONT }, opt]);
                if opt == OPT_NAWS {
                    self.push_naws(reply); // RFC 1073：启用后立即上报一次
                }
            }
            DONT if self.us[i] => {
                self.us[i] = false;
                reply.extend([IAC, WONT, opt]);
            }
            _ => {}
        }
    }

    fn subnegotiation(&mut self, opt: u8, reply: &mut Vec<u8>) {
        if opt == OPT_TTYPE && self.us[OPT_TTYPE as usize] && self.sb == [TTYPE_SEND] {
            reply.extend([IAC, SB, OPT_TTYPE, TTYPE_IS]);
            reply.extend(TERMINAL_TYPE);
            reply.extend([IAC, SE]);
        }
    }

    fn push_naws(&self, reply: &mut Vec<u8>) {
        reply.extend([IAC, SB, OPT_NAWS]);
        for b in [self.cols, self.rows]
            .into_iter()
            .flat_map(u16::to_be_bytes)
        {
            reply.push(b);
            if b == IAC {
                reply.push(IAC); // 尺寸里的 255 同样要转义
            }
        }
        reply.extend([IAC, SE]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 按给定切分喂入，返回（数据, 应答）
    fn run<'a>(chunks: impl IntoIterator<Item = &'a [u8]>) -> (Vec<u8>, Vec<u8>) {
        let mut c = TelnetCodec::new(80, 24);
        let (mut out, mut reply) = (Vec::new(), Vec::new());
        for ch in chunks {
            c.decode(ch, &mut out, &mut reply);
        }
        (out, reply)
    }

    fn one(input: &[u8]) -> (Vec<u8>, Vec<u8>) {
        run([input])
    }

    /// 覆盖全部状态的样本流
    fn tricky_stream() -> Vec<u8> {
        let mut s = b"hi\xE4\xB8\xAD".to_vec();
        s.extend([IAC, IAC, IAC, IAC, b'a']); // 连续两个转义 0xFF
        s.extend([IAC, DO, OPT_TTYPE, IAC, DO, OPT_NAWS, IAC, WILL, OPT_ECHO]);
        s.extend([b'\r', 0, b'\r', b'\n', b'\r', IAC, 241, 0, b'b']); // CR 与 NUL 之间夹 NOP
        s.extend([IAC, SB, OPT_TTYPE, TTYPE_SEND, IAC, SE]);
        s.extend([IAC, SB, 99, 1, IAC, IAC, SE, 2, IAC, SE, b'c']); // 载荷含 0xFF 和 SE
        s.extend([
            IAC, WILL, OPT_BINARY, b'\r', 0, IAC, WONT, OPT_BINARY, b'\r', 0,
        ]);
        s.extend([IAC, DO, 77, IAC, WILL, 200, 0, b'd', IAC, SE, b'e']);
        s
    }

    /// 核心保证：任意位置切开、逐字节、任意两刀，结果都与整包一致。
    #[test]
    fn result_is_independent_of_how_input_is_split() {
        let s = tricky_stream();
        let whole = one(&s);
        // 末段：binary 下 CR NUL 全留；关掉 binary 后填充 NUL 被丢，再后面那个 0 是独立数据
        let want = b"hi\xE4\xB8\xAD\xFF\xFFa\r\r\n\rbc\r\0\r\0de";
        assert_eq!(whole.0, want.to_vec());

        assert_eq!(run(s.chunks(1)), whole, "逐字节");
        for i in 0..=s.len() {
            for j in i..=s.len() {
                assert_eq!(run([&s[..i], &s[i..j], &s[j..]]), whole, "切点 {i}/{j}");
            }
        }
    }

    #[test]
    fn escaped_iac_is_one_data_byte() {
        assert_eq!(one(&[1, IAC, IAC, 2]), (vec![1, 255, 2], vec![]));
        // 切点正好落在两个 IAC 之间（原 crate 的缺陷位置）
        assert_eq!(run([&[1, IAC][..], &[IAC, 2][..]]).0, vec![1, 255, 2]);
        assert!(one(&[IAC]).0.is_empty(), "半个转义不得提前输出");
    }

    #[test]
    fn accepts_supported_options_and_refuses_the_rest() {
        for opt in 0..=255u8 {
            let (_, r) = one(&[IAC, WILL, opt]);
            let verb = if [OPT_BINARY, OPT_ECHO, OPT_SGA].contains(&opt) {
                DO
            } else {
                DONT
            };
            assert_eq!(r, [IAC, verb, opt], "WILL {opt}");

            let (_, r) = one(&[IAC, DO, opt]);
            let verb = if [OPT_BINARY, OPT_SGA, OPT_TTYPE, OPT_NAWS].contains(&opt) {
                WILL
            } else {
                WONT
            };
            assert_eq!(r[..3], [IAC, verb, opt], "DO {opt}");
            assert_eq!(r.len(), if opt == OPT_NAWS { 12 } else { 3 });

            // 本来就没启用 → 不回应（回应就是协商环的起点）
            assert!(one(&[IAC, WONT, opt, IAC, DONT, opt]).1.is_empty());
        }
    }

    /// RFC 1143：重复请求不重复回应；关闭只确认一次；之后还能重新启用。
    #[test]
    fn negotiation_answers_only_state_changes() {
        let (_, r) = one(&[IAC, WILL, OPT_ECHO, IAC, WILL, OPT_ECHO]);
        assert_eq!(r, [IAC, DO, OPT_ECHO]);
        let (_, r) = one(&[
            IAC, DO, OPT_SGA, IAC, DO, OPT_SGA, IAC, DONT, OPT_SGA, IAC, DONT, OPT_SGA, IAC, DO,
            OPT_SGA,
        ]);
        assert_eq!(
            r,
            [IAC, WILL, OPT_SGA, IAC, WONT, OPT_SGA, IAC, WILL, OPT_SGA]
        );
        let (_, r) = one(&[IAC, WILL, OPT_ECHO, IAC, WONT, OPT_ECHO]);
        assert_eq!(r, [IAC, DO, OPT_ECHO, IAC, DONT, OPT_ECHO]);
    }

    /// 两个同样的状态机对接、或对端把我们的应答原样弹回，都必须很快安静下来。
    #[test]
    fn negotiation_never_loops() {
        for verb in [WILL, WONT, DO, DONT] {
            for opt in 0..=255u8 {
                let (mut a, mut b) = (TelnetCodec::new(80, 24), TelnetCodec::new(80, 24));
                let mut wire = vec![IAC, verb, opt];
                let mut rounds = 0;
                while !wire.is_empty() {
                    let mut reply = Vec::new();
                    a.decode(&wire, &mut Vec::new(), &mut reply);
                    std::mem::swap(&mut a, &mut b);
                    wire = reply;
                    rounds += 1;
                    assert!(rounds < 6, "双端协商 {verb} {opt} 打转");
                }
                let mut c = TelnetCodec::new(80, 24);
                let mut wire = vec![IAC, verb, opt];
                rounds = 0;
                while !wire.is_empty() {
                    let mut reply = Vec::new();
                    c.decode(&wire, &mut Vec::new(), &mut reply);
                    wire = reply;
                    rounds += 1;
                    assert!(rounds < 6, "回声协商 {verb} {opt} 打转");
                }
            }
        }
    }

    #[test]
    fn terminal_type_is_reported_only_after_negotiation() {
        let send = [IAC, SB, OPT_TTYPE, TTYPE_SEND, IAC, SE];
        assert!(one(&send).1.is_empty());
        let mut s = vec![IAC, DO, OPT_TTYPE];
        s.extend(send);
        s.extend(send); // 服务端会反复问直到答案重复：每次同答
        let (_, r) = one(&s);
        let is = [
            &[IAC, SB, OPT_TTYPE, TTYPE_IS][..],
            b"xterm-256color",
            &[IAC, SE],
        ]
        .concat();
        assert_eq!(r, [&[IAC, WILL, OPT_TTYPE][..], &is, &is].concat());
    }

    #[test]
    fn window_size_is_escaped_and_sent_on_change() {
        let mut c = TelnetCodec::new(80, 24);
        let mut r = Vec::new();
        c.resize(255, 0x01FF, &mut r);
        assert!(r.is_empty(), "未协商前不得发送");
        c.decode(&[IAC, DO, OPT_NAWS], &mut Vec::new(), &mut r);
        let mut want = vec![IAC, WILL, OPT_NAWS, IAC, SB, OPT_NAWS];
        want.extend([0, 255, 255, 1, 255, 255, IAC, SE]);
        assert_eq!(r, want);
        r.clear();
        c.resize(255, 0x01FF, &mut r);
        assert!(r.is_empty(), "尺寸没变不重发");
        c.resize(120, 40, &mut r);
        assert_eq!(r, [IAC, SB, OPT_NAWS, 0, 120, 0, 40, IAC, SE]);
        r.clear();
        c.decode(&[IAC, DONT, OPT_NAWS], &mut Vec::new(), &mut r);
        r.clear();
        c.resize(80, 24, &mut r);
        assert!(r.is_empty(), "关闭后不得再发");
    }

    #[test]
    fn unknown_subnegotiation_is_swallowed_even_with_escaped_iac() {
        let s = [b'a', IAC, SB, 42, 1, IAC, IAC, 2, IAC, SE, b'b'];
        assert_eq!(one(&s), (b"ab".to_vec(), vec![]));
    }

    /// 缺了 SE 的子协商：后面的命令照常生效，数据不被继续吞掉。
    #[test]
    fn unterminated_subnegotiation_recovers() {
        let (out, r) = one(&[IAC, SB, 42, 1, 2, IAC, WILL, OPT_SGA, b'x']);
        assert_eq!((out, r), (b"x".to_vec(), vec![IAC, DO, OPT_SGA]));

        let mut s = vec![IAC, SB, 42];
        s.resize(s.len() + SB_CAP, b'.');
        let mut c = TelnetCodec::new(80, 24);
        let (mut out, mut r) = (Vec::new(), Vec::new());
        c.decode(&s, &mut out, &mut r);
        assert!(out.is_empty());
        c.decode(b".later", &mut out, &mut r);
        assert_eq!(out, b"later", "超过上限后应回到数据态");
        assert!(c.sb.capacity() <= 2 * SB_CAP);
    }

    #[test]
    fn cr_nul_is_unpadded_in_nvt_but_not_in_binary() {
        let nvt = |data: &[u8]| one(&[&[IAC, 241], data].concat()).0; // 先来一条 NOP
        assert_eq!(nvt(b"a\r\0b\r\nc\rd\0"), b"a\rb\r\nc\rd\0");
        assert_eq!(nvt(b"\r\0\0"), b"\r\0", "只丢紧跟 CR 的那一个 NUL");
        assert_eq!(nvt(b"\r\xFF\xFF\0"), b"\r\xFF\0", "CR 与 NUL 之间隔了数据");
        assert_eq!(one(b"\r\0").0, b"\r\0", "裸 TCP 对端：原样");
        let (out, _) = one(&[IAC, WILL, OPT_BINARY, b'\r', 0]);
        assert_eq!(out, b"\r\0");
    }

    #[test]
    fn encode_escapes_iac_always_and_pads_cr_only_for_telnet_peers() {
        let enc = |setup: &[u8], data: &[u8]| {
            let mut c = TelnetCodec::new(80, 24);
            c.decode(setup, &mut Vec::new(), &mut Vec::new());
            let mut out = Vec::new();
            c.encode(data, &mut out);
            out
        };
        // 裸 TCP 对端
        assert_eq!(enc(b"login:", b"ls\r\xFF"), b"ls\r\xFF\xFF");
        assert_eq!(enc(b"\xFF\xFF", b"\r"), b"\r", "转义数据不算 Telnet 证据");
        // 确认讲 Telnet
        let nvt = [IAC, WILL, OPT_ECHO];
        assert_eq!(enc(&nvt, b"\r"), b"\r\0");
        assert_eq!(enc(&nvt, b"a\r\nb\rc\r\r\n"), b"a\r\nb\r\0c\r\0\r\n");
        // 我方 binary 已启用
        assert_eq!(enc(&[IAC, DO, OPT_BINARY], b"\r\xFFx\r"), b"\r\xFF\xFFx\r");
    }

    /// 编码 → 解码互逆（两端都视对方为 Telnet），且与切分无关；任意字节都不 panic。
    #[test]
    fn encode_decode_roundtrip_and_random_input() {
        let mut x = 1u32;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            // 偏向控制字节，尽快走遍各状态
            const HOT: [u8; 10] = [IAC, IAC, SB, SE, WILL, DO, b'\r', b'\n', 0, 31];
            let r = (x >> 8) as u8;
            if x & 1 == 0 {
                HOT[r as usize % HOT.len()]
            } else {
                r
            }
        };
        for _ in 0..200 {
            let data: Vec<u8> = (0..300).map(|_| rnd()).collect();
            let mut tx = TelnetCodec::new(80, 24);
            tx.peer_speaks_telnet = true;
            let mut wire = Vec::new();
            for ch in data.chunks(7) {
                tx.encode(ch, &mut wire);
            }
            let mut rx = TelnetCodec::new(80, 24);
            rx.peer_speaks_telnet = true;
            let (mut got, mut reply) = (Vec::new(), Vec::new());
            for ch in wire.chunks(3) {
                rx.decode(ch, &mut got, &mut reply);
            }
            assert_eq!(got, data);
            assert!(reply.is_empty());

            assert_eq!(run(data.chunks(1)), one(&data), "随机输入的切分无关性");
        }
    }
}
