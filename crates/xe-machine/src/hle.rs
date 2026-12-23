//! High-level stand-ins for guest routines the emulator cannot run as-is.
//!
//! Both cover signature checks. The first are those made with the boot ROM's
//! RSA public key. That key lives in the CPU's mask ROM, which this
//! project does not ship, so the checks would fail. Since the emulator
//! only boots the user's own NAND dump, which already passed those checks
//! on their console, it reports them as passed instead. A user who has the
//! key can put it in keys.toml (`rom_pubkey`), and then the real check
//! runs.
//!
//! The other is the kernel's check that Microsoft signed the hard drive
//! ([`crate::disk`]). Drive images made by this project say in plain words
//! that they are not signed, and only those are waved through.

use crate::Machine;

/// Replace the guest routine that starts at a physical address (DRAM,
/// after view aliases are removed: the hypervisor runs the same code at
/// several effective addresses).
#[derive(Debug, Clone)]
pub struct Hook {
    pub phys: u64,
    /// The instruction expected there: the hook only fires while that
    /// code is actually present.
    pub word: u32,
    pub kind: HookKind,
    pub hits: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookKind {
    /// An RSA signature check whose public key (r6) should come from the
    /// boot ROM. When that key is missing (its qword count is not 0x20)
    /// return 1 (valid) to the caller; with a real key, run the routine.
    TrustMissingRomKey(&'static str),
    /// The kernel's check of a signature (r5) made by Microsoft, with the
    /// hard drive key when r3 is 2. If the note of a drive made by this
    /// project stands in the signature's place, return 1 (valid);
    /// otherwise run the routine.
    TrustOwnDisk,
}

/// Where CB_B maps and runs CD (EA; see `soc::phys::CD_LOAD`).
pub const CD_EA: u64 = 0x0400_0000;
/// The hypervisor's image in DRAM.
pub const HV_PHYS: u64 = 0;
pub const HV_SIZE: usize = 0x4_0000;

/// `mflr r12`, the first instruction of the routines we look for.
const MFLR_R12: u32 = 0x7D88_02A6;

/// Find CD's RSA signature verify routine: the function that begins by
/// loading the first word of the key structure passed in r6 and requiring
/// it to be 0x20 (the qword count of a 2048-bit key). Returns its offset
/// in the decrypted CD image.
pub fn find_rsa_verify(code: &[u8]) -> Option<usize> {
    find_rsa_verify_all(code).into_iter().next()
}

/// Every routine with the shape [`find_rsa_verify`] looks for.
pub fn find_rsa_verify_all(code: &[u8]) -> Vec<usize> {
    let mut found = Vec::new();
    let word = |o: usize| u32::from_be_bytes(code[o..o + 4].try_into().unwrap());
    let n = code.len() / 4;
    for i in 0..n {
        let w = word(i * 4);
        // lwz rA, 0(r6)
        if w >> 26 != 32 || (w >> 16) & 31 != 6 || w & 0xFFFF != 0 {
            continue;
        }
        let ra = (w >> 21) & 31;
        // cmplwi crN, rA, 0x20 within the next three instructions.
        let cmp = (1..=3).filter(|k| i + k < n).any(|k| {
            let c = word((i + k) * 4);
            c >> 26 == 10 && (c >> 21) & 1 == 0 && (c >> 16) & 31 == ra && c & 0xFFFF == 0x20
        });
        if !cmp {
            continue;
        }
        // Walk back to the prologue.
        if let Some(j) = (i.saturating_sub(12)..i).rev().find(|&j| word(j * 4) == MFLR_R12)
            && !found.contains(&(j * 4)) {
                found.push(j * 4);
            }
    }
    found
}

/// Stand in for CD's checks against the boot ROM's public key.
pub fn trust_cd_signature_checks(m: &mut Machine, cd: &[u8]) -> Result<u64, String> {
    let off = find_rsa_verify(cd).ok_or("could not find CD's signature check routine")?;
    let pc = CD_EA + off as u64;
    m.hooks.push(Hook {
        phys: pc,
        word: MFLR_R12,
        kind: HookKind::TrustMissingRomKey("CD: RSA signature check (boot ROM key)"),
        hits: 0,
    });
    Ok(pc)
}

/// The hypervisor also checks signatures with the boot ROM key (CB_B
/// hands the key over in its boot info block). Called on first arrival in
/// the hypervisor, once CD has put it in DRAM.
pub fn trust_hv_signature_checks(m: &mut Machine) {
    let base = HV_PHYS as usize;
    let image = m.soc.ram[base..base + HV_SIZE].to_vec();
    for off in find_rsa_verify_all(&image) {
        let phys = HV_PHYS + off as u64;
        if m.hooks.iter().any(|h| h.phys == phys) {
            continue;
        }
        m.hooks.push(Hook {
            phys,
            word: MFLR_R12,
            kind: HookKind::TrustMissingRomKey("hypervisor: RSA signature check (boot ROM key)"),
            hits: 0,
        });
    }
}

/// Where the kernel's image starts in DRAM.
const KERNEL_PHYS: usize = 0x4_0000;
const KERNEL_SIZE: usize = 0x20_0000;

/// The kernel's `verify(key number, hash, signature)`: the only routine that
/// begins by keeping r4 and r5 and comparing r3 with 1.
fn find_disk_verify(code: &[u8]) -> Option<usize> {
    const START: [Option<u32>; 6] =
        [Some(MFLR_R12), None, Some(0x9421_FF90), Some(0x7C9E_2378), Some(0x7CBD_2B78), Some(0x2B03_0001)];
    let words: Vec<u32> = code.chunks_exact(4).map(|w| u32::from_be_bytes(w.try_into().unwrap())).collect();
    words.windows(START.len()).position(|w| w.iter().zip(START).all(|(&w, s)| s.is_none_or(|s| s == w))).map(|i| 4 * i)
}

/// Called on first arrival in the kernel.
pub fn trust_own_disk(m: &mut Machine) {
    let image = &m.soc.ram[KERNEL_PHYS..KERNEL_PHYS + KERNEL_SIZE];
    match find_disk_verify(image) {
        Some(off) => {
            let phys = (KERNEL_PHYS + off) as u64;
            if !m.hooks.iter().any(|h| h.phys == phys) {
                m.hooks.push(Hook { phys, word: MFLR_R12, kind: HookKind::TrustOwnDisk, hits: 0 });
            }
        }
        None => m.hle_log.push((m.icount, "kernel: did not find the hard drive signature check; the drive will be refused".into())),
    }
}

/// Whether a hook may sit at `pc` (cheap pre-filter on the low bits; the
/// run loop then resolves the physical address).
#[inline]
pub(crate) fn maybe_at(m: &Machine, pc: u64) -> bool {
    m.hooks.iter().any(|h| h.near(pc))
}

impl Hook {
    pub(crate) fn near(&self, pc: u64) -> bool {
        (self.phys ^ pc) & 0xFFFF == 0
    }
}

/// Return 1 to the caller instead of running the hooked routine.
fn skip(m: &mut Machine, t: usize, hook: usize) {
    m.hooks[hook].hits += 1;
    let c = &mut m.cpus[t];
    c.gpr[3] = 1;
    c.pc = c.lr;
    c.icount += 1;
    m.icount += 1;
}

/// Run the hook at `pc` if one is really there. Returns false when the
/// instruction should execute normally.
pub(crate) fn fire(m: &mut Machine, t: usize, pc: u64) -> bool {
    let Some(pa) = m.cpus[t].fetch_phys(pc) else { return false };
    let pa = crate::soc::unalias(pa);
    let Some(idx) = m.hooks.iter().position(|h| h.phys == pa) else { return false };
    if m.soc.peek_u32(pa) != Some(m.hooks[idx].word) {
        return false;
    }
    match m.hooks[idx].kind {
        HookKind::TrustOwnDisk => {
            let c = &m.cpus[t];
            let has_note = c.gpr[3] == 2
                && crate::disk::NOTE.iter().enumerate().all(|(i, &b)| {
                    let at = c.gpr[5] + i as u64;
                    let word = c.data_phys(at & !3).and_then(|a| m.soc.peek_u32(a));
                    word.is_some_and(|w| w.to_be_bytes()[at as usize & 3] == b)
                });
            if !has_note {
                return false;
            }
            skip(m, t, idx);
            m.hle_log.push((m.icount, "kernel: hard drive made by xbox-eos, not signed; reported as signed".into()));
        }
        HookKind::TrustMissingRomKey(what) => {
            let c = &m.cpus[t];
            let key_qwords = c.data_phys(c.gpr[6]).and_then(|a| m.soc.peek_u32(a));
            if key_qwords == Some(0x20) {
                return false; // A real key: let the routine check for real.
            }
            skip(m, t, idx);
            if m.hooks[idx].hits <= 8 {
                m.hle_log.push((
                    m.icount,
                    format!("{what}: no ROM key, reported as passed (trusting the user's own dump)"),
                ));
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_verify_prologue() {
        let words: [u32; 6] = [
            0x6000_0000, // nop
            MFLR_R12,
            0xF981_FFF8, // std r12,-8(r1)
            0x8146_0000, // lwz r10,0(r6)
            0x8166_0004, // lwz r11,4(r6)
            0x2B0A_0020, // cmplwi cr6,r10,0x20
        ];
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        assert_eq!(find_rsa_verify(&code), Some(4));
        assert_eq!(find_rsa_verify(&code[..20]), None);
    }
}
