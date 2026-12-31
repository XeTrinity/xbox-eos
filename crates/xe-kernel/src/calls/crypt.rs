//! Hashes, ciphers and the console's keys.
//!
//! This console has no key vault: it was never made in a factory. Where a
//! program asks for something out of it, the answer is that of a blank one,
//! and a call that needs a secret stops the machine.

use aes::cipher::{Array, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use aes::{Aes128, Aes192, Aes256};
use des::{Des, TdesEde3};

use super::Table;
use crate::kernel::{Kernel, Out, status};
use crate::public_key;

/// Keys by their number, with the size of each.
mod key {
    pub const SERIAL_NUMBER: u32 = 0x14;
    pub const SERIAL_NUMBER_SIZE: u32 = 12;
    /// Secrets of 16 bytes: this console's own ones, and one that all have.
    pub const CONSOLE_OBFUSCATION: u32 = 0x17;
    pub const OBFUSCATION: u32 = 0x18;
    pub const ROAMING_OBFUSCATION: u32 = 0x19;
    /// Microsoft's public key for content. Blank if it cannot be found.
    pub const CONTENT: u32 = 0x39;
    pub const CONTENT_SIZE: u32 = 0x110;
}

/// A secret of the blank vault.
fn secret(id: u32) -> Option<[u8; 16]> {
    matches!(id, key::CONSOLE_OBFUSCATION | key::OBFUSCATION | key::ROAMING_OBFUSCATION).then_some([0; 16])
}

pub(super) const TABLE: Table = &[
    (0x18A, "XeCryptRandom", |k, a| {
        // The machine's random numbers repeat from run to run.
        let bytes: Vec<u8> = (0..a[1].div_ceil(8)).flat_map(|_| random(k)).take(a[1] as usize).collect();
        k.write(a[0], &bytes);
        Out::Nothing
    }),
    (0x182, "XeCryptHmacSha", |k, a| {
        let key = k.bytes(a[0], a[1] as usize);
        let parts = parts(k, &[(a[2], a[3]), (a[4], a[5]), (a[6], a[7])]);
        let (out, size) = (k.stack_arg(8), k.stack_arg(9));
        k.write(out, &xe_crypto::hmac_sha1(&key, &[&parts])[..(size as usize).min(20)]);
        Out::Nothing
    }),
    (0x18D, "XeCryptRc4", |k, a| {
        let key = k.bytes(a[0], a[1] as usize);
        let mut data = k.bytes(a[2], a[3] as usize);
        xe_crypto::rc4(&key, &mut data);
        k.write(a[2], &data);
        Out::Nothing
    }),
    // What a program prepares for a cipher is only ever given back to these
    // functions, so it is just the key.
    (0x159, "XeCryptAesKey", |k, a| keep_key(k, a[0], a[1], 16)),
    (0x175, "XeCryptDesKey", |k, a| keep_key(k, a[0], a[1], 8)),
    (0x178, "XeCryptDes3Key", |k, a| keep_key(k, a[0], a[1], 24)),
    (0x15A, "XeCryptAesEcb", |k, a| {
        let cipher = Aes128::new(&key_at(k, a[0]).into());
        blocks::<_, 16>(k, &cipher, a[1], 16, a[2], None, a[3] != 0)
    }),
    (0x176, "XeCryptDesEcb", |k, a| {
        let cipher = Des::new(&key_at(k, a[0]).into());
        blocks::<_, 8>(k, &cipher, a[1], 8, a[2], None, a[3] != 0)
    }),
    // (key, data, size, out, the block before the first, whether to encrypt)
    (0x15B, "XeCryptAesCbc", |k, a| {
        let cipher = Aes128::new(&key_at(k, a[0]).into());
        blocks::<_, 16>(k, &cipher, a[1], a[2], a[3], Some(a[4]), a[5] != 0)
    }),
    (0x177, "XeCryptDesCbc", |k, a| {
        let cipher = Des::new(&key_at(k, a[0]).into());
        blocks::<_, 8>(k, &cipher, a[1], a[2], a[3], Some(a[4]), a[5] != 0)
    }),
    (0x17A, "XeCryptDes3Cbc", |k, a| {
        let cipher = TdesEde3::new(&key_at(k, a[0]).into());
        blocks::<_, 8>(k, &cipher, a[1], a[2], a[3], Some(a[4]), a[5] != 0)
    }),
    (0x179, "XeCryptDes3Ecb", |k, a| {
        let cipher = TdesEde3::new(&key_at(k, a[0]).into());
        blocks::<_, 8>(k, &cipher, a[1], 8, a[2], None, a[3] != 0)
    }),
    // These three only take whole blocks and leave the rest (observed).
    (0x35F, "XeCryptAesCtr", |k, a| {
        // (key, data, size, out, a number that goes up with every block)
        let cipher = Aes128::new(&key_at(k, a[0]).into());
        let mut data = k.bytes(a[1], a[2] as usize & !15);
        let mut count = u128::from_be_bytes(key_at(k, a[4]));
        for block in data.as_chunks_mut::<16>().0 {
            let mut mask = Array::from(count.to_be_bytes());
            cipher.encrypt_block(&mut mask);
            block.iter_mut().zip(mask).for_each(|(b, m)| *b ^= m);
            count = count.wrapping_add(1);
        }
        k.write(a[3], &data);
        k.write(a[4], &count.to_be_bytes());
        Out::Nothing
    }),
    (0x360, "XeCryptAesCbcMac", |k, a| {
        // (key, data, size, out): the last block that XeCryptAesCbc would make.
        let cipher = Aes128::new(&key_at(k, a[0]).into());
        let mut sum = Array::from([0; 16]);
        for block in k.bytes(a[1], a[2] as usize).as_chunks::<16>().0 {
            sum.iter_mut().zip(block).for_each(|(s, b)| *s ^= b);
            cipher.encrypt_block(&mut sum);
        }
        k.write(a[3], &sum);
        Out::Nothing
    }),
    (0x361, "XeCryptAesDmMac", |k, a| {
        // (key, data, size, out): a hash by the way of Davies and Meyer, with
        // each block as the key for what there is until then. It starts with
        // the key (observed).
        let mut sum = key_at::<16>(k, a[0]);
        for block in k.bytes(a[1], a[2] as usize).as_chunks::<16>().0 {
            let mut next = Array::from(sum);
            Aes128::new(&(*block).into()).encrypt_block(&mut next);
            sum.iter_mut().zip(next).for_each(|(s, n)| *s ^= n);
        }
        k.write(a[3], &sum);
        Out::Nothing
    }),
    // The same with keys of 16, 24 or 32 bytes.
    (0x397, "XeCryptAesCreateKeySchedule", |k, a| {
        if !matches!(a[1], 16 | 24 | 32) {
            return status::INVALID_PARAMETER.into();
        }
        let key = k.bytes(a[0], a[1] as usize);
        k.write(a[2], &key);
        k.w32(a[2] + KEY_SIZE, a[1]);
        status::SUCCESS.into()
    }),
    // (what the last one prepared, data, out)
    (0x398, "XeCryptAesEncryptOne", |k, a| scheduled(k, a[0], a[1], 16, a[2], None, true)),
    (0x399, "XeCryptAesDecryptOne", |k, a| scheduled(k, a[0], a[1], 16, a[2], None, false)),
    // (the same, data, size, out, the block before the first)
    (0x39A, "XeCryptAesCbcEncrypt", |k, a| scheduled(k, a[0], a[1], a[2], a[3], Some(a[4]), true)),
    (0x39B, "XeCryptAesCbcDecrypt", |k, a| scheduled(k, a[0], a[1], a[2], a[3], Some(a[4]), false)),
    (0x183, "XeCryptHmacShaVerify", |k, a| {
        // (key and size, three parts and their sizes, hash, size)
        let key = k.bytes(a[0], a[1] as usize);
        let parts = parts(k, &[(a[2], a[3]), (a[4], a[5]), (a[6], a[7])]);
        let (at, size) = (k.stack_arg(8), k.stack_arg(9));
        let expected = k.bytes(at, (size as usize).min(20));
        xe_crypto::hmac_sha1(&key, &[&parts]).starts_with(&expected).into()
    }),
    // Signatures are not looked at, as on consoles that run everything: the
    // public keys for them are Microsoft's, and not here.
    (0x166, "XeCryptBnQwBeSigVerify", |_, _| true.into()),
    (0x258, "XeKeysVerifyRSASignature", |_, _| true.into()),
    (0x256, "XeKeysConsolePrivateKeySign", |k, a| {
        // (hash, out: who signed, and the signature). This console has no key
        // to sign with, so it says so where a signature belongs. Real
        // consoles will not accept that.
        k.write(a[1], &unsigned());
        status::SUCCESS.into()
    }),
    (0x257, "XeKeysConsoleSignatureVerification", |k, a| {
        // (hash, what the last one makes, out: whether this console did)
        let own = k.bytes(a[1] + 2, 5) == CONSOLE_ID;
        k.w32_opt(a[2], own as u32);
        true.into()
    }),
    (0x2B2, "XeKeysGetMediaID", |k, a| {
        // Of the disc in the drive.
        let id = k.disc().ok().and_then(|d| d.volume.as_mut()?.media_id().ok()?);
        k.write(a[0], &id.unwrap_or_default());
        status::SUCCESS.into()
    }),
    (0x246, "XeKeysGetConsoleID", |k, a| {
        // (out: the number, out: the same as text)
        if a[0] != 0 {
            k.write(a[0], &CONSOLE_ID);
        }
        if a[1] != 0 {
            k.write(a[1], CONSOLE_ID_TEXT);
        }
        status::SUCCESS.into()
    }),
    (0x363, "XeKeysGetTruncatedSecondaryConsoleId", |k, a| {
        // 8 bytes. A blank console has none (observed).
        k.w64(a[0], 0);
        status::SUCCESS.into()
    }),
    (0x247, "XeKeysGetConsoleType", |k, a| {
        k.w32(a[0], RETAIL as u32);
        status::SUCCESS.into()
    }),
    (0x174, "XeCryptDesParity", |k, a| {
        // Each byte gets an odd number of ones, by its lowest bit.
        let key: Vec<u8> = k.bytes(a[0], a[1] as usize).into_iter().map(|b| b & 0xFE | !(b >> 1).count_ones() as u8 & 1).collect();
        k.write(a[2], &key);
        Out::Nothing
    }),
    (0x18E, "XeCryptRotSumSha", |k, a| {
        // (two parts and their sizes, out, size)
        let parts = [k.bytes(a[0], a[1] as usize), k.bytes(a[2], a[3] as usize)];
        let hash = rot_sum_sha(&[&parts[0], &parts[1]]);
        k.write(a[4], &hash[..(a[5] as usize).min(20)]);
        Out::Nothing
    }),
    (0x249, "XeKeysHmacSha", |k, a| {
        // (key, three parts and their sizes, out, size)
        let parts = parts(k, &[(a[1], a[2]), (a[3], a[4]), (a[5], a[6])]);
        let size = k.stack_arg(8);
        match secret(a[0]) {
            Some(key) => {
                k.write(a[7], &xe_crypto::hmac_sha1(&key, &[&parts])[..(size as usize).min(20)]);
                status::SUCCESS.into()
            }
            None => Out::Stop(format!("key {:#x} is not known", a[0])),
        }
    }),
    (0x24B, "XeKeysAesCbc", |k, a| {
        // (key, data, size, out, the block before the first, whether to
        // encrypt). Which keys it takes and what it says were observed.
        const NO_SUCH_KEY: u32 = 0xC800_0001;
        const NOT_FOR_THIS: u32 = 0xC800_0002;
        const WRONG_SIZE: u32 = 0xC800_0004;
        let key = match a[0] {
            key::CONSOLE_OBFUSCATION | key::ROAMING_OBFUSCATION => secret(a[0]).unwrap(),
            0 => return WRONG_SIZE.into(),
            1..=0x1C | 0x33..=0x38 => return NOT_FOR_THIS.into(),
            // Other keys of this kind.
            0x1D..=0x32 | 0x47 => return Out::Stop(format!("key {:#x} is not known", a[0])),
            _ => return NO_SUCH_KEY.into(),
        };
        if a[2] % 16 != 0 {
            return WRONG_SIZE.into();
        }
        blocks::<_, 16>(k, &Aes128::new(&key.into()), a[1], a[2], a[3], Some(a[4]), a[5] != 0);
        status::SUCCESS.into()
    }),
    (0x254, "XeKeysObfuscate", |k, a| {
        // (for any console, data, size, out, size of it)
        let key = secret(if a[0] != 0 { key::ROAMING_OBFUSCATION } else { key::OBFUSCATION }).unwrap();
        let plain = [&random(k)[..], &k.bytes(a[1], a[2] as usize)].concat();
        let out = obfuscate(&key, plain);
        k.write(a[3], &out);
        k.w32(a[4], out.len() as u32);
        status::SUCCESS.into()
    }),
    (0x255, "XeKeysUnObfuscate", |k, a| {
        // (for any console, data, size, out, size of it)
        let key = secret(if a[0] != 0 { key::ROAMING_OBFUSCATION } else { key::OBFUSCATION }).unwrap();
        let data = k.bytes(a[1], a[2] as usize);
        let plain = uncover(&key, data);
        if let Some(plain) = &plain {
            k.write(a[3], plain);
            k.w32(a[4], plain.len() as u32);
        }
        plain.is_some().into()
    }),
    (0x24E, "XeKeysObscureKey", |k, a| {
        // (key, out): one that only this console makes from it. Which way does
        // not matter, as the result is another on every console.
        let own = Aes128::new(&secret(key::CONSOLE_OBFUSCATION).unwrap().into());
        blocks::<_, 16>(k, &own, a[0], 16, a[1], None, true);
        status::SUCCESS.into()
    }),
    // The same as XeCryptAesCbc and XeCryptHmacSha with a key from the call
    // above.
    (0x251, "XeKeysAesCbcUsingKey", |k, a| {
        let key = obscured(k, a[0]);
        blocks::<_, 16>(k, &Aes128::new(&key.into()), a[1], a[2], a[3], Some(a[4]), a[5] != 0);
        status::SUCCESS.into()
    }),
    (0x24F, "XeKeysHmacShaUsingKey", |k, a| {
        // (key, three times data and its size, out, its size)
        let key = obscured(k, a[0]);
        let parts = [1, 3, 5].map(|i| k.bytes(a[i], a[i + 1] as usize));
        let hash = xe_crypto::hmac_sha1(&key, &parts.each_ref().map(Vec::as_slice));
        let size = hash.len().min(k.stack_arg(8) as usize);
        k.write(a[7], &hash[..size]);
        status::SUCCESS.into()
    }),
    // Keys that programs keep in the vault themselves. They last until the
    // console is turned off.
    (0x28D, "XeKeysExSetKey", |k, a| {
        let value = k.bytes(a[1], a[2] as usize);
        k.devices.keys.insert(a[0], value);
        status::SUCCESS.into()
    }),
    (0x28E, "XeKeysExGetKey", |k, a| {
        let value = k.devices.keys.get(&a[0]).cloned().unwrap_or_default();
        k.write(a[1], &value);
        k.w32_opt(a[2], value.len() as u32);
        if value.is_empty() { status::NOT_FOUND } else { status::SUCCESS }.into()
    }),
    // A console with its keys in fuses cannot do this either (observed).
    (0x28C, "XeKeysExSaveKeyVault", |_, _| status::DISK_FULL.into()),
    (0x29C, "XeKeysSetProtectedFlag", |k, a| {
        k.devices.flags.insert(a[0], a[1]);
        status::SUCCESS.into()
    }),
    (0x29B, "XeKeysGetProtectedFlag", |k, a| k.devices.flags.get(&a[0]).copied().unwrap_or(0).into()),
    // Signs that somebody has changed the console. Nothing looks for any.
    (0x296, "XeKeysSecurityGetDetected", |_, _| 0.into()),
    (0x298, "XeKeysSecurityGetActivated", |_, _| 0.into()),
    (0x295, "XeKeysSecuritySetDetected", |_, _| status::SUCCESS.into()),
    (0x297, "XeKeysSecuritySetActivated", |_, _| status::SUCCESS.into()),
    (0x2D1, "XeKeysSecuritySetStat", |_, _| status::SUCCESS.into()),
    (0x23F, "XeKeysGetStatus", |k, a| {
        k.w32(a[0], 0);
        Out::Nothing
    }),
    (0x241, "XeKeysGetKeyProperties", |_, a| match a[0] {
        key::SERIAL_NUMBER => key::SERIAL_NUMBER_SIZE.into(),
        key::CONTENT => key::CONTENT_SIZE.into(),
        n => Out::Stop(format!("the size of key {n:#x} is not known")),
    }),
    (0x244, "XeKeysGetKey", |k, a| match a[0] {
        key::SERIAL_NUMBER => {
            k.write(a[1], b"000000000000");
            k.w32_opt(a[2], key::SERIAL_NUMBER_SIZE);
            status::SUCCESS.into()
        }
        key::CONTENT => {
            let key = public_key::find(&k.update).unwrap_or_else(|| vec![0; key::CONTENT_SIZE as usize]);
            k.write(a[1], &key);
            k.w32_opt(a[2], key::CONTENT_SIZE);
            status::SUCCESS.into()
        }
        n => Out::Stop(format!("key {n:#x} is not known")),
    }),
];

/// This console's number. The last 4 bits are the last digit of the sum of the
/// others' decimal digits (observed). With 0 it would seem to be the owner of
/// avatars that have none.
const CONSOLE_ID: [u8; 5] = [0, 0, 0, 0x16, 0x89];
const CONSOLE_ID_TEXT: &[u8] = b"000000003609";
/// The kind of console, as opposed to those for developers.
const RETAIL: u8 = 2;

/// What stands where a signature would.
const NOTE: &[u8] = b"xbox-eos made this. No console and nobody at Microsoft signed it.";

/// A console's certificate and signature, as the Xenia project lays them out
/// (`XE_CONSOLE_SIGNATURE`), without a key or a signature in them.
fn unsigned() -> [u8; 0x228] {
    const CERTIFICATE: usize = 0x1A8;
    const KIND: usize = 0x18;
    const SIGNATURES: [usize; 2] = [0xA8, CERTIFICATE];
    let mut s = [0; 0x228];
    s[..2].copy_from_slice(&(CERTIFICATE as u16).to_be_bytes());
    s[2..7].copy_from_slice(&CONSOLE_ID);
    s[KIND + 3] = RETAIL;
    for at in SIGNATURES {
        s[at..at + NOTE.len()].copy_from_slice(NOTE);
    }
    s
}

fn keep_key(k: &mut Kernel, to: u32, key: u32, size: usize) -> Out {
    let key = k.bytes(key, size);
    k.write(to, &key);
    Out::Nothing
}

/// Where a key of one of several sizes has its size.
const KEY_SIZE: u32 = 0x20;

fn scheduled(k: &mut Kernel, key: u32, from: u32, size: u32, to: u32, before: Option<u32>, encrypt: bool) -> Out {
    match k.r32(key + KEY_SIZE) {
        16 => {
            let cipher = Aes128::new(&key_at(k, key).into());
            blocks::<_, 16>(k, &cipher, from, size, to, before, encrypt)
        }
        24 => {
            let cipher = Aes192::new(&key_at(k, key).into());
            blocks::<_, 16>(k, &cipher, from, size, to, before, encrypt)
        }
        32 => {
            let cipher = Aes256::new(&key_at(k, key).into());
            blocks::<_, 16>(k, &cipher, from, size, to, before, encrypt)
        }
        n => Out::Stop(format!("a key of {n} bytes")),
    }
}

fn key_at<const N: usize>(k: &mut Kernel, at: u32) -> [u8; N] {
    let mut key = [0; N];
    k.read(at, &mut key);
    key
}

/// The key that XeKeysObscureKey made this one from.
fn obscured(k: &mut Kernel, at: u32) -> [u8; 16] {
    let mut key = Array::from(key_at::<16>(k, at));
    Aes128::new(&secret(key::CONSOLE_OBFUSCATION).unwrap().into()).decrypt_block(&mut key);
    key.into()
}

/// Put whole blocks of data through a cipher. With `before`, each one is
/// chained to the one before it, and the last one is left there.
fn blocks<C, const N: usize>(k: &mut Kernel, cipher: &C, from: u32, size: u32, to: u32, before: Option<u32>, encrypt: bool) -> Out
where
    C: BlockCipherEncrypt + BlockCipherDecrypt,
    Array<u8, C::BlockSize>: From<[u8; N]> + Into<[u8; N]>,
{
    let mut data = k.bytes(from, size as usize);
    let mut last: [u8; N] = before.map_or([0; N], |at| key_at(k, at));
    let mix = |a: &mut [u8; N], b: &[u8; N]| a.iter_mut().zip(b).for_each(|(a, b)| *a ^= b);
    for block in data.as_chunks_mut::<N>().0 {
        let was = *block;
        if encrypt && before.is_some() {
            mix(block, &last);
        }
        let mut b = Array::from(*block);
        if encrypt {
            cipher.encrypt_block(&mut b)
        } else {
            cipher.decrypt_block(&mut b)
        }
        *block = b.into();
        if !encrypt && before.is_some() {
            mix(block, &last);
        }
        last = if encrypt { *block } else { was };
    }
    k.write(to, &data);
    if let Some(at) = before {
        k.write(at, &last);
    }
    Out::Nothing
}

/// Hide data that begins with 8 random bytes, as the Xenia project describes
/// (`xeXeKeysObfuscate`): its keyed hash, then the data in RC4 with a key made
/// from the hash.
fn obfuscate(key: &[u8], mut data: Vec<u8>) -> Vec<u8> {
    let hash = xe_crypto::hmac_sha1(key, &[&data]);
    xe_crypto::rc4(&xe_crypto::hmac_sha1(key, &[&hash[..16]])[..16], &mut data);
    [&hash[..16], &data].concat()
}

/// The reverse. None if the data was changed or is not from this console.
fn uncover(key: &[u8], data: Vec<u8>) -> Option<Vec<u8>> {
    let (hash, data) = data.split_at_checked(16)?;
    let mut data = data.to_vec();
    xe_crypto::rc4(&xe_crypto::hmac_sha1(key, &[hash])[..16], &mut data);
    (xe_crypto::hmac_sha1(key, &[&data])[..16] == *hash).then(|| data.split_off(data.len().min(8)))
}

/// SHA-1 of data between sums over all of it, as the Xenia project describes
/// (`XeCryptRotSumSha`). Only whole groups of 8 bytes count in the sums.
pub(crate) fn rot_sum_sha(parts: &[&[u8]; 2]) -> [u8; 20] {
    let [mut carries, mut up, mut borrows, mut down] = [0u64; 4];
    for n in parts.iter().flat_map(|p| p.as_chunks::<8>().0) {
        let n = u64::from_be_bytes(*n);
        let (sum, rest) = (up.wrapping_add(n), down.wrapping_sub(n));
        carries = carries.wrapping_add((sum < n) as u64);
        // Not what a borrow is, but what a console counts.
        borrows = borrows.wrapping_sub((rest > n) as u64);
        (up, down) = (sum.rotate_left(29), rest.rotate_left(31));
    }
    let sums = [carries, up, borrows, down];
    let (before, after) = (sums.map(u64::to_be_bytes), sums.map(|s| (!s).to_be_bytes()));
    let (before, after) = (before.as_flattened(), after.as_flattened());
    xe_crypto::sha1(&[before, before, parts[0], parts[1], after, after])
}

pub(super) fn random(k: &mut Kernel) -> [u8; 8] {
    let mut b = [0; 8];
    let _ = xe_cpu::Bus::read(&mut k.machine.soc, xe_machine::phys::RNG, &mut b);
    b
}

fn parts(k: &mut Kernel, parts: &[(u32, u32)]) -> Vec<u8> {
    parts.iter().filter(|p| p.0 != 0).flat_map(|&(at, size)| k.bytes(at, size as usize)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_count_as_a_console_does() {
        let data: Vec<u8> = (0..100u8).map(|i| i.wrapping_mul(37)).collect();
        let parts = [&data[..64], &data[64..]];
        assert_eq!(xe_crypto::hex(&rot_sum_sha(&parts)).to_lowercase(), "0a5717657e83717fd13c5f1b68a6d57c648ba4e6");
    }
}
