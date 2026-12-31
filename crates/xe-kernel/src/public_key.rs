//! Microsoft's public key for content. Some programs ask the kernel for it and
//! then check signatures themselves.
//!
//! An update does not have the key, but fonts that were signed with it, and it
//! follows from those. A signature to the power of three and the message that
//! was signed only differ by a multiple of the key, so the key is the largest
//! number that all such differences can be divided by.

use crate::calls::rot_sum_sha;
use crate::fonts::INSTALLED_PATCH;
use crate::update::Update;
use crate::xex::word;

/// Little-endian words, without zeros at the end.
type Number = Vec<u32>;

const SIZE: usize = 0x100;
const WORDS: usize = SIZE / 4;
const SIGNED: usize = 4 + SIZE;

/// The key as programs have it: its size in groups of 8 bytes, the exponent,
/// and the groups from the last to the first.
pub fn find(update: &Update) -> Option<Vec<u8>> {
    // The patches of fonts can be changed, and no longer be as they were signed.
    let fonts = update.files.iter().chain(&update.flash).filter(|(name, _)| !name.ends_with(INSTALLED_PATCH));
    common(fonts.map(|(_, font)| font))
}

/// The key that all of the fonts were signed with, of which there have to be
/// two. Files that are no fonts are left out.
pub(crate) fn common<'a>(fonts: impl Iterator<Item = &'a Vec<u8>>) -> Option<Vec<u8>> {
    let mut key = fonts.filter_map(|font| multiple(font)).reduce(common_divisor)?;
    // What they have in common by chance is small.
    for n in (3..0x1_0000).step_by(2) {
        while key.len() > WORDS && divide(&key, n).1 == 0 {
            key = divide(&key, n).0;
        }
    }
    if key.len() != WORDS || key[WORDS - 1] >> 31 == 0 {
        return None;
    }
    let mut out = [SIZE as u32 / 8, 3, 0, 0].map(u32::to_be_bytes).as_flattened().to_vec();
    out.extend(key.chunks(2).flat_map(|w| [w[1].to_be_bytes(), w[0].to_be_bytes()]).flatten());
    Some(out)
}

/// A multiple of the key, from a font with a signature. Behind the signature is
/// the size of what is signed, which begins with that size. The signature is
/// that of `XeCryptBnQwBeSigCreate`, all as observed.
fn multiple(font: &[u8]) -> Option<Number> {
    const SALT: &[u8] = b"XBOX360XTT";
    let signature = font.strip_prefix(b"xttf")?.get(..SIZE)?;
    let size = word(font, SIGNED).ok()? as usize;
    let hash = rot_sum_sha(&[font.get(SIGNED..)?.get(..size)?, &[]]);
    let hash = xe_crypto::sha1(&[&[0; 8], &hash, SALT]);
    let mut message = [&[0; 0xE0][..], &[1], SALT].concat();
    xe_crypto::rc4(&hash, &mut message);
    message[0] &= 0x7F;
    message.extend(hash);
    message.push(0xBC);

    let signature: Number =
        signature.as_chunks::<8>().0.iter().flat_map(|&b| [u64::from_be_bytes(b) as u32, (u64::from_be_bytes(b) >> 32) as u32]).collect();
    let cube = multiply(&multiply(&signature, &signature), &signature);
    // The signature is of the message times 2^4096, which spares consoles two
    // divisions.
    let message = message.as_chunks::<4>().0.iter().rev().map(|&b| u32::from_be_bytes(b));
    let message = trim([0; 2 * WORDS].into_iter().chain(message).collect());
    let multiple = if less(&cube, &message) { subtract(message, &cube) } else { subtract(cube, &message) };
    (!multiple.is_empty()).then_some(multiple)
}

fn trim(mut n: Number) -> Number {
    n.truncate(n.iter().rposition(|&w| w != 0).map_or(0, |i| i + 1));
    n
}

fn less(a: &Number, b: &Number) -> bool {
    a.len().cmp(&b.len()).then_with(|| a.iter().rev().cmp(b.iter().rev())).is_lt()
}

fn multiply(a: &Number, b: &Number) -> Number {
    let mut out = vec![0; a.len() + b.len()];
    for (i, &x) in a.iter().enumerate() {
        let mut carry = 0;
        for (o, &y) in out[i..].iter_mut().zip(b.iter().chain([&0])) {
            let n = x as u64 * y as u64 + *o as u64 + carry;
            (*o, carry) = (n as u32, n >> 32);
        }
    }
    trim(out)
}

/// `b` must not be larger.
fn subtract(mut a: Number, b: &Number) -> Number {
    let mut borrow = false;
    for (x, y) in a.iter_mut().zip(b.iter().chain(std::iter::repeat(&0))) {
        (*x, borrow) = x.borrowing_sub(*y, borrow);
    }
    trim(a)
}

/// The result and what is left.
fn divide(a: &Number, by: u32) -> (Number, u32) {
    let mut out = a.clone();
    let mut left = 0;
    for w in out.iter_mut().rev() {
        let n = left << 32 | *w as u64;
        (*w, left) = ((n / by as u64) as u32, n % by as u64);
    }
    (trim(out), left as u32)
}

/// Without its factors of two, as a key has none. Neither may be 0.
fn common_divisor(a: Number, b: Number) -> Number {
    let (mut a, mut b) = (odd(a), odd(b));
    while a != b {
        if less(&a, &b) {
            std::mem::swap(&mut a, &mut b);
        }
        a = odd(subtract(a, &b));
    }
    a
}

fn odd(mut n: Number) -> Number {
    n.drain(..n.iter().take_while(|&&w| w == 0).count());
    let by = n[0].trailing_zeros();
    if by > 0 {
        for i in 0..n.len() {
            n[i] = n[i] >> by | n.get(i + 1).unwrap_or(&0) << (32 - by);
        }
    }
    trim(n)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 2^2048 less this is a prime number, which will do for a key here: it is
    /// easy to calculate with.
    const LESS: u32 = 1_942_289;

    fn key() -> Number {
        [vec![0u32.wrapping_sub(LESS)], vec![u32::MAX; WORDS - 1]].concat()
    }

    fn rest(mut n: Number) -> Number {
        while n.len() > WORDS {
            let mut high = multiply(&n.split_off(WORDS), &vec![LESS]);
            high.resize(high.len().max(WORDS) + 1, 0);
            let mut carry = false;
            for (h, l) in high.iter_mut().zip(n.iter().chain(std::iter::repeat(&0))) {
                (*h, carry) = h.carrying_add(*l, carry);
            }
            n = trim(high);
        }
        if less(&n, &key()) { n } else { subtract(n, &key()) }
    }

    /// The font with a signature that fits.
    pub(crate) fn sign(font: &mut [u8]) {
        // What is signed, by way of a signature of 0.
        font[4..SIGNED].fill(0);
        let message = rest(multiple(font).unwrap());
        // To the power of (2 * key - 1) / 3, the inverse of that of three.
        let power = divide(&subtract(multiply(&key(), &vec![2]), &vec![1]), 3).0;
        let mut signature = vec![1];
        for bit in (0..WORDS * 32).rev() {
            signature = rest(multiply(&signature, &signature));
            if power[bit / 32] >> (bit % 32) & 1 != 0 {
                signature = rest(multiply(&signature, &message));
            }
        }
        signature.resize(WORDS, 0);
        let bytes = signature.chunks(2).flat_map(|w| [w[1].to_be_bytes(), w[0].to_be_bytes()]).flatten();
        font[4..SIGNED].iter_mut().zip(bytes).for_each(|(to, b)| *to = b);
    }

    fn font(filling: u8) -> Vec<u8> {
        let mut font = [&b"xttf"[..], &[0; SIZE], &0x24u32.to_be_bytes(), &[filling; 0x40]].concat();
        sign(&mut font);
        font
    }

    #[test]
    fn a_key_follows_from_what_was_signed_with_it() {
        let mut update = Update::default();
        assert_eq!(find(&update), None);
        for i in 0..3 {
            update.files.insert(i.to_string(), font(i));
        }
        update.files.insert("text".into(), b"no font".to_vec());
        update.files.insert("cut".into(), font(1)[..0x110].to_vec());
        let found = find(&update).unwrap();
        assert_eq!(found[..0x10], [0, 0, 0, 0x20, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(found[0x10..0x18], (0u64.wrapping_sub(LESS as u64)).to_be_bytes());
        assert_eq!(found[0x18..], [0xFF; 0xF8]);
    }

    #[test]
    fn a_font_that_was_changed_gives_no_wrong_key() {
        let mut changed = font(1);
        changed[0x120] ^= 1;
        let update = Update { files: [("a".into(), font(0)), ("b".into(), changed)].into(), ..Update::default() };
        assert_eq!(find(&update), None);
    }
}
