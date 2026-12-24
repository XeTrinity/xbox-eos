//! Xbox Security Method 3: how a controller proves itself to the console.
//!
//! The device side only. Console and controller share four keys, which the
//! console keeps in its keyvault, so the emulated controller is given the
//! ones from the user's own keyvault. The cipher tables are taken from the
//! running kernel for the same reason: this file holds neither.
//!
//! Every packet is a five byte header with the payload's length last, the
//! payload, and the exclusive or of the payload.

use des::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use des::{Des, TdesEde2};
use xe_crypto::sha1;

use crate::dma::Dma;

type Block = [u8; 8];

/// Keyvault keys by their use.
#[derive(Clone)]
pub struct Keys {
    /// Encrypts and signs the first challenge, the same on every console.
    pub shared: [[u8; 16]; 2],
    /// Wired controllers' pair, bound to this console.
    pub wired: [[u8; 16]; 2],
}

impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Keys(..)")
    }
}

/// The substitution box, then the text that is signed.
const BOX: usize = 256;
const TABLES: usize = BOX + 128;
const TABLES_START: [u8; 4] = [0xB0, 0x3D, 0x9B, 0x70];
const TABLES_SHA1: &str = "C7A0AACDF3A5EFC0B6B7E5528C2412F612309085";
/// The kernel image is at the bottom of memory.
const SEARCH: usize = 4 << 20;

#[derive(Debug, Clone, Default)]
pub struct Security {
    pub keys: Option<Keys>,
    tables: Vec<u8>,
    console: Block,
    /// What the controller made up in the first round.
    random: [u8; 16],
    /// Session keys to encrypt and sign answers with.
    session: [[u8; 16]; 2],
    /// Signs the second challenge.
    digest: [u8; 16],
    /// Counts signatures in the second round.
    counter: u64,
    pub answer: Vec<u8>,
}

/// Serial number, two unknown bytes, category; vendor and product; unknown
/// fields as a wired controller sends them. The category (2) is what makes
/// the console use its wired controller keys.
const IDENTITY: [u8; 23] = *b"EMULATEDPAD0\0\x80\x02\x5E\x04\x8E\x02\x03\0\x01\x01";

fn packet(payload: &[u8], magic: u8) -> Vec<u8> {
    let mut p = vec![0x49, magic, 0, 0, payload.len() as u8];
    p.extend(payload);
    p.push(payload.iter().fold(0, |a, b| a ^ b));
    p
}

fn crypt(key: &[u8; 16], data: &[u8], encrypt: bool) -> Vec<u8> {
    let cipher = TdesEde2::new(&(*key).into());
    let mut last = [0u8; 8];
    let mut out = Vec::with_capacity(data.len());
    for b in data.as_chunks::<8>().0 {
        let mut x = if encrypt { xor(*b, last) } else { *b }.into();
        if encrypt {
            cipher.encrypt_block(&mut x)
        } else {
            cipher.decrypt_block(&mut x)
        }
        let x: Block = x.into();
        out.extend(if encrypt { x } else { xor(x, last) });
        last = if encrypt { x } else { *b };
    }
    out
}

fn mac(key: &[u8; 16], counter: Option<&mut u64>, data: &[u8]) -> Block {
    let first: Block = key[..8].try_into().unwrap();
    let cipher = Des::new(&first.into());
    let encrypt = |b: Block| -> Block {
        let mut x = b.into();
        cipher.encrypt_block(&mut x);
        x.into()
    };
    let mut state = [0u8; 8];
    if let Some(c) = counter {
        *c = c.wrapping_add(1);
        state = encrypt(c.to_be_bytes());
    }
    for b in data.as_chunks::<8>().0 {
        state = encrypt(xor(state, *b));
    }
    state[0] ^= 0x80;
    crypt(key, &state, true).try_into().unwrap()
}

fn xor(a: Block, b: Block) -> Block {
    std::array::from_fn(|i| a[i] ^ b[i])
}

/// The kernel's own block cipher, "Parve".
fn parve(key: &Block, sbox: &[u8], input: Block) -> Block {
    let mut b = input;
    for round in (1..=8u8).rev() {
        let mut carry = b[0];
        for j in 0..8 {
            let x = key[j].wrapping_add(carry).wrapping_add(round);
            let next = if j == 7 { b[0] } else { b[j + 1] };
            carry = sbox[x as usize].wrapping_add(next).rotate_left(1);
            if j < 7 {
                b[j + 1] = carry;
            }
        }
        b[0] = carry;
    }
    b
}

/// A keyed sum of `text`, modulo 2^31 - 1.
fn chain_and_sum(cd: Block, ab: Block, text: &[u8]) -> Block {
    const M: u64 = 0x7FFF_FFFF;
    let half = |b: Block, i: usize| u32::from_be_bytes(b[4 * i..][..4].try_into().unwrap()) as u64 % M;
    let (a, b, c, d) = (half(ab, 0), half(ab, 1), half(cd, 0), half(cd, 1));
    let (mut x, mut sum) = (0u64, 0u64);
    for t in text.as_chunks::<8>().0 {
        let v = u64::from_be_bytes(*t);
        x = ((x + (v >> 32) * 0xE79_A9C1) % M * a + b) % M;
        sum += x;
        x = ((v & 0xFFFF_FFFF) + x) * c % M;
        x = (x + d) % M;
        sum += x;
    }
    ((x + b) % M << 32 | (sum + d) % M).to_be_bytes()
}

impl Security {
    pub fn identity() -> Vec<u8> {
        packet(&IDENTITY, 0x4B)
    }

    /// Look the cipher tables up in the kernel, once.
    pub fn find_tables(&mut self, ram: &mut dyn Dma) {
        if self.tables.is_empty() {
            let search = ram.get(0..SEARCH).unwrap_or(&[]);
            self.tables = search
                .windows(TABLES)
                .step_by(4)
                .find(|w| w[..4] == TABLES_START && xe_crypto::hex(&sha1(&[w])) == TABLES_SHA1)
                .map_or(Vec::new(), <[u8]>::to_vec);
        }
    }

    /// Proof of which device answers which console.
    fn response(&self, key: &Block) -> Block {
        let (sbox, text) = self.tables.split_at(BOX);
        let mut start = [0; 8];
        start[..4].copy_from_slice(&IDENTITY[..4]);
        start[4..].copy_from_slice(&self.console[..4]);
        // Vendor, product and the unknown fields, in another order.
        let i = &IDENTITY;
        let device = [i[15], i[16], i[17], i[18], i[19], i[22], i[20], i[21]];
        let cd = parve(key, sbox, start);
        let mut ab = parve(key, sbox, device);
        for t in text.as_chunks::<8>().0 {
            ab = parve(key, sbox, xor(ab, *t));
        }
        xor(chain_and_sum(cd, ab, text), ab)
    }

    fn payload(p: &[u8], len: usize) -> Option<&[u8]> {
        let body = p.get(5..5 + len)?;
        (p[4] as usize == len && p.get(5 + len) == Some(&body.iter().fold(0, |a, b| a ^ b))).then_some(body)
    }

    /// The first challenge. None if it does not check out.
    pub fn challenge(&mut self, p: &[u8]) -> Option<()> {
        let body = Security::payload(p, 28)?;
        let keys = self.keys.as_ref().filter(|_| !self.tables.is_empty())?;
        let (secret, tag) = body.split_at(24);
        if mac(&keys.shared[1], None, secret)[4..] != *tag {
            return None;
        }
        let open = crypt(&keys.shared[0], secret, false);
        let theirs: [u8; 16] = open[..16].try_into().unwrap();
        self.console = open[16..].try_into().unwrap();
        let mut swapped = theirs;
        swapped.rotate_left(8);
        self.session = [crypt(&keys.wired[0], &theirs, true), crypt(&keys.wired[1], &swapped, true)].map(|k| k.try_into().unwrap());
        // Reproducible runs matter more here than unpredictable numbers.
        self.random = sha1(&[&theirs, b"controller"])[..16].try_into().unwrap();
        let both = [self.random, theirs].concat();
        self.digest = sha1(&[&both])[..16].try_into().unwrap();
        self.counter = u64::from_be_bytes([&self.random[12..], &theirs[12..]].concat().try_into().unwrap());
        let mut out = crypt(&self.session[0], &both, true);
        let tag = mac(&self.session[1], None, &out);
        out.extend(self.response(&tag));
        self.answer = packet(&out, 0x4C);
        Some(())
    }

    /// The second challenge.
    pub fn verify(&mut self, p: &[u8]) -> Option<()> {
        let (secret, tag) = Security::payload(p, 16)?.split_at(8);
        if self.tables.is_empty() || mac(&self.digest, Some(&mut self.counter), secret) != *tag {
            return None;
        }
        let key: Block = crypt(&self.random, secret, false).try_into().unwrap();
        let mut out = crypt(&self.session[0], &self.response(&key), true);
        out.extend(mac(&self.session[1], Some(&mut self.counter), &out));
        self.answer = packet(&out, 0x4C);
        Some(())
    }
}

xe_state::state!(Security { console, random, session, digest, counter, answer } skip { keys, tables });

#[cfg(test)]
mod tests {
    use super::*;

    /// Made-up keys and tables, with answers from an independent
    /// implementation that real consoles accept.
    #[test]
    fn both_challenges_are_answered() {
        let run = |from: u8| std::array::from_fn(|i| from + i as u8);
        let keys = Keys { shared: [run(0x10), run(0x20)], wired: [run(0x30), run(0x40)] };
        let tables = (0..256).map(|i| (i * 167 + 13) as u8).chain((0..128).map(|i| (i * 73 + 5) as u8)).collect();
        let mut s = Security { keys: Some(keys), tables, ..Default::default() };
        let hex = |h| xe_crypto::parse_hex(h).unwrap();
        let mut first = hex("094000001C11D11CD6EF66637669C833DFF07ACD5080402F83E7B9ADF5DA763C1620");
        assert_eq!(s.challenge(&first), Some(()));
        assert_eq!(
            xe_crypto::hex(&s.answer),
            "494C000028123222FFD0D35FBDA3CF67628C502FA3052AB92212F670EB907819081EDE15EB7D6C4C4BA5181FB429"
        );
        assert_eq!(s.verify(&hex("09410000103EF0BEC0565504C1146C4AFF2D8BC9C115")), Some(()));
        assert_eq!(xe_crypto::hex(&s.answer), "494C000010972E4C1D6A85E8AC020C3B08F1A927C6C7");
        // A wrong signature, with the checksum still right.
        first[29] ^= 1;
        first[33] ^= 1;
        assert_eq!(s.challenge(&first), None);
    }
}
