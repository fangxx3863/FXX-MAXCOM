//! 帧解析器（PLT-T02/T03/T05）：trait、构造入口、Simple Binary 与自定义帧。
//! ASCII 见 [`super::ascii`]。
//!
//! INV-2：数据错位跳过只推进解析器本地游标（`skip_one`），不写回原始流。
//! 解析为纯函数式推进（bytes → 采样帧），跨片段状态仅在缓冲区。

use super::ascii::{AsciiConfig, AsciiParser};
use super::format::{ByteOrder, DType, DataFormat};
use super::{ChannelInfo, Frame, LinePreview, PlotEvent};
use std::any::Any;
use thiserror::Error;

#[derive(Debug, Error, PartialEq)]
pub enum ParseError {
    #[error("unsupported data format: {0}")]
    Unsupported(String),
    #[error("channel_count must be >= 1")]
    BadChannelCount,
    /// 定长载荷装不下整数个样本：永远解不出一帧，却会被看成链路坏帧
    #[error("custom_frame: frame_length_not_multiple: {length} is not a multiple of {unit} bytes (channels x sample size)")]
    FrameLength { length: usize, unit: usize },
}

/// 解析器认识的通道，[`FrameParser::forget`] 交出、[`FrameParser::recall`] 收回
pub type Known = Box<dyn Any + Send>;

/// 流式解析器：feed 原始字节，产出完整帧。
pub trait FrameParser: Send {
    fn feed(&mut self, data: &[u8], out: &mut dyn FnMut(Frame));
    /// 数据错位跳过：本地游标跳过 1 字节重新对齐（INV-2）。
    fn skip_one(&mut self);
    fn reset(&mut self);
    /// 累计解析错误（坏行/无法解析），供统计页展示
    fn error_count(&self) -> u64;
    /// ASCII 表头智能识别出的通道名（无则空）
    fn channel_names(&self) -> Vec<String> {
        Vec::new()
    }
    /// 通道名 + 单位；默认只有名字
    fn channels(&self) -> Vec<ChannelInfo> {
        self.channel_names()
            .into_iter()
            .map(|name| ChannelInfo {
                name,
                unit: String::new(),
            })
            .collect()
    }
    /// 与 [`feed`](Self::feed) 相同的推进，但区分逐点与分包。默认：每帧都是逐点。
    fn feed_events(&mut self, data: &[u8], out: &mut dyn FnMut(PlotEvent)) {
        self.feed(data, &mut |f| out(PlotEvent::Row(f)));
    }
    /// 链路重连：丢弃半截数据重新对齐，但保留已识别的通道（下标不变，波形可接续）。
    fn resync(&mut self) {
        self.reset();
    }
    /// 数据中间缺了 `n` 字节，后面的从缺口之后接着来
    fn skip_gap(&mut self, _n: u64) {
        self.resync();
        self.skip_partial();
    }
    /// 用户清空波形：忘掉已识别的通道，但**不动字节游标**——数据流没有断，
    /// 丢掉手上的半帧会让无帧头的二进制流从此错位，也会把半行文本当成整行。
    /// 忘掉的交给调用方保管，用户撤销清空时由 [`recall`](Self::recall) 收回。
    fn forget(&mut self) -> Known {
        Box::new(())
    }
    /// 撤销清空：重新认得原来的通道（下标不变，波形可接续）；字节游标同样不动
    fn recall(&mut self, _known: Known) {}
    /// 即将收到的数据从一行 / 一帧的中间开始：跳到下一个边界再解析。
    /// 没有边界标记的二进制格式无从判断，不处理。
    fn skip_partial(&mut self) {}
    /// 即将收到的数据从一行的开头开始：首行不必再怀疑是残行
    fn trust_first_line(&mut self) {}
    /// 最近一行的解析预览（仅文本格式）
    fn preview(&self) -> Option<LinePreview> {
        None
    }
}

/// 按配置构造解析器。CustomFrame 校验解析在 M3 接入（契约字段已建模）。
pub fn make_parser(fmt: &DataFormat) -> Result<Box<dyn FrameParser>, ParseError> {
    match fmt {
        DataFormat::SimpleBinary {
            channel_count,
            dtype,
            byte_order,
        } => {
            if *channel_count == 0 {
                return Err(ParseError::BadChannelCount);
            }
            Ok(Box::new(SimpleBinaryParser {
                frame_size: *channel_count as usize * dtype.size(),
                dtype: *dtype,
                big_endian: *byte_order == ByteOrder::Big,
                buf: Vec::new(),
                skip: 0,
                errors: 0,
            }))
        }
        DataFormat::AsciiDelimited {
            delimiter,
            filter_prefix,
            split,
            channel_count,
        } => Ok(Box::new(AsciiParser::new(AsciiConfig {
            delimiter: delimiter.clone(),
            filter_prefix: filter_prefix.clone(),
            split: *split,
            channel_count: *channel_count as usize,
        }))),
        DataFormat::CustomFrame {
            frame_header,
            frame_tail: _, // 帧尾暂不参与解析（SerialPlot 风格仅帧头+长度+校验）
            frame_length,
            dtype,
            byte_order,
            checksum,
            channel_count,
        } => {
            if *channel_count == 0 {
                return Err(ParseError::BadChannelCount);
            }
            let header = parse_hex(frame_header).map_err(ParseError::Unsupported)?;
            if header.is_empty() {
                return Err(ParseError::Unsupported(
                    "custom_frame: empty frame_header".into(),
                ));
            }
            if let Some(n) = frame_length {
                if *n == 0 {
                    return Err(ParseError::Unsupported(
                        "custom_frame: zero frame_length".into(),
                    ));
                }
                let (length, unit) = (*n as usize, *channel_count as usize * dtype.size());
                if !length.is_multiple_of(unit) {
                    return Err(ParseError::FrameLength { length, unit });
                }
            }
            if matches!(checksum, crate::plot::format::Checksum::Crc16) {
                return Err(ParseError::Unsupported("custom_frame: crc16 (M3+)".into()));
            }
            Ok(Box::new(CustomFrameParser {
                header,
                fixed_payload: frame_length.map(|n| n as usize),
                dtype: *dtype,
                big_endian: *byte_order == ByteOrder::Big,
                checksum_enabled: matches!(checksum, crate::plot::format::Checksum::Sum),
                channel_count: *channel_count as usize,
                buf: Vec::new(),
                errors: 0,
            }))
        }
    }
}

/// 解析十六进制帧头字符串（容忍空格，如 "AA BB" / "AABB"）
fn parse_hex(s: &str) -> Result<Vec<u8>, String> {
    let hex: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if !hex.len().is_multiple_of(2) {
        return Err(format!("custom_frame: odd-length hex header: {s:?}"));
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&hex[i..i + 2], 16)
                .map_err(|e| format!("custom_frame: bad hex header: {e}"))
        })
        .collect()
}

/// Simple Binary：无帧头定长帧（channel_count × dtype.size），跨片段缓冲 + 本地游标。
pub struct SimpleBinaryParser {
    frame_size: usize,
    dtype: DType,
    big_endian: bool,
    buf: Vec<u8>,
    /// 还要跳过几个尚未收到的字节：数据恰好停在帧边界时，缓冲里没有东西可跳
    skip: usize,
    errors: u64,
}

impl SimpleBinaryParser {
    fn decode_frame(&self, bytes: &[u8]) -> Frame {
        let n = self.frame_size / self.dtype.size();
        let mut frame = Vec::with_capacity(n);
        for i in 0..n {
            let b = &bytes[i * self.dtype.size()..(i + 1) * self.dtype.size()];
            let v = read_scalar(b, self.dtype, self.big_endian);
            frame.push(v);
        }
        frame
    }
}

impl FrameParser for SimpleBinaryParser {
    fn feed(&mut self, data: &[u8], out: &mut dyn FnMut(Frame)) {
        let skipped = self.skip.min(data.len());
        self.skip -= skipped;
        self.buf.extend_from_slice(&data[skipped..]);
        while self.buf.len() >= self.frame_size {
            let frame: Vec<u8> = self.buf.drain(..self.frame_size).collect();
            out(self.decode_frame(&frame));
        }
    }

    fn skip_one(&mut self) {
        if self.buf.is_empty() {
            self.skip += 1;
        } else {
            self.buf.remove(0);
        }
    }

    /// 没有边界标记可找，但缺多少是知道的：算出下一帧从哪开始，对齐不丢
    fn skip_gap(&mut self, n: u64) {
        let due = self.skip as i64 - self.buf.len() as i64 - n as i64;
        self.skip = due.rem_euclid(self.frame_size as i64) as usize;
        self.buf.clear();
    }

    fn reset(&mut self) {
        self.buf.clear();
        self.skip = 0;
    }

    fn error_count(&self) -> u64 {
        self.errors
    }
}

fn read_scalar(bytes: &[u8], dtype: DType, big_endian: bool) -> f64 {
    match dtype {
        DType::I8 => bytes[0] as i8 as f64,
        DType::U8 => bytes[0] as f64,
        DType::I16 if big_endian => i16::from_be_bytes([bytes[0], bytes[1]]) as f64,
        DType::I16 => i16::from_le_bytes([bytes[0], bytes[1]]) as f64,
        DType::U16 if big_endian => u16::from_be_bytes([bytes[0], bytes[1]]) as f64,
        DType::U16 => u16::from_le_bytes([bytes[0], bytes[1]]) as f64,
        DType::I32 if big_endian => i32::from_be_bytes(bytes[..4].try_into().unwrap()) as f64,
        DType::I32 => i32::from_le_bytes(bytes[..4].try_into().unwrap()) as f64,
        DType::U32 if big_endian => u32::from_be_bytes(bytes[..4].try_into().unwrap()) as f64,
        DType::U32 => u32::from_le_bytes(bytes[..4].try_into().unwrap()) as f64,
        DType::I64 if big_endian => i64::from_be_bytes(bytes.try_into().unwrap()) as f64,
        DType::I64 => i64::from_le_bytes(bytes.try_into().unwrap()) as f64,
        DType::U64 if big_endian => u64::from_be_bytes(bytes.try_into().unwrap()) as f64,
        DType::U64 => u64::from_le_bytes(bytes.try_into().unwrap()) as f64,
        DType::F32 if big_endian => f32::from_be_bytes(bytes[..4].try_into().unwrap()) as f64,
        DType::F32 => f32::from_le_bytes(bytes[..4].try_into().unwrap()) as f64,
        DType::F64 if big_endian => f64::from_be_bytes(bytes.try_into().unwrap()),
        DType::F64 => f64::from_le_bytes(bytes.try_into().unwrap()),
    }
}

/// 自定义帧（对齐 SerialPlot FramedDecoder 语义）：
/// `[帧头][载荷][校验?]`；载荷 = 行数×通道数 个样本交织；
/// 帧长两种模式：定长字节 / 载荷首字节为长度；校验 = 载荷逐字节累加和（低 8 位）。
/// 失步/坏帧按 INV-2 从缓冲首字节跳过重同步。
pub struct CustomFrameParser {
    header: Vec<u8>,
    /// Some(n)=定长载荷 n 字节；None=载荷首字节为长度
    fixed_payload: Option<usize>,
    dtype: DType,
    big_endian: bool,
    checksum_enabled: bool,
    channel_count: usize,
    buf: Vec<u8>,
    errors: u64,
}

impl CustomFrameParser {
    fn sample_size(&self) -> usize {
        self.dtype.size()
    }

    fn checksum_len(&self) -> usize {
        if self.checksum_enabled {
            1
        } else {
            0
        }
    }

    /// 尝试从缓冲提取帧（一帧载荷可含多行样本）。空 Vec=数据不足等待；
    /// Err(())=坏帧已计错误并消费若干字节，外层循环继续。
    fn try_extract(&mut self) -> Result<Vec<Frame>, ()> {
        // 1. 定位帧头：非零前缀直接丢弃；无完整帧头时保留可能是半截头的尾部
        let pos = find(&self.buf, &self.header);
        match pos {
            Some(0) => {}
            Some(p) => {
                self.buf.drain(..p);
            }
            None => {
                let keep = self.header.len().saturating_sub(1);
                if self.buf.len() > keep {
                    self.buf.drain(..self.buf.len() - keep);
                }
                return Ok(Vec::new());
            }
        }
        // 2. 载荷长度与载荷起点（首字节模式：长度字节本身不计入载荷）
        let body_start = self.header.len();
        let unit = self.channel_count * self.sample_size();
        let (payload_start, payload_len) = match self.fixed_payload {
            Some(n) => (body_start, n),
            None => {
                if self.buf.len() <= body_start {
                    return Ok(Vec::new()); // 长度字节未到
                }
                let n = self.buf[body_start] as usize;
                if n == 0 || !n.is_multiple_of(unit) {
                    self.errors += 1;
                    // 只跳 1 字节：帧头自己会重叠时（AA AA），真正的帧头可能从下一个字节开始
                    self.buf.drain(..1);
                    return Err(());
                }
                (body_start + 1, n)
            }
        };
        // 3. 凑齐整帧（含可选校验字节）
        let total = payload_start + payload_len + self.checksum_len();
        if self.buf.len() < total {
            return Ok(Vec::new());
        }
        let payload = self.buf[payload_start..payload_start + payload_len].to_vec();
        if self.checksum_enabled {
            let calc = payload.iter().fold(0u8, |a, b| a.wrapping_add(*b));
            if calc != self.buf[payload_start + payload_len] {
                self.errors += 1;
                self.buf.drain(..1); // 仅跳 1 字节：帧头可能出现在数据中，保守重找
                return Err(());
            }
        }
        self.buf.drain(..total);
        // 4. 解码交织样本 → 每行一个 Frame（通道数宽）
        let sz = self.sample_size();
        let rows = payload_len / (self.channel_count * sz);
        let mut frames = Vec::with_capacity(rows);
        for r in 0..rows {
            let mut frame = Vec::with_capacity(self.channel_count);
            for c in 0..self.channel_count {
                let off = (r * self.channel_count + c) * sz;
                frame.push(read_scalar(
                    &payload[off..off + sz],
                    self.dtype,
                    self.big_endian,
                ));
            }
            frames.push(frame);
        }
        Ok(frames)
    }
}

/// 在 hay 中查找 needle 首次出现位置
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&i| &hay[i..i + needle.len()] == needle)
}

impl FrameParser for CustomFrameParser {
    fn feed(&mut self, data: &[u8], out: &mut dyn FnMut(Frame)) {
        self.buf.extend_from_slice(data);
        loop {
            match self.try_extract() {
                Ok(frames) if frames.is_empty() => break, // 数据不足，等待更多字节
                Ok(frames) => {
                    for f in frames {
                        out(f);
                    }
                }
                Err(()) => continue, // 坏帧已消费，继续找下一帧
            }
        }
    }

    fn skip_one(&mut self) {
        if !self.buf.is_empty() {
            self.buf.remove(0);
        }
    }

    fn reset(&mut self) {
        self.buf.clear();
    }

    fn error_count(&self) -> u64 {
        self.errors
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(p: &mut dyn FrameParser, data: &[u8]) -> Vec<Frame> {
        let mut frames = Vec::new();
        p.feed(data, &mut |f| frames.push(f));
        frames
    }

    fn sb_parser(ch: u32, dtype: DType, bo: ByteOrder) -> Box<dyn FrameParser> {
        make_parser(&DataFormat::SimpleBinary {
            channel_count: ch,
            dtype,
            byte_order: bo,
        })
        .unwrap()
    }

    #[test]
    fn simple_binary_le_float32() {
        let mut p = sb_parser(2, DType::F32, ByteOrder::Little);
        // 两帧数据一次喂入：帧1 = [1.0, -2.0]，帧2 = [3.5, 0.25]
        let mut bytes = Vec::new();
        for v in [1.0f32, -2.0, 3.5, 0.25] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let frames = collect(p.as_mut(), &bytes);
        assert_eq!(frames, vec![vec![1.0, -2.0], vec![3.5, 0.25]]);
    }

    #[test]
    fn simple_binary_big_endian_int16_split_across_chunks() {
        let mut p = sb_parser(2, DType::I16, ByteOrder::Big);
        let frames = collect(p.as_mut(), &[0x00, 0x01]); // 半帧
        assert!(frames.is_empty());
        let frames = collect(p.as_mut(), &[0x00, 0x02, 0xFF, 0xFE]); // 补齐 + 下一帧前半
        assert_eq!(frames, vec![vec![1.0, 2.0]]);
        let frames = collect(p.as_mut(), &[0x00, 0x03]); // -2 = 0xFFFE
        assert_eq!(frames, vec![vec![-2.0, 3.0]]);
    }

    #[test]
    fn skip_one_realigns_local_cursor() {
        // 1 通道 I16：帧长 2 字节。线上流：EE | 01 00 | 02 00，EE 为混入垃圾
        let mut p = sb_parser(1, DType::I16, ByteOrder::Little);
        // 错位：把 (EE 01) 当作一帧读出垃圾值 0x01EE
        let frames = collect(p.as_mut(), &[0xEE, 0x01, 0x00]);
        assert_eq!(frames, vec![vec![494.0]]);
        // 缓冲残留 1 字节（0x00）→ INV-2：本地游标跳过 1 字节重新对齐
        p.skip_one();
        let frames = collect(p.as_mut(), &[0x02, 0x00]);
        assert_eq!(frames, vec![vec![2.0]]);
    }

    #[test]
    fn ascii_delimited_with_prefix() {
        let mut p = make_parser(&DataFormat::AsciiDelimited {
            delimiter: ",".into(),
            filter_prefix: Some("DATA:".into()),
            split: Default::default(),
            channel_count: 2,
        })
        .unwrap();
        // 无前缀行被静默过滤（非错误）；有前缀但列数不齐才计错误
        let frames = collect(
            p.as_mut(),
            b"DATA: 1.5, 2.5\r\nnoise line here\nDATA: oops\nDATA: 3,4\n",
        );
        assert_eq!(frames, vec![vec![1.5, 2.5], vec![3.0, 4.0]]);
        assert_eq!(p.error_count(), 1);
    }

    #[test]
    fn ascii_split_across_chunks() {
        let mut p = make_parser(&DataFormat::AsciiDelimited {
            delimiter: " ".into(),
            filter_prefix: None,
            split: Default::default(),
            channel_count: 3,
        })
        .unwrap();
        assert!(collect(p.as_mut(), b"1 2 ").is_empty());
        let frames = collect(p.as_mut(), b"3\r");
        assert_eq!(frames, vec![vec![1.0, 2.0, 3.0]]);
    }

    #[test]
    fn ascii_auto_relocks_after_consecutive_new_width() {
        let mut p = make_parser(&DataFormat::AsciiDelimited {
            delimiter: ",".into(),
            filter_prefix: None,
            split: Default::default(),
            channel_count: 0,
        })
        .unwrap();
        // 两行同宽才算锁定：单独的首行可能只是残行
        assert_eq!(
            collect(p.as_mut(), b"123,456\r\n124,457\r\n"),
            vec![vec![123.0, 456.0], vec![124.0, 457.0]]
        );
        // 换 3 列：前 19 条暂按坏行记
        let n = collect(p.as_mut(), "1,2,3\n".repeat(19).as_bytes()).len();
        assert_eq!((n, p.error_count()), (0, 19));
        // 第 20 条同宽 → 换锁，攒下的行一并补画，不再算坏行
        let rows = collect(p.as_mut(), b"7,8,9\n");
        assert_eq!((rows.len(), p.error_count()), (20, 0));
        assert_eq!(rows[0], vec![1.0, 2.0, 3.0]);
        assert_eq!(rows[19], vec![7.0, 8.0, 9.0]);
        // 换锁后旧宽度又成坏行
        assert!(collect(p.as_mut(), b"9,9\n").is_empty());
        assert_eq!(p.error_count(), 1);
    }

    #[test]
    fn ascii_auto_alternating_widths_never_relock() {
        let mut p = make_parser(&DataFormat::AsciiDelimited {
            delimiter: ",".into(),
            filter_prefix: None,
            split: Default::default(),
            channel_count: 0,
        })
        .unwrap();
        assert_eq!(collect(p.as_mut(), b"1,2\n1,2\n").len(), 2);
        // 3/4 列交替抖动：宽度不连续命中，永不换锁，全部按坏行丢弃
        let frames = collect(p.as_mut(), b"1,2,3\n1,2,3,4\n1,2,3\n1,2,3,4\n1,2,3\n");
        assert!(frames.is_empty());
        assert_eq!(p.error_count(), 5);
        // 正常行继续出帧
        assert_eq!(collect(p.as_mut(), b"5,6\n"), vec![vec![5.0, 6.0]]);
    }

    #[test]
    fn ascii_header_line_extracts_names() {
        let mut p = make_parser(&DataFormat::AsciiDelimited {
            delimiter: ",".into(),
            filter_prefix: None,
            split: Default::default(),
            channel_count: 0,
        })
        .unwrap();
        // 带标签的行：数值提取为数据帧，字母部分成为通道名
        let frames = collect(p.as_mut(), b"Voltage 123V, Amp 2.4A\n");
        assert_eq!(frames, vec![vec![123.0, 2.4]]);
        assert_eq!(p.error_count(), 0);
        assert_eq!(
            p.channel_names(),
            vec!["Voltage".to_string(), "Amp".to_string()]
        );
        let units: Vec<String> = p.channels().into_iter().map(|c| c.unit).collect();
        assert_eq!(units, vec!["V".to_string(), "A".to_string()]);
        // 后续纯数字行正常出帧（列数已锁定）
        let frames = collect(p.as_mut(), b"12.5, 3.3\n");
        assert_eq!(frames, vec![vec![12.5, 3.3]]);
    }

    #[test]
    fn ascii_header_baseline_raw() {
        let mut p = make_parser(&DataFormat::AsciiDelimited {
            delimiter: ",".into(),
            filter_prefix: None,
            split: Default::default(),
            channel_count: 0,
        })
        .unwrap();
        let frames = collect(p.as_mut(), b"baseline: 1234, raw: 4567\n");
        assert_eq!(frames, vec![vec![1234.0, 4567.0]]);
        assert_eq!(
            p.channel_names(),
            vec!["baseline".to_string(), "raw".to_string()]
        );
    }

    #[test]
    fn ascii_pure_header_line_then_data() {
        let mut p = make_parser(&DataFormat::AsciiDelimited {
            delimiter: ",".into(),
            filter_prefix: None,
            split: Default::default(),
            channel_count: 0,
        })
        .unwrap();
        // 纯表头（整行无任何数字）：只记名字不出帧、不计错误
        assert!(collect(p.as_mut(), b"vol,tmp\n").is_empty());
        assert_eq!(p.error_count(), 0);
        assert_eq!(
            p.channel_names(),
            vec!["vol".to_string(), "tmp".to_string()]
        );
        assert_eq!(collect(p.as_mut(), b"1,2\n"), vec![vec![1.0, 2.0]]);
    }

    #[test]
    fn ascii_mixed_labels_signs_and_bare_numbers() {
        let mut p = make_parser(&DataFormat::AsciiDelimited {
            delimiter: ",".into(),
            filter_prefix: None,
            split: Default::default(),
            channel_count: 0,
        })
        .unwrap();
        // 混合边界：冒号标签 / 紧贴标签 / 空格标签 / 负号归属 / 无标签裸数 / CRLF
        let frames = collect(p.as_mut(), b"vol: 123, tmp456, foo 789, bar-123, 567\r\n");
        assert_eq!(frames, vec![vec![123.0, 456.0, 789.0, -123.0, 567.0]]);
        assert_eq!(
            p.channel_names(),
            vec![
                "vol".to_string(),
                "tmp".to_string(),
                "foo".to_string(),
                "bar".to_string(),
                String::new(), // 无标签列 → 前端回退 CH5
            ]
        );
        assert_eq!(p.error_count(), 0);
    }

    #[test]
    fn ascii_number_extraction_edges_and_bad_lines() {
        let mut p = make_parser(&DataFormat::AsciiDelimited {
            delimiter: ",".into(),
            filter_prefix: None,
            split: Default::default(),
            channel_count: 0,
        })
        .unwrap();
        // 数值扫描边界：指数、前导点、显式正负号；0x 十六进制
        let frames = collect(p.as_mut(), b"a 1e-3, b +.5, c -2., d 0x1F\n");
        assert_eq!(frames, vec![vec![0.001, 0.5, -2.0, 31.0]]);
        // 有内容但无数值的段 → 坏行计错误
        assert!(collect(p.as_mut(), b"1,abc\n").is_empty());
        assert_eq!(p.error_count(), 1);
        // 行尾多余分隔符：空段跳过不出错（新实例：上方 parser 的 auto 已锁 4 通道）
        let mut p2 = make_parser(&DataFormat::AsciiDelimited {
            delimiter: ",".into(),
            filter_prefix: None,
            split: Default::default(),
            channel_count: 0,
        })
        .unwrap();
        let frames = collect(p2.as_mut(), b"7,8,\n");
        assert_eq!(frames, vec![vec![7.0, 8.0]]);
        assert_eq!(p2.error_count(), 0);
    }

    #[test]
    fn ascii_auto_reset_restores_detection() {
        let mut p = make_parser(&DataFormat::AsciiDelimited {
            delimiter: ",".into(),
            filter_prefix: None,
            split: Default::default(),
            channel_count: 0,
        })
        .unwrap();
        assert_eq!(collect(p.as_mut(), b"1,2\n"), vec![vec![1.0, 2.0]]);
        p.reset();
        // reset 后回到未锁定状态，首行重新探测列数
        assert_eq!(collect(p.as_mut(), b"7,8,9\n"), vec![vec![7.0, 8.0, 9.0]]);
    }

    #[test]
    fn ascii_auto_locks_channel_count_on_first_line() {
        let mut p = make_parser(&DataFormat::AsciiDelimited {
            delimiter: ",".into(),
            filter_prefix: None,
            split: Default::default(),
            channel_count: 0, // 自动
        })
        .unwrap();
        let frames = collect(p.as_mut(), b"1,2,3\n");
        assert_eq!(frames, vec![vec![1.0, 2.0, 3.0]]);
        // 锁定为 3 列后，同宽行正常、异宽行计为坏行
        let frames = collect(p.as_mut(), b"4,5,6\n7,8\n8,9,10\n");
        assert_eq!(frames, vec![vec![4.0, 5.0, 6.0], vec![8.0, 9.0, 10.0]]);
        assert_eq!(p.error_count(), 1);
    }

    #[test]
    fn ascii_auto_with_prefix_and_crlf() {
        let mut p = make_parser(&DataFormat::AsciiDelimited {
            delimiter: " ".into(),
            filter_prefix: Some("DATA:".into()),
            split: Default::default(),
            channel_count: 0,
        })
        .unwrap();
        let frames = collect(p.as_mut(), b"DATA: 1.5 2.5\r\nnoise line\nDATA: 3 4\r\n");
        // "noise line" 无前缀 → 静默过滤；锁定 2 列后正常出帧
        assert_eq!(frames, vec![vec![1.5, 2.5], vec![3.0, 4.0]]);
        assert_eq!(p.error_count(), 0);
    }

    #[test]
    fn rejects_bad_configs() {
        assert!(matches!(
            make_parser(&DataFormat::SimpleBinary {
                channel_count: 0,
                dtype: DType::U8,
                byte_order: ByteOrder::Little
            }),
            Err(ParseError::BadChannelCount)
        ));
        assert!(make_parser(&DataFormat::CustomFrame {
            frame_header: "AA55".into(),
            frame_tail: None,
            frame_length: None,
            dtype: DType::U16,
            byte_order: ByteOrder::Big,
            checksum: Default::default(),
            channel_count: 1,
        })
        .is_ok());
        // 空白帧头 → 非法
        assert!(matches!(
            make_parser(&DataFormat::CustomFrame {
                frame_header: "  ".into(),
                frame_tail: None,
                frame_length: None,
                dtype: DType::U16,
                byte_order: ByteOrder::Big,
                checksum: Default::default(),
                channel_count: 1,
            }),
            Err(ParseError::Unsupported(_))
        ));
    }

    #[test]
    fn custom_frame_fixed_u8_resync_and_split() {
        let mut p = make_parser(&DataFormat::CustomFrame {
            frame_header: "AA BB".into(),
            frame_tail: None,
            frame_length: Some(1),
            dtype: DType::U8,
            byte_order: ByteOrder::Little,
            checksum: crate::plot::format::Checksum::None,
            channel_count: 1,
        })
        .unwrap();
        // 帧头前噪声 + 两帧完整 + 半截帧头（跨片段）
        let frames = collect(
            p.as_mut(),
            &[0x00, 0xAA, 0xBB, 0x2A, 0xAA, 0xBB, 0xFF, 0xAA],
        );
        assert_eq!(frames, vec![vec![42.0], vec![255.0]]);
        let mut got = Vec::new();
        p.feed(&[0xBB, 0x07], &mut |f| got.push(f));
        assert_eq!(got, vec![vec![7.0]], "半截帧头应在下一片段补齐后出帧");
    }

    fn custom(header: &str, length: Option<u32>, channels: u32) -> DataFormat {
        DataFormat::CustomFrame {
            frame_header: header.into(),
            frame_tail: None,
            frame_length: length,
            dtype: DType::I16,
            byte_order: ByteOrder::Little,
            checksum: crate::plot::format::Checksum::None,
            channel_count: channels,
        }
    }

    /// 装不下整数个样本的帧长永远画不出东西，配置时就说清楚
    #[test]
    fn custom_frame_length_must_hold_whole_samples() {
        for (length, channels, ok) in [(1, 1, false), (6, 2, false), (2, 1, true), (8, 2, true)] {
            match make_parser(&custom("AA BB", Some(length), channels)) {
                Ok(_) => assert!(ok, "{length} {channels}"),
                Err(e) => {
                    assert!(!ok, "{length} {channels}");
                    let text = e.to_string();
                    assert!(text.contains("frame_length_not_multiple"), "{text}");
                }
            }
        }
    }

    /// 帧头自身重叠（`AA AA`）时，前面多出一个相同的字节不能吃掉后面的好帧
    #[test]
    fn custom_frame_survives_a_stray_header_byte() {
        for (header, stray) in [
            ("AA AA", &[0xAAu8][..]),
            ("FF FF FF", &[0xFF]),
            ("55 AA 55", &[0x55, 0xAA]),
        ] {
            let mut p = make_parser(&custom(header, None, 2)).unwrap();
            let head: Vec<u8> = header
                .split(' ')
                .map(|h| u8::from_str_radix(h, 16).unwrap())
                .collect();
            let mut bytes = stray.to_vec();
            for v in 1..=3u8 {
                bytes.extend(&head);
                bytes.extend([4, v, 0, 9, 0]);
            }
            let frames = collect(p.as_mut(), &bytes);
            assert_eq!(frames, [[1.0, 9.0], [2.0, 9.0], [3.0, 9.0]], "{header}");
        }
    }

    #[test]
    fn custom_frame_first_byte_len_two_channels_checksum() {
        let mut p = make_parser(&DataFormat::CustomFrame {
            frame_header: "AABB".into(),
            frame_tail: None,
            frame_length: None, // 载荷首字节 = 长度
            dtype: DType::U16,
            byte_order: ByteOrder::Little,
            checksum: crate::plot::format::Checksum::Sum,
            channel_count: 2,
        })
        .unwrap();
        // len=4；v0=LE(01 00)=1，v1=LE(02 00)=2；sum=01+00+02+00=3
        let frames = collect(
            p.as_mut(),
            &[0xAA, 0xBB, 0x04, 0x01, 0x00, 0x02, 0x00, 0x03],
        );
        assert_eq!(frames, vec![vec![1.0, 2.0]]);
        // 校验错坏帧跳过重同步；随后好帧照常
        let bad_then_good: [u8; 16] = [
            0xAA, 0xBB, 0x04, 0x01, 0x00, 0x02, 0x00, 0xFF, //
            0xAA, 0xBB, 0x04, 0x03, 0x00, 0x04, 0x00, 0x07,
        ];
        let frames = collect(p.as_mut(), &bad_then_good);
        assert_eq!(p.error_count(), 1);
        assert_eq!(frames, vec![vec![3.0, 4.0]]);
    }
}
