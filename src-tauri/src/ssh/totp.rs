//! TOTP（RFC 6238，SHA-1，6 位，30 秒窗口）计算，供 JumpServer 堡垒机的 OTP 认证使用。
//!
//! 只做两件纯计算的事：把 base32 种子解码成字节，再按时间窗口算出 6 位动态码。

use hmac::{Hmac, Mac};
use sha1::Sha1;

type HmacSha1 = Hmac<Sha1>;

fn base32_value(c: u8) -> Option<u8> {
    match c.to_ascii_uppercase() {
        b'A'..=b'Z' => Some(c.to_ascii_uppercase() - b'A'),
        b'2'..=b'7' => Some(c.to_ascii_uppercase() - b'2' + 26),
        _ => None,
    }
}

/// 把 base32 种子（RFC 4648）解码成字节。忽略空白、大小写不敏感、容忍尾部 `=` 填充。
pub fn decode_base32(seed: &str) -> Result<Vec<u8>, String> {
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    let mut out = Vec::new();
    for ch in seed.chars() {
        if ch == '=' || ch.is_whitespace() {
            continue;
        }
        let v = base32_value(ch as u8).ok_or_else(|| format!("非法的 base32 字符: {ch}"))?;
        acc = (acc << 5) | v as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    if out.is_empty() {
        return Err("OTP 种子为空".into());
    }
    if bits > 0 && (acc & ((1u32 << bits) - 1)) != 0 {
        // 末尾凑不满一个字节的零头必须是零（RFC 4648 的填充位）；非零说明种子被截断/损坏。
        return Err("base32 种子长度不完整".into());
    }
    Ok(out)
}

/// 按 `unix_secs` 时间戳算出 6 位零填充 TOTP 码（SHA-1，30 秒窗口）。
pub fn totp_code(seed: &str, unix_secs: u64) -> Result<String, String> {
    let key = decode_base32(seed)?;
    let counter = unix_secs / 30;
    let mut mac =
        HmacSha1::new_from_slice(&key).map_err(|e| format!("HMAC 初始化失败: {e}"))?;
    mac.update(&counter.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = (digest[19] & 0x0f) as usize;
    let bin = ((digest[offset] as u32 & 0x7f) << 24)
        | ((digest[offset + 1] as u32) << 16)
        | ((digest[offset + 2] as u32) << 8)
        | (digest[offset + 3] as u32);
    Ok(format!("{:06}", bin % 1_000_000))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totp_matches_rfc6238_sha1_vectors() {
        let seed = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        assert_eq!(totp_code(seed, 59).unwrap(), "287082");
        assert_eq!(totp_code(seed, 1111111109).unwrap(), "081804");
        assert_eq!(totp_code(seed, 2000000000).unwrap(), "279037");
    }

    #[test]
    fn decode_base32_accepts_lowercase_spaces_and_padding() {
        assert_eq!(decode_base32("MZXW6").unwrap(), b"foo");
        assert_eq!(decode_base32("MZXW6===").unwrap(), b"foo");
        assert_eq!(decode_base32(" mz xw 6 ").unwrap(), b"foo");
    }

    #[test]
    fn decode_base32_rejects_invalid_chars() {
        assert!(decode_base32("MZXW1").is_err()); // '1' 不在 base32 字母表
        assert!(decode_base32("").is_err());
    }

    #[test]
    fn decode_base32_rejects_truncated_length() {
        assert!(decode_base32("AB").is_err()); // 10 位，末尾 2 位凑不满一个字节
    }
}
