//! The keyvault: per-console secrets, encrypted with the CPU key.

use xe_crypto::{hmac_sha1, rc4};

pub struct Keyvault {
    /// Decrypted keyvault (the first 0x10 bytes are the HMAC nonce, kept as-is).
    pub data: Vec<u8>,
    /// Where the user's DVD key was found inside the decrypted keyvault.
    pub dvd_key_at: Option<usize>,
}

/// Decrypt a keyvault: RC4 over everything after the 16-byte nonce, keyed
/// with HMAC-SHA1(cpu_key, nonce).
pub fn decrypt(enc: &[u8], cpu_key: &[u8; 16]) -> Vec<u8> {
    let mut kv = enc.to_vec();
    let key = hmac_sha1(cpu_key, &[&kv[..0x10]]);
    rc4(&key[..16], &mut kv[0x10..]);
    kv
}

/// Inverse of [`decrypt`] (RC4 is symmetric); used to build test images.
pub fn encrypt(dec: &[u8], cpu_key: &[u8; 16]) -> Vec<u8> {
    decrypt(dec, cpu_key)
}

/// Where the keys that controllers authenticate with are kept: the pair all
/// devices share, then the pair for wired controllers.
pub const DEVICE_KEYS: [usize; 2] = [0x138, 0x148];
pub const WIRED_CONTROLLER_KEYS: [usize; 2] = [0x198, 0x1A8];

/// The key shared with the DVD drive.
pub const DVD_KEY: usize = 0x100;

impl Keyvault {
    pub fn open(enc: &[u8], cpu_key: &[u8; 16], dvd_key: Option<&[u8; 16]>) -> Self {
        let data = decrypt(enc, cpu_key);
        let dvd_key_at = dvd_key.and_then(|k| data.windows(16).position(|w| w == k));
        Keyvault { data, dvd_key_at }
    }

    /// The 16 byte key at a fixed offset.
    pub fn key(&self, at: usize) -> Option<[u8; 16]> {
        self.data.get(at..at + 16)?.try_into().ok()
    }

    /// What the console's DVD drive answers to an INQUIRY, which follows
    /// the "OSIG" tag and a version.
    pub fn drive_inquiry(&self) -> Option<[u8; 36]> {
        let at = self.data.windows(4).position(|w| w == b"OSIG")? + 8;
        self.data.get(at..at + 36)?.try_into().ok()
    }

    /// The console serial: the first run of 12 ASCII digits.
    pub fn serial(&self) -> Option<(usize, String)> {
        self.data.windows(12).enumerate().find_map(|(i, w)| {
            let before_ok = i == 0 || !self.data[i - 1].is_ascii_digit();
            (before_ok && w.iter().all(u8::is_ascii_digit)).then(|| (i, String::from_utf8_lossy(w).into_owned()))
        })
    }

    /// Fraction of bytes that are zero; a wrongly decrypted keyvault is
    /// uniformly random (~0.4% zeros), a right one has long zero runs.
    pub fn zero_fraction(&self) -> f64 {
        self.data[0x10..].iter().filter(|&&b| b == 0).count() as f64 / (self.data.len() - 0x10) as f64
    }
}
