//! SHA-1 and MD5, whole or piece by piece. In between, a hash is in the
//! program's memory: how many bytes there were, the state, and the last
//! incomplete block, as the Xenia project lists it (`xboxkrnl_crypt.cc`).

use super::Table;
use crate::kernel::{Args, Kernel, Out};

const BLOCK: usize = 64;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Sha,
    Md5,
}

const START: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];

#[derive(Clone)]
struct Hash {
    kind: Kind,
    count: u32,
    state: [u32; 5],
    block: [u8; BLOCK],
}

impl Hash {
    fn new(kind: Kind) -> Self {
        Hash { kind, count: 0, state: START, block: [0; BLOCK] }
    }

    fn step(&mut self) {
        match self.kind {
            Kind::Sha => xe_crypto::sha1_block(&mut self.state, &self.block),
            Kind::Md5 => xe_crypto::md5_block(self.state.first_chunk_mut().unwrap(), &self.block),
        }
    }

    fn add(&mut self, data: &[u8]) {
        for &b in data {
            let i = self.count as usize % BLOCK;
            self.block[i] = b;
            self.count = self.count.wrapping_add(1);
            if i == BLOCK - 1 {
                self.step();
            }
        }
    }

    fn end(mut self) -> Vec<u8> {
        let bits = self.count as u64 * 8;
        self.add(&[0x80]);
        while self.count as usize % BLOCK != BLOCK - 8 {
            self.add(&[0]);
        }
        match self.kind {
            Kind::Sha => {
                self.add(&bits.to_be_bytes());
                self.state.iter().flat_map(|w| w.to_be_bytes()).collect()
            }
            Kind::Md5 => {
                self.add(&bits.to_le_bytes());
                self.state[..4].iter().flat_map(|w| w.to_le_bytes()).collect()
            }
        }
    }

    fn words(&self) -> u32 {
        if self.kind == Kind::Sha { 5 } else { 4 }
    }

    fn load(k: &mut Kernel, at: u32, kind: Kind) -> Self {
        let mut h = Hash::new(kind);
        h.count = k.r32(at);
        for i in 0..h.words() {
            h.state[i as usize] = k.r32(at + 4 + 4 * i);
        }
        k.read(at + 4 + 4 * h.words(), &mut h.block);
        h
    }

    fn save(&self, k: &mut Kernel, at: u32) {
        k.w32(at, self.count);
        k.words(at + 4, &self.state[..self.words() as usize]);
        k.write(at + 4 + 4 * self.words(), &self.block);
    }

    fn size(&self) -> u32 {
        4 + 4 * self.words() + BLOCK as u32
    }
}

pub(super) const TABLE: Table = &[
    (0x18F, "XeCryptShaInit", |k, a| {
        Hash::new(Kind::Sha).save(k, a[0]);
        Out::Nothing
    }),
    (0x190, "XeCryptShaUpdate", |k, a| update(k, a, Kind::Sha)),
    (0x191, "XeCryptShaFinal", |k, a| finish(k, a, Kind::Sha)),
    (0x192, "XeCryptSha", |k, a| whole(k, a, Kind::Sha)),
    (0x184, "XeCryptMd5Init", |k, a| {
        Hash::new(Kind::Md5).save(k, a[0]);
        Out::Nothing
    }),
    (0x185, "XeCryptMd5Update", |k, a| update(k, a, Kind::Md5)),
    (0x186, "XeCryptMd5Final", |k, a| finish(k, a, Kind::Md5)),
    (0x187, "XeCryptMd5", |k, a| whole(k, a, Kind::Md5)),
    // With a key there are two hashes in memory, an inner and an outer one.
    (0x17F, "XeCryptHmacShaInit", |k, a| keyed(k, a, Kind::Sha)),
    (0x180, "XeCryptHmacShaUpdate", |k, a| update(k, a, Kind::Sha)),
    (0x181, "XeCryptHmacShaFinal", |k, a| finish_keyed(k, a, Kind::Sha)),
    (0x17B, "XeCryptHmacMd5Init", |k, a| keyed(k, a, Kind::Md5)),
    (0x17C, "XeCryptHmacMd5Update", |k, a| update(k, a, Kind::Md5)),
    (0x17D, "XeCryptHmacMd5Final", |k, a| finish_keyed(k, a, Kind::Md5)),
    (0x17E, "XeCryptHmacMd5", |k, a| {
        // (key and size, three parts and their sizes, out, size)
        let [mut inner, mut outer] = pair(k, a[0], a[1], Kind::Md5);
        for i in (2..8).step_by(2).filter(|&i| a[i] != 0) {
            inner.add(&k.bytes(a[i], a[i + 1] as usize));
        }
        outer.add(&inner.end());
        let (at, size) = (k.stack_arg(8), k.stack_arg(9));
        let out = outer.end();
        k.write(at, &out[..out.len().min(size as usize)]);
        Out::Nothing
    }),
];

/// (hash, data, its size)
fn update(k: &mut Kernel, a: &Args, kind: Kind) -> Out {
    let mut h = Hash::load(k, a[0], kind);
    h.add(&k.bytes(a[1], a[2] as usize));
    h.save(k, a[0]);
    Out::Nothing
}

/// (hash, out, size)
fn finish(k: &mut Kernel, a: &Args, kind: Kind) -> Out {
    let out = Hash::load(k, a[0], kind).end();
    k.write(a[1], &out[..out.len().min(a[2] as usize)]);
    Out::Nothing
}

/// (three parts and their sizes, out, size)
fn whole(k: &mut Kernel, a: &Args, kind: Kind) -> Out {
    let mut h = Hash::new(kind);
    for i in (0..6).step_by(2).filter(|&i| a[i] != 0) {
        h.add(&k.bytes(a[i], a[i + 1] as usize));
    }
    let out = h.end();
    k.write(a[6], &out[..out.len().min(a[7] as usize)]);
    Out::Nothing
}

/// (hashes, key, its size)
fn keyed(k: &mut Kernel, a: &Args, kind: Kind) -> Out {
    let [inner, outer] = pair(k, a[1], a[2], kind);
    inner.save(k, a[0]);
    outer.save(k, a[0] + inner.size());
    Out::Nothing
}

/// The inner and the outer hash for a key.
fn pair(k: &mut Kernel, key: u32, size: u32, kind: Kind) -> [Hash; 2] {
    let mut key = k.bytes(key, size as usize);
    if key.len() > BLOCK {
        let mut h = Hash::new(kind);
        h.add(&key);
        key = h.end();
    }
    key.resize(BLOCK, 0);
    [0x36u8, 0x5C].map(|pad| {
        let mut h = Hash::new(kind);
        h.add(&key.iter().map(|b| b ^ pad).collect::<Vec<_>>());
        h
    })
}

/// (hashes, out, size)
fn finish_keyed(k: &mut Kernel, a: &Args, kind: Kind) -> Out {
    let inner = Hash::load(k, a[0], kind);
    let mut outer = Hash::load(k, a[0] + inner.size(), kind);
    outer.add(&inner.end());
    let out = outer.end();
    k.write(a[1], &out[..out.len().min(a[2] as usize)]);
    Out::Nothing
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(kind: Kind, parts: &[&[u8]]) -> String {
        let mut h = Hash::new(kind);
        parts.iter().for_each(|p| h.add(p));
        xe_crypto::hex(&h.end())
    }

    #[test]
    fn known_hashes() {
        // RFC 1321 and FIPS 180.
        assert_eq!(hash(Kind::Md5, &[]), "D41D8CD98F00B204E9800998ECF8427E");
        assert_eq!(hash(Kind::Md5, &[b"message ", b"digest"]), "F96B697D7CB7938D525A2F31AAF161D0");
        assert_eq!(hash(Kind::Sha, &[b"a", b"bc"]), "A9993E364706816ABA3E25717850C26C9CD0D89D");
        assert_eq!(hash(Kind::Sha, &[&[b'a'; 1000]]), xe_crypto::hex(&xe_crypto::sha1(&[&[b'a'; 1000]])));
    }
}
