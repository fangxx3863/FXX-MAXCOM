//! Modbus RTU 主站。一次调用对应一帧请求，只接受本次请求的有效应答。
use super::exchange::{receive, timeout, Exchange};
use super::io::hex_upper;
use crate::server::{json, MaxcomMcp};
use maxcom_engine::session::SendPayload;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModbusParams {
    /// 已连接的会话。省略时使用当前页面。
    session: Option<String>,
    /// 从站地址 1..247，不允许广播。
    unit: u8,
    /// 十进制功能码。读 1/2/3/4，单写 5/6，多写 15/16。
    function: u8,
    /// 起始地址，使用协议中从 0 起算的地址。
    address: u16,
    /// 仅用于读操作。读位 1..2000，读寄存器 1..125。
    quantity: Option<u16>,
    /// 仅用于写操作。5/15 填 0 或 1，6/16 填寄存器值。单写仅一个值，多写最多 1968 位或 123 个寄存器。
    values: Option<Vec<u16>>,
    /// 应答等待毫秒数，默认 3000，上限 120000。
    timeout_ms: Option<u64>,
}

fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0xffffu16;
    for &b in bytes {
        crc ^= b as u16;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xa001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

fn append_crc(frame: &mut Vec<u8>) {
    frame.extend_from_slice(&crc16(frame).to_le_bytes());
}

impl ModbusParams {
    fn encode(&self) -> Result<Vec<u8>, String> {
        if !(1..=247).contains(&self.unit) {
            return Err("unit 需在 1..247 之间，不支持广播".into());
        }
        let mut frame = vec![self.unit, self.function];
        frame.extend_from_slice(&self.address.to_be_bytes());
        let count = match self.function {
            1..=4 => {
                if self.values.is_some() {
                    return Err("读操作只接受 quantity，不能带 values".into());
                }
                let n = self.quantity.ok_or("读操作必须给出 quantity")?;
                let limit = if self.function <= 2 { 2000 } else { 125 };
                if !(1..=limit).contains(&n) {
                    return Err(format!("quantity 需在 1..{limit} 之间"));
                }
                frame.extend_from_slice(&n.to_be_bytes());
                n
            }
            5 | 6 | 15 | 16 => {
                if self.quantity.is_some() {
                    return Err("写入数量由 values 确定，不接受 quantity".into());
                }
                let values = self.values.as_deref().ok_or("写操作必须给出 values")?;
                let limit = match self.function {
                    15 => 1968,
                    16 => 123,
                    _ => 1,
                };
                if !(1..=limit).contains(&values.len()) {
                    return Err(format!("values 需包含 1..{limit} 个值"));
                }
                let n = values.len() as u16;
                if matches!(self.function, 5 | 15) && values.iter().any(|&v| v > 1) {
                    return Err("线圈值仅允许 0 或 1".into());
                }
                if self.function >= 15 {
                    frame.extend_from_slice(&n.to_be_bytes());
                }
                match self.function {
                    5 => frame.extend_from_slice(&[if values[0] == 0 { 0 } else { 0xff }, 0]),
                    6 => frame.extend_from_slice(&values[0].to_be_bytes()),
                    15 => {
                        frame.push(values.len().div_ceil(8) as u8);
                        for group in values.chunks(8) {
                            let byte = group
                                .iter()
                                .enumerate()
                                .fold(0, |acc, (i, &v)| acc | ((v as u8) << i));
                            frame.push(byte);
                        }
                    }
                    _ => {
                        frame.push((values.len() * 2) as u8);
                        for value in values {
                            frame.extend_from_slice(&value.to_be_bytes())
                        }
                    }
                }
                n
            }
            _ => return Err("仅支持 RTU 功能码 1/2/3/4/5/6/15/16".into()),
        };
        if self.address.checked_add(count - 1).is_none() {
            return Err("地址范围超过 65535".into());
        }
        append_crc(&mut frame);
        Ok(frame)
    }

    fn data_bytes(&self) -> Option<usize> {
        let n = usize::from(self.quantity?);
        Some(if self.function <= 2 {
            n.div_ceil(8)
        } else {
            n * 2
        })
    }

    fn result(&self, frame: &[u8]) -> Value {
        if frame[1] & 0x80 != 0 {
            return json!({"ok":false,"exception_code":frame[2]});
        }
        match self.function {
            1 | 2 => {
                let bits: Vec<bool> = (0..usize::from(self.quantity.unwrap()))
                    .map(|i| frame[3 + i / 8] & (1 << (i % 8)) != 0)
                    .collect();
                json!({"ok":true,"bits":bits})
            }
            3 | 4 => {
                let registers: Vec<u16> = frame[3..frame.len() - 2]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| u16::from_be_bytes(*b))
                    .collect();
                json!({"ok":true,"registers":registers})
            }
            _ => json!({"ok":true,"written":self.values.as_ref().unwrap().len()}),
        }
    }
}

#[derive(Default)]
struct Decoder {
    pending: Vec<u8>,
    crc_errors: usize,
    bad_echo: bool,
}

impl Decoder {
    /// 以请求约束应答长度。即使噪声看起来像一段尚未到齐的帧，也继续检查后面的起点。
    fn push(&mut self, request: &[u8], data_bytes: Option<usize>, bytes: &[u8]) -> Option<Vec<u8>> {
        self.pending.extend_from_slice(bytes);
        let mut keep = self.pending.len();
        for start in 0..self.pending.len() {
            let candidate = &self.pending[start..];
            if candidate[0] != request[0] {
                continue;
            }
            if candidate.len() == 1 {
                keep = keep.min(start);
                continue;
            }
            let exception = candidate[1] == (request[1] | 0x80);
            if !exception && candidate[1] != request[1] {
                continue;
            }
            let len = if exception {
                5
            } else if let Some(n) = data_bytes {
                if candidate.get(2).is_some_and(|&b| usize::from(b) != n) {
                    continue;
                }
                n + 5
            } else {
                8
            };
            if candidate.len() < len {
                keep = keep.min(start);
                continue;
            }
            let frame = &candidate[..len];
            if crc16(frame) != 0 {
                self.crc_errors += 1;
                continue;
            }
            if !exception && data_bytes.is_none() && frame[2..6] != request[2..6] {
                self.bad_echo = true;
                continue;
            }
            return Some(frame.to_vec());
        }
        self.pending.drain(..keep);
        None
    }
}

#[tool_router(router = modbus_router, vis = "pub(super)")]
impl MaxcomMcp {
    #[tool(
        name = "modbus_request",
        description = "在已有链路上发送一条 Modbus RTU 请求并校验从站、功能码、长度、CRC 和写回显。读功能 1/2/3/4，写 5/6/15/16（会改变设备状态）。使用零基地址，超时不重发。"
    )]
    pub async fn modbus_request(
        &self,
        Parameters(p): Parameters<ModbusParams>,
    ) -> Result<String, String> {
        let frame = p.encode()?;
        let timeout = timeout(p.timeout_ms)?;
        let (id, mgr) = self.existing(p.session.as_deref())?;
        let request_hex = hex_upper(&frame);
        let tx = Exchange::send(
            mgr.clone(),
            SendPayload {
                text: None,
                hex: Some(request_hex.clone()),
                newline: String::new(),
                echo: false,
            },
        )
        .await?;
        let mut decoder = Decoder::default();
        let (reply, seq) = receive(&mgr, tx.after_seq, timeout, |data| {
            decoder.push(&frame, p.data_bytes(), data)
        })
        .await?;
        let mut result = match &reply {
            Some(r) => p.result(r),
            None => {
                let error = if decoder.bad_echo {
                    "write_echo_mismatch"
                } else if decoder.crc_errors > 0 {
                    "invalid_crc"
                } else {
                    "timeout"
                };
                json!({"ok": false, "error": error})
            }
        };
        result["session"] = json!(id);
        result["unit"] = json!(p.unit);
        result["function"] = json!(p.function);
        result["address"] = json!(p.address);
        result["request_hex"] = json!(request_hex);
        result["response_hex"] = json!(reply.as_deref().map(hex_upper));
        result["timed_out"] = json!(reply.is_none());
        result["crc_errors"] = json!(decoder.crc_errors);
        result["max_seq"] = json!(seq);
        json(&result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(function: u8, n: u16) -> ModbusParams {
        ModbusParams {
            unit: 1,
            function,
            address: 0,
            quantity: Some(n),
            values: None,
            session: None,
            timeout_ms: None,
        }
    }
    fn write(function: u8, values: &[u16]) -> ModbusParams {
        ModbusParams {
            quantity: None,
            values: Some(values.to_vec()),
            ..read(function, 1)
        }
    }

    #[test]
    fn rtu_function_layouts_and_limits() {
        assert_eq!(
            read(3, 10).encode().unwrap(),
            [1, 3, 0, 0, 0, 10, 0xc5, 0xcd]
        );
        for fc in [1, 2, 3, 4] {
            let n = if fc <= 2 { 2000 } else { 125 };
            assert_eq!(read(fc, n).data_bytes(), Some(250));
            assert!(read(fc, n + 1).encode().is_err());
            assert!(read(fc, 0).encode().is_err());
        }
        for (fc, values, data) in [
            (5, vec![1], vec![0xff, 0]),
            (5, vec![0], vec![0, 0]),
            (6, vec![0x1234], vec![0x12, 0x34]),
            (15, vec![1, 0, 1, 1, 0, 0, 0, 1, 1], vec![0, 9, 2, 0x8d, 1]),
            (16, vec![10, 0xbeef], vec![0, 2, 4, 0, 10, 0xbe, 0xef]),
        ] {
            let req = write(fc, &values).encode().unwrap();
            assert_eq!(crc16(&req), 0);
            assert_eq!(req[4..req.len() - 2], data);
        }
        for invalid in [
            read(7, 1),
            ModbusParams {
                unit: 0,
                ..read(3, 1)
            },
            ModbusParams {
                address: 65535,
                ..read(3, 2)
            },
            write(5, &[2]),
            write(6, &[1, 2]),
            write(15, &vec![0; 1969]),
            write(16, &[1; 124]),
            write(3, &[3]),
        ] {
            assert!(invalid.encode().is_err());
        }
    }

    #[test]
    fn decoder_ignores_noise_bad_crc_and_wrong_echo() {
        let query = read(1, 9);
        let req = query.encode().unwrap();
        let mut rx = Decoder::default();
        let mut good = vec![1, 1, 2, 0b01010101, 0xff];
        append_crc(&mut good);
        let mut bad = good.clone();
        bad[4] ^= 1;
        assert!(rx.push(&req, Some(2), &[3, 1, 1, 1, 0]).is_none());
        assert!(rx.push(&req, Some(2), &bad).is_none());
        assert!(rx.crc_errors > 0);
        assert!(rx.push(&req, Some(2), &good[..3]).is_none());
        let frame = rx.push(&req, Some(2), &good[3..]).unwrap();
        assert_eq!(
            query.result(&frame)["bits"],
            json!([true, false, true, false, true, false, true, false, true])
        );
        let mut rx = Decoder::default();
        let expected = write(6, &[12]).encode().unwrap();
        let wrong = write(6, &[13]).encode().unwrap();
        assert!(rx.push(&expected, None, &wrong).is_none());
        assert!(rx.bad_echo);
        assert_eq!(rx.push(&expected, None, &expected).unwrap(), expected);
    }

    #[test]
    fn exceptions_require_valid_crc_and_station() {
        let q = read(4, 2);
        let req = q.encode().unwrap();
        let mut rx = Decoder::default();
        for (station, function) in [(2, 0x84), (1, 0x83), (1, 0x84)] {
            let mut frame = vec![station, function, 2];
            append_crc(&mut frame);
            let result = rx.push(&req, Some(4), &frame);
            if (station, function) == (1, 0x84) {
                assert_eq!(
                    q.result(&result.unwrap()),
                    json!({"ok":false,"exception_code":2})
                );
            } else {
                assert!(result.is_none())
            }
        }
    }
}
