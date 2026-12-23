//! How a console and its DVD drive recognise each other.
//!
//! They share the DVD key, which the console keeps in its keyvault. At boot
//! the console makes up a session key and a challenge, and sends both
//! encrypted with that key in a mode page. The drive answers in the same
//! page with sixteen zero bytes and the challenge, encrypted with the
//! session key. AES-128 in CBC mode throughout, always from the vector the
//! console sent.
//!
//! Older consoles (page 0x3B) use the DVD key as it is. Newer ones (page
//! 0x28) spread it with the vector first, and sign what they send; the
//! emulated drive does not check that signature, a tradeoff that only
//! matters to a drive with something to protect.
//!
//! Worked out from the hypervisor's side of the exchange.

use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};

type Key = [u8; 16];
type Block = [u8; 16];

pub const PLAIN: u8 = 0x3B;
pub const SPREAD: u8 = 0x28;

pub fn encrypt(key: &Key, mut iv: Block, data: &mut [u8]) {
    let aes = Aes128::new(key.into());
    for block in data.as_chunks_mut().0 {
        iv = (u128::from_ne_bytes(iv) ^ u128::from_ne_bytes(*block)).to_ne_bytes();
        aes.encrypt_block((&mut iv).into());
        *block = iv;
    }
}

pub fn decrypt(key: &Key, mut iv: Block, data: &mut [u8]) {
    let aes = Aes128::new(key.into());
    for block in data.as_chunks_mut::<16>().0 {
        let sent = *block;
        aes.decrypt_block(block.into());
        *block = (u128::from_ne_bytes(iv) ^ u128::from_ne_bytes(*block)).to_ne_bytes();
        iv = sent;
    }
}

/// A new key from every bit of `data`: a register that starts as one takes
/// in a bit at a time, and its encryption is the next key.
pub fn spread(key: &Key, data: &Block) -> Key {
    let (data, mut key, mut register) = (u128::from_be_bytes(*data), *key, 1u128);
    for bit in (0..128).rev() {
        register = register << 1 | (data >> bit & 1);
        let mut block = register.to_be_bytes();
        Aes128::new((&key).into()).encrypt_block((&mut block).into());
        key = block;
    }
    key
}

/// Read what the console sent in page `code` (without the two bytes that
/// begin the page). Returns the session key and the drive's answer.
pub fn answer(dvd_key: &Key, code: u8, page: &[u8]) -> Option<(Key, [u8; 32])> {
    let mut secrets: [u8; 32] = page.get(..32)?.try_into().ok()?;
    let iv: Block = page.get(32..48)?.try_into().ok()?;
    let key = if code == SPREAD { spread(dvd_key, &iv) } else { *dvd_key };
    decrypt(&key, iv, &mut secrets);
    let session = secrets[..16].try_into().unwrap();
    secrets[..16].fill(0);
    encrypt(&session, iv, &mut secrets);
    Some((session, secrets))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chaining_matches_the_published_vectors() {
        // NIST SP 800-38A, F.2.1.
        let key = 0x2b7e151628aed2a6abf7158809cf4f3c_u128.to_be_bytes();
        let iv = 0x000102030405060708090a0b0c0d0e0f_u128.to_be_bytes();
        let plain = [0x6bc1bee22e409f96e93d7e117393172a_u128, 0xae2d8a571e03ac9c9eb76fac45af8e51].map(u128::to_be_bytes).concat();
        let mut data = plain.clone();
        encrypt(&key, iv, &mut data);
        let want = [0x7649abac8119b246cee98e9b12e9197d_u128, 0x5086cb9b507219ee95db113a917678b2].map(u128::to_be_bytes).concat();
        assert_eq!(data, want);
        decrypt(&key, iv, &mut data);
        assert_eq!(data, plain);
    }
}
