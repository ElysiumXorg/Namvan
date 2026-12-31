//! Standard Base64 (RFC 4648) without extra crates.

const ENC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    let mut i = 0;
    while i + 3 <= data.len() {
        let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8) | (data[i + 2] as u32);
        out.push(ENC[((n >> 18) & 63) as usize] as char);
        out.push(ENC[((n >> 12) & 63) as usize] as char);
        out.push(ENC[((n >> 6) & 63) as usize] as char);
        out.push(ENC[(n & 63) as usize] as char);
        i += 3;
    }
    match data.len() - i {
        1 => {
            let n = (data[i] as u32) << 16;
            out.push(ENC[((n >> 18) & 63) as usize] as char);
            out.push(ENC[((n >> 12) & 63) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8);
            out.push(ENC[((n >> 18) & 63) as usize] as char);
            out.push(ENC[((n >> 12) & 63) as usize] as char);
            out.push(ENC[((n >> 6) & 63) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

fn dec_val(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

pub fn decode(s: &str) -> Result<Vec<u8>, String> {
    let bytes = s.as_bytes();
    if bytes.len() % 4 != 0 {
        return Err("invalid base64 length".into());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let mut i = 0;
    while i < bytes.len() {
        let pad = (bytes[i + 2] == b'=') as usize + (bytes[i + 3] == b'=') as usize;
        let a = dec_val(bytes[i]).ok_or_else(|| "invalid base64".to_string())?;
        let b = dec_val(bytes[i + 1]).ok_or_else(|| "invalid base64".to_string())?;
        let c = if bytes[i + 2] == b'=' {
            0
        } else {
            dec_val(bytes[i + 2]).ok_or_else(|| "invalid base64".to_string())?
        };
        let d = if bytes[i + 3] == b'=' {
            0
        } else {
            dec_val(bytes[i + 3]).ok_or_else(|| "invalid base64".to_string())?
        };
        if pad > 0 && i + 4 != bytes.len() {
            return Err("invalid base64 padding".into());
        }
        let n = ((a as u32) << 18) | ((b as u32) << 12) | ((c as u32) << 6) | (d as u32);
        out.push(((n >> 16) & 0xff) as u8);
        if pad < 2 {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if pad < 1 {
            out.push((n & 0xff) as u8);
        }
        i += 4;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        for sample in [&b""[..], b"f", b"fo", b"foo", b"foob", b"hello\n\0world"] {
            let enc = encode(sample);
            assert_eq!(decode(&enc).unwrap(), sample);
        }
    }
}
