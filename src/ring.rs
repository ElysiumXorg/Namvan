// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Fixed-capacity byte ring used for session scrollback.

#[derive(Debug)]
pub struct Ring {
    buf: Vec<u8>,
    cap: usize,
}

impl Ring {
    pub fn new(cap: usize) -> Self {
        Self {
            buf: Vec::new(),
            cap,
        }
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn cap(&self) -> usize {
        self.cap
    }

    pub fn push(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        if data.len() >= self.cap {
            self.buf.clear();
            self.buf.extend_from_slice(&data[data.len() - self.cap..]);
            return;
        }
        let overflow = self.buf.len() + data.len();
        if overflow > self.cap {
            let drop = overflow - self.cap;
            self.buf.drain(..drop);
        }
        self.buf.extend_from_slice(data);
    }

    pub fn tail(&self, max_bytes: usize) -> &[u8] {
        if max_bytes >= self.buf.len() {
            &self.buf
        } else {
            &self.buf[self.buf.len() - max_bytes..]
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_within_cap() {
        let mut r = Ring::new(8);
        r.push(b"abcdef");
        r.push(b"ghijkl");
        assert_eq!(r.len(), 8);
        assert_eq!(r.as_slice(), b"efghijkl");
        r.push(b"0123456789");
        assert_eq!(r.as_slice(), b"23456789");
        assert_eq!(r.tail(3), b"789");
    }
}
