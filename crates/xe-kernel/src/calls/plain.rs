//! Functions that only work on what they are given: SHA-2, RC4 in two steps,
//! and moving numbers and characters. Where the pieces of a hash or a cipher
//! are in a program's memory was observed on the real kernel.

use super::Table;
use crate::kernel::{Args, Kernel, Out};

/// The variants of SHA-2, by the bytes of their results. The first works on
/// words of 32 bits and the others on 64.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Sha256 = 32,
    Sha384 = 48,
    Sha512 = 64,
}

/// The first 64 bits behind the point of the cube roots of the first 80
/// primes (FIPS 180-4). SHA-256 has the first 32 of 64 of them.
#[rustfmt::skip]
const ROUNDS: [u64; 80] = [
    0x428A_2F98_D728_AE22, 0x7137_4491_23EF_65CD, 0xB5C0_FBCF_EC4D_3B2F, 0xE9B5_DBA5_8189_DBBC,
    0x3956_C25B_F348_B538, 0x59F1_11F1_B605_D019, 0x923F_82A4_AF19_4F9B, 0xAB1C_5ED5_DA6D_8118,
    0xD807_AA98_A303_0242, 0x1283_5B01_4570_6FBE, 0x2431_85BE_4EE4_B28C, 0x550C_7DC3_D5FF_B4E2,
    0x72BE_5D74_F27B_896F, 0x80DE_B1FE_3B16_96B1, 0x9BDC_06A7_25C7_1235, 0xC19B_F174_CF69_2694,
    0xE49B_69C1_9EF1_4AD2, 0xEFBE_4786_384F_25E3, 0x0FC1_9DC6_8B8C_D5B5, 0x240C_A1CC_77AC_9C65,
    0x2DE9_2C6F_592B_0275, 0x4A74_84AA_6EA6_E483, 0x5CB0_A9DC_BD41_FBD4, 0x76F9_88DA_8311_53B5,
    0x983E_5152_EE66_DFAB, 0xA831_C66D_2DB4_3210, 0xB003_27C8_98FB_213F, 0xBF59_7FC7_BEEF_0EE4,
    0xC6E0_0BF3_3DA8_8FC2, 0xD5A7_9147_930A_A725, 0x06CA_6351_E003_826F, 0x1429_2967_0A0E_6E70,
    0x27B7_0A85_46D2_2FFC, 0x2E1B_2138_5C26_C926, 0x4D2C_6DFC_5AC4_2AED, 0x5338_0D13_9D95_B3DF,
    0x650A_7354_8BAF_63DE, 0x766A_0ABB_3C77_B2A8, 0x81C2_C92E_47ED_AEE6, 0x9272_2C85_1482_353B,
    0xA2BF_E8A1_4CF1_0364, 0xA81A_664B_BC42_3001, 0xC24B_8B70_D0F8_9791, 0xC76C_51A3_0654_BE30,
    0xD192_E819_D6EF_5218, 0xD699_0624_5565_A910, 0xF40E_3585_5771_202A, 0x106A_A070_32BB_D1B8,
    0x19A4_C116_B8D2_D0C8, 0x1E37_6C08_5141_AB53, 0x2748_774C_DF8E_EB99, 0x34B0_BCB5_E19B_48A8,
    0x391C_0CB3_C5C9_5A63, 0x4ED8_AA4A_E341_8ACB, 0x5B9C_CA4F_7763_E373, 0x682E_6FF3_D6B2_B8A3,
    0x748F_82EE_5DEF_B2FC, 0x78A5_636F_4317_2F60, 0x84C8_7814_A1F0_AB72, 0x8CC7_0208_1A64_39EC,
    0x90BE_FFFA_2363_1E28, 0xA450_6CEB_DE82_BDE9, 0xBEF9_A3F7_B2C6_7915, 0xC671_78F2_E372_532B,
    0xCA27_3ECE_EA26_619C, 0xD186_B8C7_21C0_C207, 0xEADA_7DD6_CDE0_EB1E, 0xF57D_4F7F_EE6E_D178,
    0x06F0_67AA_7217_6FBA, 0x0A63_7DC5_A2C8_98A6, 0x113F_9804_BEF9_0DAE, 0x1B71_0B35_131C_471B,
    0x28DB_77F5_2304_7D84, 0x32CA_AB7B_40C7_2493, 0x3C9E_BE0A_15C9_BEBC, 0x431D_67C4_9C10_0D4C,
    0x4CC5_D4BE_CB3E_42B6, 0x597F_299C_FC65_7E2A, 0x5FCB_6FAB_3AD6_FAEC, 0x6C44_198C_4A47_5817,
];

/// What a hash starts with: the same of the square roots of the first eight
/// primes, or of the next eight for SHA-384.
#[rustfmt::skip]
const START: [u64; 8] = [
    0x6A09_E667_F3BC_C908, 0xBB67_AE85_84CA_A73B, 0x3C6E_F372_FE94_F82B, 0xA54F_F53A_5F1D_36F1,
    0x510E_527F_ADE6_82D1, 0x9B05_688C_2B3E_6C1F, 0x1F83_D9AB_FB41_BD6B, 0x5BE0_CD19_137E_2179,
];
#[rustfmt::skip]
const START_384: [u64; 8] = [
    0xCBBB_9D5D_C105_9ED8, 0x629A_292A_367C_D507, 0x9159_015A_3070_DD17, 0x152F_ECD8_F70E_5939,
    0x6733_2667_FFC0_0B31, 0x8EB4_4A87_6858_1511, 0xDB0C_2E0D_64F9_8FA7, 0x47B5_481D_BEFA_4FA4,
];

struct Hash {
    kind: Kind,
    count: u32,
    state: [u64; 8],
    block: [u8; 128],
}

impl Hash {
    fn new(kind: Kind) -> Self {
        let state = match kind {
            Kind::Sha256 => START.map(|v| v >> 32),
            Kind::Sha384 => START_384,
            Kind::Sha512 => START,
        };
        Hash { kind, count: 0, state, block: [0; 128] }
    }

    /// The size of a word.
    fn word(&self) -> usize {
        if self.kind == Kind::Sha256 { 4 } else { 8 }
    }

    fn step(&mut self) {
        let long = self.word() == 8;
        let cut = |v: u64| if long { v } else { v as u32 as u64 };
        let turn = |v: u64, n: u32| if long { v.rotate_right(n) } else { (v as u32).rotate_right(n) as u64 };
        let turns = |v: u64, n: [u32; 3]| turn(v, n[0]) ^ turn(v, n[1]) ^ turn(v, n[2]);
        // The last one of these is a shift.
        let mix = |v: u64, n: [u32; 3]| turn(v, n[0]) ^ turn(v, n[1]) ^ v >> n[2];
        let (rounds, big, small) = if long {
            (80, [[28, 34, 39], [14, 18, 41]], [[1, 8, 7], [19, 61, 6]])
        } else {
            (64, [[2, 13, 22], [6, 11, 25]], [[7, 18, 3], [17, 19, 10]])
        };
        let mut w = [0u64; 80];
        for (w, b) in w.iter_mut().zip(self.block.chunks(self.word()).take(16)) {
            *w = b.iter().fold(0, |v, &b| v << 8 | b as u64);
        }
        for i in 16..rounds {
            let (a, b) = (mix(w[i - 15], small[0]), mix(w[i - 2], small[1]));
            w[i] = cut(w[i - 16].wrapping_add(a).wrapping_add(w[i - 7]).wrapping_add(b));
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..rounds {
            let round = if long { ROUNDS[i] } else { ROUNDS[i] >> 32 };
            let choice = e & f ^ !e & g;
            let one = h.wrapping_add(turns(e, big[1])).wrapping_add(choice).wrapping_add(round).wrapping_add(w[i]);
            let two = turns(a, big[0]).wrapping_add(a & b ^ a & c ^ b & c);
            (h, g, f, e, d, c, b, a) = (g, f, e, cut(d.wrapping_add(one)), c, b, a, cut(one.wrapping_add(two)));
        }
        for (s, v) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *s = cut(s.wrapping_add(v));
        }
    }

    fn add(&mut self, data: &[u8]) {
        let size = 16 * self.word();
        for &b in data {
            let i = self.count as usize % size;
            self.block[i] = b;
            self.count = self.count.wrapping_add(1);
            if i == size - 1 {
                self.step();
            }
        }
    }

    fn end(mut self) -> Vec<u8> {
        let (size, word) = (16 * self.word(), self.word());
        let bits = self.count as u64 * 8;
        self.add(&[0x80]);
        while self.count as usize % size != size - 8 {
            self.add(&[0]);
        }
        // Longer blocks have room for more, and it is 0.
        self.add(&bits.to_be_bytes());
        let mut out: Vec<u8> = self.state.iter().flat_map(|v| v.to_be_bytes()[8 - word..].to_vec()).collect();
        out.truncate(self.kind as usize);
        out
    }

    /// In memory a hash is the count of bytes, the state and the block.
    fn load(k: &mut Kernel, at: u32, kind: Kind) -> Self {
        let mut h = Hash::new(kind);
        let word = h.word() as u32;
        h.count = k.r32(at);
        for (i, s) in (1..).zip(&mut h.state) {
            *s = if word == 8 { k.r64(at + 8 * i) } else { k.r32(at + 4 * i) as u64 };
        }
        k.read(at + 9 * word, &mut h.block[..16 * word as usize]);
        h
    }

    fn save(&self, k: &mut Kernel, at: u32) {
        let word = self.word() as u32;
        k.w32(at, self.count);
        for (i, &s) in (1..).zip(&self.state) {
            if word == 8 { k.w64(at + 8 * i, s) } else { k.w32(at + 4 * i, s as u32) }
        }
        k.write(at + 9 * word, &self.block[..16 * word as usize]);
    }
}

pub(super) const TABLE: Table = &[
    (0x310, "XeCryptSha256Init", |k, a| start(k, a, Kind::Sha256)),
    (0x311, "XeCryptSha256Update", |k, a| update(k, a, Kind::Sha256)),
    (0x312, "XeCryptSha256Final", |k, a| finish(k, a, Kind::Sha256)),
    (0x313, "XeCryptSha256", |k, a| whole(k, a, Kind::Sha256)),
    (0x31E, "XeCryptSha384", |k, a| whole(k, a, Kind::Sha384)),
    (0x325, "XeCryptSha512", |k, a| whole(k, a, Kind::Sha512)),
    (0x314, "XeCryptSha384Init", |k, a| start(k, a, Kind::Sha384)),
    (0x315, "XeCryptSha384Update", |k, a| update(k, a, Kind::Sha384)),
    (0x318, "XeCryptSha384Final", |k, a| finish(k, a, Kind::Sha384)),
    (0x31F, "XeCryptSha512Init", |k, a| start(k, a, Kind::Sha512)),
    (0x323, "XeCryptSha512Update", |k, a| update(k, a, Kind::Sha512)),
    (0x324, "XeCryptSha512Final", |k, a| finish(k, a, Kind::Sha512)),
    (0x18B, "XeCryptRc4Key", |k, a| rc4_key(k, a[0], a[1], a[2])),
    (0x18C, "XeCryptRc4Ecb", |k, a| rc4(k, a[0], a[1], a[2])),
    (0x160, "XeCryptBnDw_SwapLeBe", |k, a| {
        // (from, to, words): turn the bytes of each word around.
        let mut words = k.bytes(a[0], 4 * a[2] as usize);
        words.chunks_mut(4).for_each(|w| w.reverse());
        k.write(a[1], &words);
        Out::Nothing
    }),
    (0x171, "XeCryptBnQw_SwapLeBe", |k, a| {
        // (from, to, words of 8 bytes): turn the bytes of each half around,
        // which stays where it is (observed).
        let mut words = k.bytes(a[0], 8 * a[2] as usize);
        words.chunks_mut(4).for_each(|w| w.reverse());
        k.write(a[1], &words);
        Out::Nothing
    }),
    (0x16F, "XeCryptBnQw_SwapDwQw", |k, a| {
        // (from, to, words of 8 bytes): change the halves of each.
        let mut words = k.bytes(a[0], 8 * a[2] as usize);
        words.chunks_mut(8).for_each(|w| w.rotate_left(4));
        k.write(a[1], &words);
        Out::Nothing
    }),
    (0x16E, "XeCryptBnQw_Copy", |k, a| copy(k, a, 8)),
    (0x15F, "XeCryptBnDw_Copy", |k, a| copy(k, a, 4)),
    (0x172, "XeCryptBnQw_Zero", |k, a| {
        k.fill(a[0], 8 * a[1], 0);
        Out::Nothing
    }),
    (0x161, "XeCryptBnDw_Zero", |k, a| {
        k.fill(a[0], 4 * a[1], 0);
        Out::Nothing
    }),
    // Also those of Latin-1 (observed).
    (0x132, "RtlLowerChar", |_, a| char::from(a[0] as u8).to_lowercase().next().map_or(0, u32::from).into()),
    (0x14A, "RtlUpperChar", |_, a| (upper_char(a[0] as u8) as u32).into()),
    (0x27B, "RtlComputeCrc32", |k, a| {
        // (what the last call returned or 0, data, size)
        let data = k.bytes(a[1], a[2] as usize);
        crc(a[0], &data).into()
    }),
];

/// A letter of Latin-1 in upper case. The one whose other form is not in there
/// becomes a question mark (observed).
pub(super) fn upper_char(c: u8) -> u8 {
    const ALONE: u8 = 0xFF;
    match c {
        ALONE => b'?',
        0x61..=0x7A | 0xE0..=0xF6 | 0xF8..=0xFE => c - 0x20,
        _ => c,
    }
}

/// The common checksum with the polynomial 0x04C11DB7, lowest bits first.
fn crc(start: u32, data: &[u8]) -> u32 {
    const POLYNOMIAL: u32 = 0xEDB8_8320;
    let bit = |sum: u32, _| sum >> 1 ^ if sum & 1 != 0 { POLYNOMIAL } else { 0 };
    !data.iter().fold(!start, |sum, &b| (0..8).fold(sum ^ b as u32, bit))
}

/// (three parts and their sizes, out, size)
fn whole(k: &mut Kernel, a: &Args, kind: Kind) -> Out {
    let mut h = Hash::new(kind);
    for i in (0..6).step_by(2).filter(|&i| a[i] != 0) {
        h.add(&k.bytes(a[i], a[i + 1] as usize));
    }
    give(k, h, a[6], a[7])
}

/// (from, to, units of `size` bytes)
fn copy(k: &mut Kernel, a: &Args, size: usize) -> Out {
    let all = k.bytes(a[0], size * a[2] as usize);
    k.write(a[1], &all);
    Out::Nothing
}

/// (hash)
fn start(k: &mut Kernel, a: &Args, kind: Kind) -> Out {
    Hash::new(kind).save(k, a[0]);
    Out::Nothing
}

/// (hash, data, its size)
fn update(k: &mut Kernel, a: &Args, kind: Kind) -> Out {
    let mut h = Hash::load(k, a[0], kind);
    h.add(&k.bytes(a[1], a[2] as usize));
    h.save(k, a[0]);
    Out::Nothing
}

/// (hash, out, size)
fn finish(k: &mut Kernel, a: &Args, kind: Kind) -> Out {
    let h = Hash::load(k, a[0], kind);
    give(k, h, a[1], a[2])
}

fn give(k: &mut Kernel, h: Hash, at: u32, size: u32) -> Out {
    let out = h.end();
    k.write(at, &out[..out.len().min(size as usize)]);
    Out::Nothing
}

/// Prepare a cipher: its table and two positions.
fn rc4_key(k: &mut Kernel, cipher: u32, key: u32, size: u32) -> Out {
    let key = k.bytes(key, size as usize);
    if key.is_empty() {
        return Out::Stop("a key without a size".into());
    }
    let mut table: [u8; 256] = std::array::from_fn(|i| i as u8);
    let mut j = 0u8;
    for i in 0..256 {
        j = j.wrapping_add(table[i]).wrapping_add(key[i % key.len()]);
        table.swap(i, j as usize);
    }
    k.write(cipher, &table);
    k.write(cipher + 256, &[0; 2]);
    Out::Nothing
}

fn rc4(k: &mut Kernel, cipher: u32, data: u32, size: u32) -> Out {
    let mut table = [0; 256];
    let mut at = [0; 2];
    k.read(cipher, &mut table);
    k.read(cipher + 256, &mut at);
    let mut bytes = k.bytes(data, size as usize);
    for b in &mut bytes {
        at[0] = at[0].wrapping_add(1);
        let x = table[at[0] as usize];
        at[1] = at[1].wrapping_add(x);
        let y = table[at[1] as usize];
        table.swap(at[0] as usize, at[1] as usize);
        *b ^= table[x.wrapping_add(y) as usize];
    }
    k.write(data, &bytes);
    k.write(cipher, &table);
    k.write(cipher + 256, &at);
    Out::Nothing
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::Update;

    fn hash(kind: Kind, parts: &[&[u8]]) -> String {
        let mut h = Hash::new(kind);
        parts.iter().for_each(|p| h.add(p));
        xe_crypto::hex(&h.end())
    }

    #[test]
    fn known_hashes() {
        // From the examples for FIPS 180, with one block and with two.
        let two: &[u8] = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        assert_eq!(hash(Kind::Sha256, &[b"a", b"bc"]), "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD");
        assert_eq!(hash(Kind::Sha256, &[two]), "248D6A61D20638B8E5C026930C3E6039A33CE45964FF2167F6ECEDD419DB06C1");
        assert_eq!(
            hash(Kind::Sha384, &[b"abc"]),
            "CB00753F45A35E8BB5A03D699AC65007272C32AB0EDED1631A8B605A43FF5BED8086072BA1E7CC2358BAECA134C825A7"
        );
        assert_eq!(
            hash(Kind::Sha512, &[b"ab", b"c"]),
            "DDAF35A193617ABACC417349AE20413112E6FA4E89A97EA20A9EEEE64B55D39A2192992A274FC1A836BA3C23A3FEEBBD454D4423643CE80E2A9AC94FA54CA49F"
        );
    }

    #[test]
    fn a_hash_goes_on_from_what_is_in_memory() {
        let mut k = Kernel::new(Update::default(), 0).unwrap();
        let at = k.pool(0x100).unwrap();
        let all: Vec<u8> = (0..300).map(|i| i as u8).collect();
        for kind in [Kind::Sha256, Kind::Sha384, Kind::Sha512] {
            let mut h = Hash::new(kind);
            for part in all.chunks(131) {
                h.add(part);
                h.save(&mut k, at);
                h = Hash::load(&mut k, at, kind);
            }
            assert_eq!(xe_crypto::hex(&h.end()), hash(kind, &[&all]));
        }
        assert_eq!(k.fault, None);
    }

    #[test]
    fn a_cipher_goes_on_where_it_was() {
        let mut k = Kernel::new(Update::default(), 0).unwrap();
        let [cipher, data, key] = [0x102, 0x200, 0x10].map(|n| k.pool(n).unwrap());
        let mut all: Vec<u8> = (0..300).map(|i| i as u8).collect();
        k.write(data, &all);
        k.write(key, b"Secret");
        rc4_key(&mut k, cipher, key, 6);
        rc4(&mut k, cipher, data, 7);
        rc4(&mut k, cipher, data + 7, 293);
        xe_crypto::rc4(b"Secret", &mut all);
        assert_eq!(k.bytes(data, 300), all);
        assert_eq!(k.fault, None);
    }
}
