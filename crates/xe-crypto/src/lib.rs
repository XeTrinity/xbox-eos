//! Crypto primitives used by the boot chain. No keys live in this crate:
//! every key comes from the user's own console via `keys.toml`.

use sha1::{Digest, Sha1};

/// RC4 stream cipher (encrypt and decrypt are the same operation).
pub struct Rc4 {
    s: [u8; 256],
    i: u8,
    j: u8,
}

impl Rc4 {
    pub fn new(key: &[u8]) -> Self {
        assert!(!key.is_empty(), "RC4 key must not be empty");
        let mut s = [0u8; 256];
        for (i, v) in s.iter_mut().enumerate() {
            *v = i as u8;
        }
        let mut j = 0u8;
        for i in 0..256 {
            j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
            s.swap(i, j as usize);
        }
        Rc4 { s, i: 0, j: 0 }
    }

    pub fn apply(&mut self, data: &mut [u8]) {
        for b in data {
            self.i = self.i.wrapping_add(1);
            self.j = self.j.wrapping_add(self.s[self.i as usize]);
            self.s.swap(self.i as usize, self.j as usize);
            let k = self.s[(self.s[self.i as usize].wrapping_add(self.s[self.j as usize])) as usize];
            *b ^= k;
        }
    }
}

pub fn rc4(key: &[u8], data: &mut [u8]) {
    Rc4::new(key).apply(data);
}

pub fn sha1(parts: &[&[u8]]) -> [u8; 20] {
    let mut h = Sha1::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

/// One step of SHA-1, for a hash that is kept somewhere else in between.
pub fn sha1_block(state: &mut [u32; 5], block: &[u8; 64]) {
    sha1::compress(state, &[(*block).into()]);
}

/// One step of MD5 (RFC 1321).
pub fn md5_block(state: &mut [u32; 4], block: &[u8; 64]) {
    const TURNS: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
    let [mut a, mut b, mut c, mut d] = *state;
    for i in 0..64 {
        let (mixed, word) = match i / 16 {
            0 => (b & c | !b & d, i),
            1 => (d & b | !d & c, 5 * i + 1),
            2 => (b ^ c ^ d, 3 * i + 5),
            _ => (c ^ (b | !d), 7 * i),
        };
        let word = u32::from_le_bytes(*block[4 * (word % 16)..].first_chunk().unwrap());
        // Defined as the first 32 bits of the fraction of a sine.
        let constant = (((i + 1) as f64).sin().abs() * 4_294_967_296.0) as u32;
        let sum = a.wrapping_add(mixed).wrapping_add(word).wrapping_add(constant);
        (a, d, c, b) = (d, c, b, b.wrapping_add(sum.rotate_left(TURNS[i / 16][i % 4])));
    }
    for (s, v) in state.iter_mut().zip([a, b, c, d]) {
        *s = s.wrapping_add(v);
    }
}

/// HMAC-SHA1 over the concatenation of `parts`.
pub fn hmac_sha1(key: &[u8], parts: &[&[u8]]) -> [u8; 20] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..20].copy_from_slice(&sha1(&[key]));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5Cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha1::new();
    inner.update(ipad);
    for p in parts {
        inner.update(p);
    }
    let inner: [u8; 20] = inner.finalize().into();
    sha1(&[&opad, &inner])
}

/// Parse a hex string (spaces and an optional 0x prefix allowed).
pub fn parse_hex(s: &str) -> Result<Vec<u8>, String> {
    let s: String = s.trim().trim_start_matches("0x").chars().filter(|c| !c.is_whitespace()).collect();
    if !s.is_ascii() {
        return Err("not hex: contains non-ASCII characters".into());
    }
    if !s.len().is_multiple_of(2) {
        return Err(format!("odd number of hex digits ({})", s.len()));
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| format!("bad hex at {i}: {e}"))).collect()
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rc4_vectors() {
        // RFC 6229-style well known vector: key "Key", plaintext "Plaintext".
        let mut d = *b"Plaintext";
        rc4(b"Key", &mut d);
        assert_eq!(hex(&d), "BBF316E8D940AF0AD3");
        let mut d = *b"Attack at dawn";
        rc4(b"Secret", &mut d);
        assert_eq!(hex(&d), "45A01F645FC35B383552544B9BF5");
    }

    #[test]
    fn hmac_vectors() {
        // RFC 2202 test case 2.
        let mac = hmac_sha1(b"Jefe", &[b"what do ya want ", b"for nothing?"]);
        assert_eq!(hex(&mac), "EFFCDF6AE5EB2FA2D27416D5F184DF9C259A7C79");
        // RFC 2202 test case 1.
        let mac = hmac_sha1(&[0x0b; 20], &[b"Hi There"]);
        assert_eq!(hex(&mac), "B617318655057264E28BC0B6FB378C8EF146BE00");
    }

    #[test]
    fn hex_roundtrip() {
        assert_eq!(parse_hex("0x01 ab FF").unwrap(), vec![1, 0xab, 0xff]);
        assert!(parse_hex("abc").is_err());
        assert!(parse_hex("a\u{e9}0").is_err());
    }
}
