//! High-level stand-ins for guest routines the emulator cannot run as-is.
//!
//! The first four cover signature checks. The first are those made with
//! the boot ROM's RSA public key. That key lives in the CPU's mask ROM, which
//! this project does not ship, so the checks would fail. Since the emulator
//! only boots the user's own NAND dump, which already passed those checks
//! on their console, it reports them as passed instead. A user who has the
//! key can put it in keys.toml (`rom_pubkey`), and then the real check
//! runs.
//!
//! The second is the kernel's check that Microsoft signed the hard drive
//! ([`crate::disk`]). Drive images made by this project say in plain words
//! that they are not signed, and only those are waved through.
//!
//! The third is the hypervisor's check that Microsoft signed a game disc's
//! security sector. An image without one gets a sector made by the emulated
//! drive ([`crate::game_disc`]), which says so in the same way. Sectors from
//! discs go through the real check.
//!
//! The fourth is for images made for a console with a glitch chip (RGH). Their
//! CB_B is not the one CB_A has the hash of. On the console the chip disturbs
//! the CPU while CB_A compares the two, so that they pass for equal. There is no
//! chip here, so the emulator changes the result of that comparison. Only
//! versions of CB_A that such chips work on have it.
//!
//! The fifth is no signature check. A program names the media it may start
//! from, and the kernel refuses one on a disc that does not name discs, such
//! as a game made only for downloads. A real console with its own software
//! does that too; images made by xeBuild leave the check out. The emulator
//! reports every program on a disc as allowed.
//!
//! Two more stand in for hardware. A Corona with 4 GB has a chip that tells
//! over a pin when it is ready. There is none here, only that pin
//! ([`CHIP_READY`]), which is always high. And a console with a NAND dump does
//! not have the fuses of the real one: [`crate::fuses`] makes rows that fit what is
//! in its flash, so it also starts programs that the real one would refuse as
//! too old.

use crate::Machine;
use crate::{dvd_auth, game_disc};
use xe_cpu::Bus;

/// A pin beside the SMC ([`crate::smc`]). Kernel 17559 talks to the chip over pins 6, 7
/// and 14, and does not go on before this one is high (observed).
pub(crate) const CHIP_READY: u32 = 1 << 11;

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
    /// An RSA signature (r3) check with a public key (r6). Return `valid` to
    /// the caller when the key should come from the boot ROM and is missing
    /// (its qword count is not 0x20), or when the note of a security sector
    /// made by this project stands in the signature's place; otherwise run
    /// the routine.
    RsaVerify { what: &'static str, valid: u64 },
    /// The kernel's check of a signature (r5) made by Microsoft, with the
    /// hard drive key when r3 is 2. If the note of a drive made by this
    /// project stands in the signature's place, return 1 (valid);
    /// otherwise run the routine.
    TrustOwnDisk,
    /// The same for the older kernels' [`DISK_VERIFY_STEPS`], with the signature
    /// in r3: go on at the look at the result, with 1 (valid).
    TrustOwnDiskSteps,
    /// Where CB_A looks at the result (r3) of comparing the hash of CB_B with
    /// its own. If they differ, make it 0 (equal), as a glitch chip does.
    Glitch,
    /// The kernel's check that a program may start from the media (r3) it is
    /// on, given those it allows (r4). Return 1 (it may) for a disc.
    StartDownload,
}

/// Where CB_B puts CD in DRAM (`soc::phys::CD_LOAD` without the view).
const CD_PHYS: u64 = 0x0400_0000;
const CD_SIZE: usize = 0x1_0000;
/// The hypervisor's image in DRAM.
pub const HV_PHYS: u64 = 0;
pub const HV_SIZE: usize = 0x4_0000;

/// `mflr r12`, the first instruction of the routines we look for.
const MFLR_R12: u32 = 0x7D88_02A6;

/// Find RSA signature verify routines: functions that begin by loading the
/// first word of the key structure passed in r6 and requiring it to be 0x20 (the
/// qword count of a 2048-bit key). Returns their offsets in the code, and what they
/// return for a valid signature: some give 1 for that and 0 for a bad one, others
/// 0 and -1. What they return for a key of another size tells which.
fn find_rsa_verify(code: &[u8]) -> Vec<(usize, u64)> {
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
        // cmplwi crN, rA, 0x20 soon after: how many moves stand in between depends on the version.
        let cmp = (1..=5).filter(|k| i + k < n).find(|k| {
            let c = word((i + k) * 4);
            c >> 26 == 10 && (c >> 21) & 1 == 0 && (c >> 16) & 31 == ra && c & 0xFFFF == 0x20
        });
        let Some(cmp) = cmp else { continue };
        let refused = i + cmp + 1;
        // bne crN, to an li r3
        let refusal = (refused < n && word(refused * 4) >> 21 == (16 << 5 | 4))
            .then(|| refused + (word(refused * 4) as usize & 0x7FFC) / 4)
            .filter(|&to| to < n && word(to * 4) >> 16 == 0x3860)
            .map(|to| word(to * 4) as u16);
        let valid = u64::from(refusal.is_none_or(|v| v == 0));
        // Walk back to the prologue.
        if let Some(j) = (i.saturating_sub(12)..i).rev().find(|&j| word(j * 4) == MFLR_R12)
            && !found.iter().any(|&(at, _)| at == j * 4)
        {
            found.push((j * 4, valid));
        }
    }
    found
}

/// Stand in for the checks against the boot ROM's public key in code that has
/// just been put in DRAM. Tells whether there are any.
fn trust_rom_key_checks(m: &mut Machine, base: u64, size: usize, what: &'static str) -> bool {
    let from = base as usize;
    let found = find_rsa_verify(&m.soc.ram[from..from + size]);
    for &(off, valid) in &found {
        let phys = base + off as u64;
        if !m.hooks.iter().any(|h| h.phys == phys) {
            m.hooks.push(Hook { phys, word: MFLR_R12, kind: HookKind::RsaVerify { what, valid }, hits: 0 });
        }
    }
    !found.is_empty()
}

/// Called on first arrival in CD.
pub fn trust_cd_signature_checks(m: &mut Machine) {
    if !trust_rom_key_checks(m, CD_PHYS, CD_SIZE, "CD: RSA signature check (boot ROM key)") {
        m.hle_log.push((m.icount, "CD: did not find the RSA signature check; without the boot ROM's key it will refuse to go on".into()));
    }
}

/// Where CB_A compares r3 with 0 and panics with POST code 0xF2 if it differs.
fn find_glitch(cb_a: &[u8]) -> Option<usize> {
    const CHECK: [u32; 3] = [
        CMPWI_R3_0,
        0x419A_0014, // beq cr6,+0x14
        0x3880_00F2, // li r4,0xF2
    ];
    let words: Vec<u32> = cb_a.as_chunks::<4>().0.iter().map(|w| u32::from_be_bytes(*w)).collect();
    words.windows(CHECK.len()).position(|w| w == CHECK).map(|i| 4 * i)
}

/// `cmpwi cr6,r3,0`
const CMPWI_R3_0: u32 = 0x2F03_0000;
/// Where in SRAM CB_A moves itself to before it loads CB_B.
const CB_A_MOVED: u64 = 0xC000;

/// Stand in for a glitch chip, if this CB_A is one that such chips work on.
pub fn glitch_cb_b_check(m: &mut Machine, cb_a: &[u8]) {
    if let Some(off) = find_glitch(cb_a) {
        let phys = crate::soc::phys::SRAM + CB_A_MOVED + off as u64;
        m.hooks.push(Hook { phys, word: CMPWI_R3_0, kind: HookKind::Glitch, hits: 0 });
    }
}

/// The hypervisor also checks signatures with the boot ROM key (CB_B
/// hands the key over in its boot info block). Called on first arrival in
/// the hypervisor, once CD has put it in DRAM.
pub fn trust_hv_signature_checks(m: &mut Machine) {
    trust_rom_key_checks(m, HV_PHYS, HV_SIZE, "hypervisor: RSA signature check (boot ROM key)");
}

/// Where the kernel's image starts in DRAM.
const KERNEL_PHYS: usize = 0x4_0000;
const KERNEL_SIZE: usize = 0x20_0000;

/// The kernel's `verify(key number, hash, signature)`: the only routine that
/// begins by keeping r4 and r5 and comparing r3 with 1.
fn find_disk_verify(code: &[u8]) -> Option<usize> {
    const START: [Option<u32>; 6] = [Some(MFLR_R12), None, Some(0x9421_FF90), Some(0x7C9E_2378), Some(0x7CBD_2B78), Some(0x2B03_0001)];
    let words: Vec<u32> = code.chunks_exact(4).map(|w| u32::from_be_bytes(w.try_into().unwrap())).collect();
    words.windows(START.len()).position(|w| w.iter().zip(START).all(|(&w, s)| s.is_none_or(|s| s == w))).map(|i| 4 * i)
}

const OWN_DISK: &str = "kernel: hard drive made by xbox-eos, not signed; reported as signed";

/// Kernels up to 12625 have no such routine for drives. They copy the sector to the
/// stack, decrypt the signature there at r1+0xDC and compare 0x100 bytes of it. These are the
/// steps from the first with the signature in r3 to the look at the result; the
/// calls differ. Seen in 9199, 12416 and 12625.
const DISK_VERIFY_STEPS: [Option<u32>; 16] = [
    None,
    Some(0x38A1_0280), // addi r5,r1,0x280
    Some(0x3881_00DC), // addi r4,r1,0xDC
    Some(0x3861_00DC), // addi r3,r1,0xDC
    None,
    Some(0x2C03_0000), // cmpwi r3,0
    Some(0x4182_005C), // beq +0x5C
    Some(0x38A0_0020), // li r5,0x20
    Some(0x3881_00DC),
    Some(0x3861_00DC),
    None,
    Some(0x38A0_0100), // li r5,0x100
    Some(0x3881_00DC),
    Some(0x3861_0060), // addi r3,r1,0x60
    None,
    Some(0x2C03_0000),
];

fn find_disk_verify_steps(code: &[u8]) -> Option<usize> {
    let words: Vec<u32> = code.as_chunks::<4>().0.iter().map(|w| u32::from_be_bytes(*w)).collect();
    let fits = |w: &[u32]| w.iter().zip(DISK_VERIFY_STEPS).all(|(&w, s)| s.is_none_or(|s| s == w));
    words.windows(DISK_VERIFY_STEPS.len()).position(fits).map(|i| 4 * i)
}

/// Called on first arrival in the kernel.
pub fn trust_own_disk(m: &mut Machine) {
    let image = &m.soc.ram[KERNEL_PHYS..KERNEL_PHYS + KERNEL_SIZE];
    let steps = || Some((find_disk_verify_steps(image)?, HookKind::TrustOwnDiskSteps));
    match find_disk_verify(image).map(|off| (off, HookKind::TrustOwnDisk)).or_else(steps) {
        Some((off, kind)) => {
            let word = u32::from_be_bytes(image[off..off + 4].try_into().unwrap());
            let phys = (KERNEL_PHYS + off) as u64;
            if !m.hooks.iter().any(|h| h.phys == phys) {
                m.hooks.push(Hook { phys, word, kind, hits: 0 });
            }
        }
        None => m.hle_log.push((
            m.icount,
            "kernel: did not find the hard drive signature check; unless this kernel has none, the drive will be refused".into(),
        )),
    }
}

/// The kernel's `may start(media, allowed media)`.
fn find_media_check(code: &[u8]) -> Option<usize> {
    const START: [u32; 5] = [
        AND_R11_R3_R4,
        0x4182_000C, // beq +0xC
        0x3860_0001, // li r3,1
        0x4E80_0020, // blr
        0x548B_0462, // rlwinm r11,r4,0,17,17
    ];
    let words: Vec<u32> = code.as_chunks::<4>().0.iter().map(|w| u32::from_be_bytes(*w)).collect();
    words.windows(START.len()).position(|w| w == START).map(|i| 4 * i)
}

/// `and. r11,r3,r4`
const AND_R11_R3_R4: u32 = 0x7C6B_2039;
/// Set in the kernel's media for a game disc, which are 0x16 as a whole
/// (observed in 17559), and the only one that programs on discs allow.
const DISC: u64 = 4;

/// Called on first arrival in the kernel.
pub fn start_downloads(m: &mut Machine) {
    match find_media_check(&m.soc.ram[KERNEL_PHYS..KERNEL_PHYS + KERNEL_SIZE]) {
        Some(off) => {
            let phys = (KERNEL_PHYS + off) as u64;
            m.hooks.push(Hook { phys, word: AND_R11_R3_R4, kind: HookKind::StartDownload, hits: 0 });
        }
        None => m.hle_log.push((m.icount, "kernel: did not find the media check; games marked Download may not start".into())),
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

/// Whether a plain-text note stands at `ea`.
fn has_note(m: &Machine, t: usize, ea: u64, note: &[u8]) -> bool {
    note.iter().enumerate().all(|(i, &b)| {
        let at = ea + i as u64;
        let word = m.cpus[t].data_phys(at & !3).and_then(|a| m.soc.peek_u32(a));
        word.is_some_and(|w| w.to_be_bytes()[at as usize & 3] == b)
    })
}

/// How far past r2 the hypervisor keeps the key to a disc's questions, from
/// what it does once the signature is good: the first thing from there that it
/// hands to a routine as r4.
fn find_question_key(code: &[u32]) -> Option<i64> {
    let signed = |w: u32| w as u16 as i16 as i64;
    code.iter().enumerate().find_map(|(i, &w)| {
        // addi r4, rX, low
        let base = (w >> 16) & 31;
        if w >> 21 != (14 << 5 | 4) {
            return None;
        }
        // addis rX, r2, high
        let high = code[..i].iter().rev().take(4).find(|&&h| h >> 16 == 15 << 10 | base << 5 | 2)?;
        Some((signed(*high) << 16) + signed(w))
    })
}

/// Encrypt the questions of a security sector with a note, as the hypervisor
/// is about to decrypt them. The sector is in its memory.
fn seal_questions(m: &mut Machine, t: usize) -> Option<()> {
    const AFTER: u64 = 0x100;
    let c = &m.cpus[t];
    let words = |from: u64, bytes: u64| {
        let word = |ea| c.data_phys(ea).and_then(|a| m.soc.peek_u32(a));
        (from..from + bytes).step_by(4).map(word).collect::<Option<Vec<u32>>>()
    };
    let bytes = |w: Vec<u32>| w.into_iter().flat_map(u32::to_be_bytes).collect::<Vec<u8>>();
    let key = c.gpr[2].wrapping_add_signed(find_question_key(&words(c.lr, AFTER)?)?);
    let key = bytes(words(key, 16)?);
    let at = c.gpr[3] - game_disc::SIGNATURE as u64 + game_disc::QUESTIONS.start as u64;
    let mut questions = bytes(words(at, game_disc::QUESTIONS.len() as u64)?);
    dvd_auth::encrypt(key.first_chunk()?, [0; 16], &mut questions);
    let places = (at..).step_by(4).take(questions.len() / 4).map(|ea| c.data_phys(ea)).collect::<Option<Vec<_>>>()?;
    for (place, word) in places.into_iter().zip(questions.chunks_exact(4)) {
        m.soc.write(place, word).ok()?;
    }
    Some(())
}

/// Return `value` to the caller instead of running the hooked routine.
fn skip(m: &mut Machine, t: usize, hook: usize, value: u64) {
    m.hooks[hook].hits += 1;
    let c = &mut m.cpus[t];
    c.gpr[3] = value;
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
        HookKind::Glitch => {
            if m.cpus[t].gpr[3] != 0 {
                m.cpus[t].gpr[3] = 0;
                m.hooks[idx].hits += 1;
                m.hle_log.push((m.icount, "CB_A: CB_B is not the original; reported as original, as a glitch chip does".into()));
            }
            return false; // The comparison itself runs.
        }
        HookKind::StartDownload => {
            let [media, allowed] = [3, 4].map(|r| m.cpus[t].gpr[r]);
            if media & DISC == 0 || media & allowed != 0 {
                return false;
            }
            skip(m, t, idx, 1);
            if m.hooks[idx].hits <= 8 {
                let what = format!("kernel: program on the disc is not made for discs (media {allowed:#x}); reported as allowed");
                m.hle_log.push((m.icount, what));
            }
        }
        HookKind::TrustOwnDisk => {
            let c = &m.cpus[t];
            if c.gpr[3] != 2 || !has_note(m, t, c.gpr[5], crate::disk::NOTE) {
                return false;
            }
            skip(m, t, idx, 1);
            m.hle_log.push((m.icount, OWN_DISK.into()));
        }
        HookKind::TrustOwnDiskSteps => {
            if !has_note(m, t, m.cpus[t].gpr[3], crate::disk::NOTE) {
                return false;
            }
            skip(m, t, idx, 1);
            m.cpus[t].pc = pc + 4 * (DISK_VERIFY_STEPS.len() as u64 - 1);
            m.hle_log.push((m.icount, OWN_DISK.into()));
        }
        HookKind::RsaVerify { what, valid } => {
            let c = &m.cpus[t];
            if has_note(m, t, c.gpr[3], game_disc::NOTE) {
                let sealed = seal_questions(m, t);
                skip(m, t, idx, valid);
                m.hle_log.push((
                    m.icount,
                    match sealed {
                        Some(()) => "hypervisor: disc image without its security sector, not signed; reported as signed".into(),
                        None => "hypervisor: did not find the key for the questions about a disc; the image will not play".into(),
                    },
                ));
                return true;
            }
            let key_qwords = c.data_phys(c.gpr[6]).and_then(|a| m.soc.peek_u32(a));
            if key_qwords == Some(0x20) {
                return false; // A real key: let the routine check for real.
            }
            skip(m, t, idx, valid);
            if m.hooks[idx].hits <= 8 {
                m.hle_log.push((m.icount, format!("{what}: no ROM key, reported as passed (trusting the user's own dump)")));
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
        assert_eq!(find_rsa_verify(&code), [(4, 1)]);
        assert!(find_rsa_verify(&code[..20]).is_empty());
    }

    /// CB_A at the check, with a result of comparing the hashes in r3.
    fn at_the_check(differ: u64) -> Machine {
        use crate::soc::{Soc, phys};
        let cb_a: Vec<u8> = [0x6000_0000u32, CMPWI_R3_0, 0x419A_0014, 0x3880_00F2].iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut m = Machine::new(Soc::new(vec![0; 0x1000], [0; 12]));
        let at = CB_A_MOVED as usize;
        m.soc.sram[at..at + cb_a.len()].copy_from_slice(&cb_a);
        glitch_cb_b_check(&mut m, &cb_a);
        m.cpus[0].sprs[xe_cpu::spr::HRMOR as usize] = phys::SOC_PREFIX;
        m.cpus[0].context_sync();
        m.cpus[0].pc = crate::CB_WINDOW + CB_A_MOVED + 4;
        m.cpus[0].gpr[3] = differ;
        m.run(2, &[]);
        m
    }

    #[test]
    fn a_changed_cb_b_starts_and_is_reported() {
        let passed = crate::CB_WINDOW + CB_A_MOVED + 8 + 0x14;
        let m = at_the_check(0xFF);
        assert_eq!((m.cpus[0].pc, m.hle_log.len()), (passed, 1));
        let m = at_the_check(0);
        assert_eq!((m.cpus[0].pc, m.hle_log.len()), (passed, 0), "an original one needs no help");
    }

    /// What the kernel's check answers for a program that may start from
    /// `allowed` and was found on `media`, and how often that was a stand-in.
    fn may_start(media: u64, allowed: u64) -> (u64, usize) {
        use crate::soc::Soc;
        let routine = [
            0x7C6B_2039u32, // and. r11,r3,r4
            0x4182_000C,    // beq +0xC
            0x3860_0001,    // li r3,1
            0x4E80_0020,    // blr
            0x548B_0462,    // rlwinm r11,r4,0,17,17
            0x3860_0000,    // li r3,0
            0x4E80_0020,    // blr
        ];
        const AT: usize = KERNEL_PHYS + 0x100;
        const BACK: u64 = 0x1000;
        let mut m = Machine::new(Soc::new(vec![0; 0x1000], [0; 12]));
        for (i, w) in routine.iter().enumerate() {
            m.soc.ram[AT + 4 * i..][..4].copy_from_slice(&w.to_be_bytes());
        }
        start_downloads(&mut m);
        let c = &mut m.cpus[0];
        c.sprs[xe_cpu::spr::HRMOR as usize] = 0;
        c.context_sync();
        (c.pc, c.lr, c.gpr[3], c.gpr[4]) = (AT as u64, BACK, media, allowed);
        m.run(20, &[BACK]);
        assert_eq!(m.cpus[0].pc, BACK);
        (m.cpus[0].gpr[3], m.hle_log.len())
    }

    /// What an older kernel makes of a drive with this in place of a signature, and
    /// how often that was a stand-in. Its last routine finds every signature bad.
    fn old_kernel_accepts(signature: &[u8]) -> (u64, usize) {
        use crate::soc::Soc;
        const AT: usize = KERNEL_PHYS + 0x100;
        const STACK: u64 = 0x1000;
        let bad = DISK_VERIFY_STEPS.len();
        let compare = bad - 2;
        let mut code = Vec::new();
        for (i, w) in DISK_VERIFY_STEPS.iter().enumerate() {
            let to = if i == compare { bad } else { bad + 1 };
            code.push(w.unwrap_or(0x4800_0001 | (4 * (to - i)) as u32)); // bl
        }
        code.extend([0x3860_0000, 0x4E80_0020]); // li r3,0; blr
        let mut m = Machine::new(Soc::new(vec![0; 0x1000], [0; 12]));
        for (i, w) in code.iter().enumerate() {
            m.soc.ram[AT + 4 * i..][..4].copy_from_slice(&w.to_be_bytes());
        }
        let at = STACK + 0xDC;
        m.soc.ram[at as usize..][..signature.len()].copy_from_slice(signature);
        trust_own_disk(&mut m);
        let c = &mut m.cpus[0];
        c.sprs[xe_cpu::spr::HRMOR as usize] = 0;
        c.context_sync();
        (c.pc, c.gpr[1], c.gpr[3]) = (AT as u64, STACK, at);
        let answer = (AT + 4 * (bad - 1)) as u64;
        m.run(100, &[answer]);
        assert_eq!(m.cpus[0].pc, answer);
        (m.cpus[0].gpr[3], m.hle_log.len())
    }

    #[test]
    fn an_older_kernel_takes_own_drives_and_no_others() {
        assert_eq!(old_kernel_accepts(crate::disk::NOTE), (1, 1));
        assert_eq!(old_kernel_accepts(&[0xA5; 0x100]), (0, 0), "a signature goes through the kernel's own check");
    }

    #[test]
    fn a_download_starts_from_a_disc_and_is_reported() {
        const DOWNLOAD: u64 = 0x1000;
        const HARD_DRIVE: u64 = 1;
        const IN_THE_DRIVE: u64 = 0x16;
        assert_eq!(may_start(IN_THE_DRIVE, DOWNLOAD), (1, 1));
        assert_eq!(may_start(IN_THE_DRIVE, DISC), (1, 0), "a program for discs needs no help");
        assert_eq!(may_start(HARD_DRIVE, DOWNLOAD), (0, 0), "only discs are let through");
    }

    #[test]
    fn finds_verify_that_gives_0_for_valid() {
        let mut words: [u32; 12] = [
            MFLR_R12,
            0x4800_2DCD, // bl (saves registers)
            0xF821_FE71, // stdu r1,-0x190(r1)
            0x8166_0000, // lwz r11,0(r6)
            0x7C7F_1B78, // mr r31,r3
            0x83C6_0004, // lwz r30,4(r6)
            0x7C9B_2378, // mr r27,r4
            0x7CBA_2B78, // mr r26,r5
            0x2B0B_0020, // cmplwi cr6,r11,0x20
            0x409A_0008, // bne cr6,+8
            0x6000_0000, // nop
            0x3860_FFFF, // li r3,-1
        ];
        let code = |words: &[u32]| words.iter().flat_map(|w| w.to_be_bytes()).collect::<Vec<u8>>();
        assert_eq!(find_rsa_verify(&code(&words)), [(0, 0)]);
        words[11] = 0x3860_0000; // li r3,0
        assert_eq!(find_rsa_verify(&code(&words)), [(0, 1)]);
    }

    #[test]
    fn finds_the_key_to_the_questions() {
        let mut code: [u32; 6] = [
            0x3D42_0001, // addis r10,r2,1
            0x3881_04E4, // addi r4,r1,0x4E4
            0x4800_A883, // bla 0xA880
            0x3D42_0001, // addis r10,r2,1
            0x3861_0080, // addi r3,r1,0x80
            0x388A_8EA0, // addi r4,r10,-0x7160
        ];
        assert_eq!(find_question_key(&code), Some(0x8EA0));
        code[3] = 0x3D41_0001; // addis r10,r1,1
        code[0] = code[3];
        assert_eq!(find_question_key(&code), None);
    }
}
