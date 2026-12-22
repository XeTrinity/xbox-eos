//! High-level stand-ins for guest routines the emulator cannot run as-is.
//!
//! The one in use today covers signature checks made with the boot ROM's
//! RSA public key. That key lives in the CPU's mask ROM, which this
//! project does not ship, so the checks would fail. Since the emulator
//! only boots the user's own NAND dump, which already passed those checks
//! on their console, it reports them as passed instead. A user who has the
//! key can put it in keys.toml (`rom_pubkey`), and then the real check
//! runs.

use crate::Machine;

/// Replace the guest routine starting at effective address `pc`.
#[derive(Debug, Clone)]
pub struct Hook {
    pub pc: u64,
    /// The instruction expected at `pc`: the hook only fires while that
    /// code is actually there.
    pub word: u32,
    pub kind: HookKind,
    pub hits: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookKind {
    /// Return 1 (success) to the caller without running the routine.
    ReturnTrue(&'static str),
}

/// Where CB_B maps and runs CD (EA; see `soc::phys::CD_LOAD`).
pub const CD_EA: u64 = 0x0400_0000;

/// `mflr r12`, the first instruction of the routines we look for.
const MFLR_R12: u32 = 0x7D88_02A6;

/// Find CD's RSA signature verify routine: the function that begins by
/// loading the first word of the key structure passed in r6 and requiring
/// it to be 0x20 (the qword count of a 2048-bit key). Returns its offset
/// in the decrypted CD image.
pub fn find_rsa_verify(code: &[u8]) -> Option<usize> {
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
        for j in (i.saturating_sub(12)..i).rev() {
            if word(j * 4) == MFLR_R12 {
                return Some(j * 4);
            }
        }
    }
    None
}

/// Stand in for CD's checks against the boot ROM's public key.
pub fn trust_cd_signature_checks(m: &mut Machine, cd: &[u8]) -> Result<u64, String> {
    let off = find_rsa_verify(cd).ok_or("could not find CD's signature check routine")?;
    let pc = CD_EA + off as u64;
    m.hooks.push(Hook { pc, word: MFLR_R12, kind: HookKind::ReturnTrue("CD: RSA signature check (boot ROM key)"), hits: 0 });
    Ok(pc)
}

/// Run the hook at `pc` (the run loop calls this before executing it).
pub(crate) fn fire(m: &mut Machine, pc: u64) {
    let idx = m.hooks.iter().position(|h| h.pc == pc).unwrap();
    let here = m.soc.peek_u32(m.ifetch_phys(pc)).unwrap_or(0);
    if here != m.hooks[idx].word {
        // Different code at this address now: run it normally.
        let _ = m.cpu.step(&mut m.soc);
        m.cpu.tick(1);
        return;
    }
    m.hooks[idx].hits += 1;
    match m.hooks[idx].kind {
        HookKind::ReturnTrue(what) => {
            m.cpu.gpr[3] = 1;
            m.cpu.pc = m.cpu.lr;
            m.cpu.icount += 1;
            m.hle_log.push((m.cpu.icount, format!("{what}: reported as passed (trusting the user's own dump)")));
        }
    }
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
