//! 两种校验。按位计算：最快的串口也就每秒几百 KB，不值得为它建表。

/// CRC-16/XMODEM
pub fn crc16(data: impl IntoIterator<Item = u8>) -> u16 {
    data.into_iter().fold(0, |crc, b| {
        (0..8).fold(crc ^ (u16::from(b) << 8), |c, _| {
            (c << 1) ^ if c & 0x8000 != 0 { 0x1021 } else { 0 }
        })
    })
}

/// CRC-32/ISO-HDLC
pub fn crc32(data: impl IntoIterator<Item = u8>) -> u32 {
    !data.into_iter().fold(!0, |crc, b| {
        (0..8).fold(crc ^ u32::from(b), |c, _| {
            (c >> 1) ^ if c & 1 != 0 { 0xEDB8_8320 } else { 0 }
        })
    })
}

#[cfg(test)]
mod tests {
    /// 标准校验值（各 CRC 目录通用的 "123456789"）
    #[test]
    fn check_values() {
        assert_eq!(super::crc16(*b"123456789"), 0x31C3);
        assert_eq!(super::crc32(*b"123456789"), 0xCBF4_3926);
    }
}
