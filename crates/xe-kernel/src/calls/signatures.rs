//! Large numbers, and RSA with keys that programs bring along or have made.
//!
//! The Xenia project describes the calls (`xboxkrnl_crypt.cc`). Numbers are
//! groups of 64 bits, the lowest group first.

use super::Table;
use super::crypt::random;
use crate::kernel::{Kernel, Out};

/// Bytes of a hash, and where the text that names the kind of hash begins.
const HASH: usize = 20;
/// Sizes a signature can have.
const SIZES: std::ops::Range<usize> = 39..513;
/// More groups than any key has.
const MOST: u32 = 64;
/// Bytes of a signature that programs check themselves, and of the text in it
/// that tells what is signed.
const BLOCK: usize = 256;
const PURPOSE: usize = 10;

/// What comes behind the hash, from its end on: the text for SHA-1 of PKCS #1
/// with and without parameters, or nothing.
const TEXTS: [&[u8]; 3] = [
    &[0x14, 4, 0, 5, 0x1A, 2, 3, 0xE, 0x2B, 5, 6, 9, 0x30, 0x21, 0x30, 0],
    &[0x14, 4, 0x1A, 2, 3, 0xE, 0x2B, 5, 6, 7, 0x30, 0x1F, 0x30, 0],
    &[0],
];

pub(super) const TABLE: Table = &[
    (0x170, "XeCryptBnQw_SwapDwQwLeBe", |k, a| {
        // (from, to, groups)
        let mut data = k.bytes(a[0], a[2] as usize * 8);
        data.as_chunks_mut::<8>().0.iter_mut().for_each(|group| group.reverse());
        k.write(a[1], &data);
        Out::Nothing
    }),
    (0x16D, "XeCryptBnQwNeRsaPubCrypt", |k, a| {
        // (number, out, key: {groups, exponent, u64, modulus})
        let (count, exponent) = (k.r32(a[2]), k.r32(a[2] + 4));
        if !(1..=MOST).contains(&count) {
            return false.into();
        }
        let (number, modulus) = (groups(k, a[0], count), groups(k, a[2] + 0x10, count));
        let Some(modulus) = Modulus::new(&modulus).filter(|m| less(&number, m.groups)) else { return false.into() };
        put(k, a[1], &modulus.power(&number, &[exponent as u64]));
        true.into()
    }),
    // The order of what is in a private key was observed.
    (0x16C, "XeCryptBnQwNeRsaPrvCrypt", |k, a| {
        // (number, out, key: a public one, then see `Private`)
        let count = k.r32(a[2]);
        if !(2..=MOST).contains(&count) || count % 2 != 0 {
            return Out::Stop(format!("a key of {count} groups"));
        }
        let number = groups(k, a[0], count);
        let Some(result) = Private::load(k, a[2], count).apply(&number) else {
            return Out::Stop("this is no private key".into());
        };
        put(k, a[1], &result);
        true.into()
    }),
    (0x16B, "XeCryptBnQwNeRsaKeyGen", |k, a| {
        // (bits, exponent, out: public key, out: private key). It makes no
        // other sizes (observed).
        const LEAST: u32 = 0x200;
        if a[0] < LEAST || a[0] % 128 != 0 {
            return false.into();
        }
        if a[0] > 64 * MOST {
            return Out::Stop("this key is too long".into());
        }
        if a[1] % 2 == 0 {
            return Out::Stop("there is no key with an even exponent".into());
        }
        let count = a[0] / 64;
        let (key, modulus) = Private::new(a[1], count as usize, &mut || u64::from_be_bytes(random(k)));
        for at in [a[2], a[3]] {
            k.words(at, &[count, a[1], 0, 0]);
            put(k, at + 0x10, &modulus);
        }
        let parts = [&key.primes[0], &key.primes[1], &key.exponents[0], &key.exponents[1], &key.inverse];
        put(k, a[3] + 0x10 + 8 * count, &parts.map(Vec::as_slice).concat());
        true.into()
    }),
    (0x167, "XeCryptBnQwNeModExp", |k, a| {
        // (out, number, exponent, modulus, groups)
        let [number, exponent, modulus] = [1, 2, 3].map(|i| groups(k, a[i], a[4].min(MOST)));
        let Some(modulus) = Modulus::new(&modulus) else { return Out::Stop("this modulus is even".into()) };
        put(k, a[0], &modulus.power(&number, &exponent));
        true.into()
    }),
    (0x169, "XeCryptBnQwNeModInv", |_, a| Out::Value(inverse(a.long[0]))),
    (0x16A, "XeCryptBnQwNeModMul", |k, a| {
        // (two numbers, out, what the last one gives for the modulus' first
        // group, modulus, groups)
        let [x, y, modulus] = [0, 1, 4].map(|i| groups(k, a[i], a[5].min(MOST)));
        put(k, a[2], &montgomery(&x, &y, a.long[3], &modulus));
        Out::Nothing
    }),
    (0x326, "XeCryptBnQwNeCompare", |k, a| {
        // (two numbers, groups)
        let [x, y] = [0, 1].map(|i| groups(k, a[i], a[2]));
        Out::Value(x.iter().rev().cmp(y.iter().rev()) as i64 as u64)
    }),
    (0x165, "XeCryptBnQwBeSigFormat", |k, a| {
        // (out, hash, ten bytes that tell what is signed). The Xenia project
        // describes what is in it.
        let block = block(&k.bytes(a[1], HASH), &k.bytes(a[2], PURPOSE));
        let number: Vec<u64> = block.as_chunks().0.iter().rev().map(|g| u64::from_be_bytes(*g)).collect();
        put(k, a[0], &number);
        Out::Nothing
    }),
    (0x162, "XeCryptBnDwLePkcs1Format", |k, a| {
        // (hash, kind of text, out, size)
        let hash = k.bytes(a[0], HASH);
        if let Some(block) = padded(&hash, a[1] as usize, a[3] as usize) {
            k.write(a[2], &block);
        }
        Out::Nothing
    }),
    (0x163, "XeCryptBnDwLePkcs1Verify", |k, a| {
        // (hash, what was signed, its size)
        if !SIZES.contains(&(a[2] as usize)) {
            return false.into();
        }
        let (hash, block) = (k.bytes(a[0], HASH), k.bytes(a[1], a[2] as usize));
        (0..TEXTS.len()).any(|text| padded(&hash, text, block.len()).as_ref() == Some(&block)).into()
    }),
];

fn groups(k: &mut Kernel, at: u32, count: u32) -> Vec<u64> {
    (0..count).map(|i| k.r64(at + 8 * i)).collect()
}

fn put(k: &mut Kernel, at: u32, number: &[u64]) {
    let bytes: Vec<u8> = number.iter().flat_map(|g| g.to_be_bytes()).collect();
    k.write(at, &bytes);
}

/// What a program can compare a signature's number with: 1, ten bytes that
/// tell what is signed, and a hash of those and of the hash, all but that hash
/// encrypted with it.
fn block(hash: &[u8], purpose: &[u8]) -> [u8; BLOCK] {
    const ONE: usize = 0xE0;
    const END: u8 = 0xBC;
    let mut block = [0; BLOCK];
    let (head, tail) = block.split_at_mut(BLOCK - HASH - 1);
    head[ONE] = 1;
    head[ONE + 1..].copy_from_slice(purpose);
    tail[..HASH].copy_from_slice(&xe_crypto::sha1(&[&[0; 8], hash, purpose]));
    tail[HASH] = END;
    xe_crypto::rc4(&tail[..HASH], head);
    // Below every modulus, whose highest bit is 1.
    head[0] &= 0x7F;
    block
}

/// A private key: the public one, the two primes, for each of them the exponent
/// that undoes the public one, and the second prime's inverse for the first.
struct Private {
    primes: [Vec<u64>; 2],
    exponents: [Vec<u64>; 2],
    inverse: Vec<u64>,
}

impl Private {
    fn load(k: &mut Kernel, key: u32, count: u32) -> Self {
        let mut next = key + 0x10 + 8 * count;
        let [p, q, dp, dq, inverse] = std::array::from_fn(|_| {
            let part = groups(k, next, count / 2);
            next += 8 * (count / 2);
            part
        });
        Private { primes: [p, q], exponents: [dp, dq], inverse }
    }

    /// `number` to the power that undoes the public one. None if the primes
    /// cannot be any.
    fn apply(&self, number: &[u64]) -> Option<Vec<u64>> {
        let [p, q] = [Modulus::new(&self.primes[0])?, Modulus::new(&self.primes[1])?];
        let [x, y] = [p.power(number, &self.exponents[0]), q.power(number, &self.exponents[1])];
        // The number that is x for one prime and y for the other.
        let mut apart = p.rest(&y);
        negate(&mut apart, p.groups);
        add(&mut apart, &x, p.groups);
        let mut result = multiply(&p.times(&apart, &self.inverse), &self.primes[1]);
        let mut over = false;
        for (i, r) in result.iter_mut().enumerate() {
            (*r, over) = r.carrying_add(y.get(i).copied().unwrap_or(0), over);
        }
        Some(result)
    }

    /// A new key for numbers of `count` groups, and its modulus. The exponent
    /// has to be odd.
    fn new(exponent: u32, count: usize, random: &mut impl FnMut() -> u64) -> (Self, Vec<u64>) {
        let (p, dp) = prime(count / 2, exponent, random);
        let (q, dq) = loop {
            let other = prime(count / 2, exponent, random);
            if other.0 != p {
                break other;
            }
        };
        let for_p = Modulus::new(&p).expect("primes are odd");
        // Fermat: to the power of p - 2 is the inverse.
        let mut power = p.clone();
        power[0] -= 2;
        let inverse = for_p.power(&q, &power);
        let modulus = multiply(&p, &q);
        (Private { primes: [p, q], exponents: [dp, dq], inverse }, modulus)
    }
}

/// The exponent that undoes another for numbers modulo a prime: d with
/// `d * exponent = 1` modulo `prime - 1`. None if there is none.
fn undoing(exponent: u32, prime: &[u64]) -> Option<Vec<u64>> {
    let mut less = prime.to_vec();
    less[0] -= 1;
    // d is `((prime - 1) * n + 1) / exponent` for the n that leaves no rest.
    // Euclid finds it: a is always `-(prime - 1) * x` modulo the exponent.
    let (mut a, mut b) = (exponent as i64, exponent as i64 - remainder(&less, exponent) as i64);
    let (mut x, mut y) = (0, 1);
    while b != 0 {
        (a, b, x, y) = (b, a % b, y, x - a / b * y);
    }
    if a != 1 {
        return None;
    }
    let mut product = multiply(&less, &[x.rem_euclid(exponent as i64) as u64]);
    // It is even, so nothing goes over.
    product[0] += 1;
    let mut left = 0;
    for group in product.iter_mut().rev() {
        let part = (left as u128) << 64 | *group as u128;
        *group = (part / exponent as u128) as u64;
        left = (part % exponent as u128) as u64;
    }
    product.truncate(prime.len());
    Some(product)
}

/// A prime with its two highest bits set, so that two of them make a number of
/// twice the length, and what undoes the exponent for it.
fn prime(count: usize, exponent: u32, random: &mut impl FnMut() -> u64) -> (Vec<u64>, Vec<u64>) {
    const SMALL: std::ops::Range<u32> = 3..2000;
    loop {
        let mut n: Vec<u64> = (0..count).map(|_| random()).collect();
        n[0] |= 1;
        n[count - 1] |= 3 << 62;
        if SMALL.step_by(2).all(|p| remainder(&n, p) != 0)
            && let Some(back) = undoing(exponent, &n)
            && is_prime(&n)
        {
            return (n, back);
        }
    }
}

/// The test of Miller and Rabin. For numbers by chance of this length, a few
/// bases are more than enough.
fn is_prime(n: &[u64]) -> bool {
    const BASES: [u64; 8] = [2, 3, 5, 7, 11, 13, 17, 19];
    let Some(modulus) = Modulus::new(n) else { return false };
    let one = modulus.rest(&[1]);
    let mut last = n.to_vec();
    last[0] -= 1;
    let twos = 64 * last.iter().take_while(|&&g| g == 0).count() as u32 + last.iter().find(|&&g| g != 0).map_or(0, |g| g.trailing_zeros());
    let mut odd = last.clone();
    for _ in 0..twos {
        let mut above = 0;
        for g in odd.iter_mut().rev() {
            (*g, above) = (*g >> 1 | above << 63, *g & 1);
        }
    }
    BASES.iter().all(|&base| {
        let mut x = modulus.power(&[base], &odd);
        if x == one || x == last {
            return true;
        }
        (1..twos).any(|_| {
            x = modulus.times(&x, &x);
            x == last
        })
    })
}

fn remainder(number: &[u64], by: u32) -> u32 {
    number.iter().rev().fold(0, |left, &g| (left << 64 | g as u128) % by as u128) as u32
}

fn multiply(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut product = vec![0; a.len() + b.len()];
    for (i, &b) in b.iter().enumerate() {
        let mut over = 0;
        for (j, &a) in a.iter().enumerate() {
            let sum = a as u128 * b as u128 + product[i + j] as u128 + over as u128;
            (product[i + j], over) = (sum as u64, (sum >> 64) as u64);
        }
        product[i + a.len()] = over;
    }
    product
}

/// A hash as it is signed, last byte first: the hash, its text, ones, 1 and 0.
fn padded(hash: &[u8], text: usize, size: usize) -> Option<Vec<u8>> {
    let text = TEXTS.get(text).filter(|_| SIZES.contains(&size))?;
    let mut block = vec![0xFF; size];
    hash.iter().rev().chain(*text).zip(&mut block).for_each(|(from, to)| *to = *from);
    block[size - 2..].copy_from_slice(&[1, 0]);
    Some(block)
}

/// An odd number that others are taken modulo of, with what makes products
/// fast (P. L. Montgomery, "Modular multiplication without trial division").
struct Modulus<'a> {
    groups: &'a [u64],
    inverse: u64,
    /// 2 to the power of its bits, and of twice as many.
    one: Vec<u64>,
    square: Vec<u64>,
}

impl<'a> Modulus<'a> {
    /// None if the number is even.
    fn new(groups: &'a [u64]) -> Option<Self> {
        let first = groups.first().filter(|&g| g & 1 != 0)?;
        let mut m = Modulus { groups, inverse: inverse(*first), one: Vec::new(), square: Vec::new() };
        m.one = m.rest(&[1]);
        m.double(true);
        m.square = m.one.clone();
        m.double(false);
        Some(m)
    }

    /// Double one of the two as often as the modulus has bits.
    fn double(&mut self, one: bool) {
        let number = if one { &mut self.one } else { &mut self.square };
        for _ in 0..self.groups.len() * 64 {
            let twice = number.clone();
            add(number, &twice, self.groups);
        }
    }

    /// `number` modulo this.
    fn rest(&self, number: &[u64]) -> Vec<u64> {
        let mut rest = vec![0; self.groups.len()];
        let mut one = rest.clone();
        one[0] = 1;
        for group in number.iter().rev() {
            for bit in (0..u64::BITS).rev() {
                let twice = rest.clone();
                add(&mut rest, &twice, self.groups);
                if group >> bit & 1 != 0 {
                    add(&mut rest, &one, self.groups);
                }
            }
        }
        rest
    }

    /// The product of two numbers below this.
    fn times(&self, a: &[u64], b: &[u64]) -> Vec<u64> {
        self.reduced(&self.reduced(a, b), &self.square)
    }

    fn power(&self, number: &[u64], exponent: &[u64]) -> Vec<u64> {
        let number = self.reduced(&self.rest(number), &self.square);
        let mut result = self.one.clone();
        for group in exponent.iter().rev() {
            for bit in (0..u64::BITS).rev() {
                result = self.reduced(&result, &result);
                if group >> bit & 1 != 0 {
                    result = self.reduced(&result, &number);
                }
            }
        }
        let mut one = vec![0; self.groups.len()];
        one[0] = 1;
        self.reduced(&result, &one)
    }

    /// The product divided by `one`.
    fn reduced(&self, a: &[u64], b: &[u64]) -> Vec<u64> {
        let mut product = montgomery(a, b, self.inverse, self.groups);
        if product == self.groups {
            product.fill(0);
        }
        product
    }
}

/// The product of two numbers divided by 2 to the power of their bits, modulo
/// `modulus`. `inverse` is that of its first group. The kernel gives the
/// modulus itself where the result is 0 (from the Xenia project), and this
/// does so too.
fn montgomery(a: &[u64], b: &[u64], inverse: u64, modulus: &[u64]) -> Vec<u64> {
    /// Add `number` times `by`, and drop the lowest group.
    fn step(sum: &mut [u64], number: &[u64], by: u64) {
        let mut over = 0;
        for i in 0..sum.len() {
            let part = number[i] as u128 * by as u128 + sum[i] as u128 + over;
            if i != 0 {
                sum[i - 1] = part as u64;
            }
            over = part >> 64;
        }
        if let Some(last) = sum.last_mut() {
            *last = over as u64;
        }
    }
    let mut product = vec![0u64; modulus.len()];
    let mut taken = product.clone();
    for &b in b {
        // So that the lowest groups of both are the same.
        let by = product[0].wrapping_sub(taken[0]).wrapping_add(a[0].wrapping_mul(b)).wrapping_mul(inverse);
        step(&mut product, a, b);
        step(&mut taken, modulus, by);
    }
    let enough = less(&taken, &product);
    subtract(&mut product, &taken);
    if !enough {
        let mut over = false;
        for (p, m) in product.iter_mut().zip(modulus) {
            (*p, over) = p.carrying_add(*m, over);
        }
    }
    product
}

/// The number that makes 1 with an odd one, modulo 2^64. Each step doubles how
/// many bits are right. What comes out for an even one was observed.
fn inverse(n: u64) -> u64 {
    let start = n.wrapping_mul(3) ^ 2;
    (0..4).fold(start, |x, _| x.wrapping_mul(2u64.wrapping_sub(n.wrapping_mul(x))))
}

fn negate(a: &mut [u64], modulus: &[u64]) {
    if a.iter().any(|&g| g != 0) {
        let was = a.to_vec();
        a.copy_from_slice(modulus);
        subtract(a, &was);
    }
}

fn subtract(a: &mut [u64], b: &[u64]) {
    let mut under = false;
    for (a, b) in a.iter_mut().zip(b) {
        (*a, under) = a.borrowing_sub(*b, under);
    }
}

/// Both numbers have to be below the modulus.
fn add(a: &mut [u64], b: &[u64], modulus: &[u64]) {
    let mut over = false;
    for (a, b) in a.iter_mut().zip(b) {
        (*a, over) = a.carrying_add(*b, over);
    }
    if over || !less(a, modulus) {
        subtract(a, modulus);
    }
}

fn less(a: &[u64], b: &[u64]) -> bool {
    a.iter().rev().lt(b.iter().rev())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powers_are_right_across_groups() {
        let modulus = Modulus::new(&[13, 1]).unwrap();
        // 3^5 mod 2^64+13: small enough to be itself.
        assert_eq!(modulus.power(&[3, 0], &[5]), [243, 0]);
        // (2^64)^2 mod (2^64+13) = 13^2.
        assert_eq!(modulus.power(&[0, 1], &[2]), [169, 0]);
        // Numbers that are not below it.
        assert_eq!(modulus.power(&[15, 1], &[3]), [8, 0]);
        assert_eq!(modulus.power(&[13, 1], &[2]), [0, 0]);
        assert_eq!(modulus.times(&[0, 1], &[2, 0]), [u64::MAX - 12, 0]);
        assert!(Modulus::new(&[0]).is_none());
    }

    #[test]
    fn a_new_key_undoes_what_it_did() {
        // SplitMix64, by Sebastiano Vigna.
        let mut seed = 5u64;
        let mut random = || {
            seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let z = (seed ^ seed >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            let z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ z >> 31
        };
        for (exponent, count) in [(3, 8), (0x1_0001, 10), (1, 8), (u32::MAX - 4, 16)] {
            let (key, modulus) = Private::new(exponent, count, &mut random);
            assert!(modulus.len() == count && modulus[count - 1] >> 63 == 1, "it has all its bits");
            let mut number: Vec<u64> = (0..count).map(|_| random()).collect();
            number[count - 1] >>= 1;
            let public = Modulus::new(&modulus).unwrap();
            let hidden = public.power(&number, &[exponent as u64]);
            assert_eq!(key.apply(&hidden).as_ref(), Some(&number));
            assert_eq!(hidden == number, exponent == 1);
        }
    }

    #[test]
    fn primes_are_told_from_others() {
        // 2^127 - 1, and 2^67 - 1, which is 193707721 * 761838257287.
        assert!(is_prime(&[u64::MAX, u64::MAX >> 1]));
        assert!(!is_prime(&[u64::MAX, 7]));
    }

    #[test]
    fn a_signed_hash_has_its_size_and_ends() {
        let hash: Vec<u8> = (0..20).collect();
        for (text, length) in [(0, 16), (1, 14), (2, 1)] {
            let block = padded(&hash, text, 256).unwrap();
            assert_eq!(block[..20], (0..20).rev().collect::<Vec<u8>>());
            assert_eq!(block[20 + length - 1..][..2], [0, 0xFF]);
            assert_eq!(block[253..], [0xFF, 1, 0]);
        }
        assert_eq!(padded(&hash, 0, 38), None);
        assert_eq!(padded(&hash, 3, 256), None);
    }
}
