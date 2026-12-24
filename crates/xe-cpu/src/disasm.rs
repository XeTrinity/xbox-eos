//! Disassembler for the instructions the interpreter knows, plus the common
//! simplified mnemonics. Unknown words print as `.long`.

use crate::insn::Insn;

fn spr_name(n: u32) -> Option<&'static str> {
    Some(match n {
        1 => "xer",
        8 => "lr",
        9 => "ctr",
        18 => "dsisr",
        19 => "dar",
        22 => "dec",
        25 => "sdr1",
        26 => "srr0",
        27 => "srr1",
        136 | 152 => "ctrl",
        256 => "vrsave",
        268 => "tbl",
        269 => "tbu",
        272 => "sprg0",
        273 => "sprg1",
        274 => "sprg2",
        275 => "sprg3",
        284 => "tblw",
        285 => "tbuw",
        287 => "pvr",
        304 => "hsprg0",
        305 => "hsprg1",
        310 => "hdec",
        312 => "rmor",
        313 => "hrmor",
        314 => "hsrr0",
        315 => "hsrr1",
        318 => "lpcr",
        319 => "lpidr",
        1008 => "hid0",
        1009 => "hid1",
        1012 => "hid4",
        1013 => "dabr",
        1014 => "hid5",
        1017 => "hid6",
        1023 => "pir",
        _ => return None,
    })
}

fn spr_str(n: u32) -> String {
    spr_name(n).map(str::to_string).unwrap_or_else(|| n.to_string())
}

fn hex(v: i64) -> String {
    if v < 0 { format!("-{:#x}", -v) } else { format!("{v:#x}") }
}

fn rc(i: Insn) -> &'static str {
    if i.rc() { "." } else { "" }
}

/// Disassemble `w` located at `pc` (used for branch targets).
pub fn disasm(pc: u64, w: u32) -> String {
    let i = Insn(w);
    let (rt, ra, rb) = (i.rt(), i.ra(), i.rb());
    let dform = |m: &str| format!("{m} r{rt}, {}(r{ra})", hex(i.simm()));
    let fdform = |m: &str| format!("{m} f{rt}, {}(r{ra})", hex(i.simm()));
    let dsform = |m: &str| format!("{m} r{rt}, {}(r{ra})", hex(i.ds()));
    match i.opcd() {
        2 => format!("tdi {rt}, r{ra}, {}", hex(i.simm())),
        3 => format!("twi {rt}, r{ra}, {}", hex(i.simm())),
        7 => format!("mulli r{rt}, r{ra}, {}", hex(i.simm())),
        8 => format!("subfic r{rt}, r{ra}, {}", hex(i.simm())),
        10 => format!("cmpl{}i cr{}, r{ra}, {:#x}", if i.cmp_l() { "d" } else { "w" }, i.crfd(), i.uimm()),
        11 => format!("cmp{}i cr{}, r{ra}, {}", if i.cmp_l() { "d" } else { "w" }, i.crfd(), hex(i.simm())),
        12 => format!("addic r{rt}, r{ra}, {}", hex(i.simm())),
        13 => format!("addic. r{rt}, r{ra}, {}", hex(i.simm())),
        14 if ra == 0 => format!("li r{rt}, {}", hex(i.simm())),
        14 => format!("addi r{rt}, r{ra}, {}", hex(i.simm())),
        15 if ra == 0 => format!("lis r{rt}, {}", hex(i.simm())),
        15 => format!("addis r{rt}, r{ra}, {}", hex(i.simm())),
        16 => {
            let target = if i.aa() { i.bd() as u64 } else { pc.wrapping_add(i.bd() as u64) };
            format!("{} {:#x}", bc_mnemonic(i, ""), target)
        }
        17 => format!("sc {}", (w >> 5) & 0x7F),
        18 => {
            let target = if i.aa() { i.li() as u64 } else { pc.wrapping_add(i.li() as u64) };
            format!("b{}{} {:#x}", if i.lk() { "l" } else { "" }, if i.aa() { "a" } else { "" }, target)
        }
        19 => match i.xo10() {
            0 => format!("mcrf cr{}, cr{}", i.crfd(), i.crfs()),
            16 => bc_mnemonic(i, "lr"),
            528 => bc_mnemonic(i, "ctr"),
            18 => "rfid".into(),
            274 => "hrfid".into(),
            150 => "isync".into(),
            257 => format!("crand {rt}, {ra}, {rb}"),
            449 => format!("cror {rt}, {ra}, {rb}"),
            193 if rt == ra && ra == rb => format!("crclr {rt}"),
            193 => format!("crxor {rt}, {ra}, {rb}"),
            225 => format!("crnand {rt}, {ra}, {rb}"),
            33 => format!("crnor {rt}, {ra}, {rb}"),
            289 if rt == ra && ra == rb => format!("crset {rt}"),
            289 => format!("creqv {rt}, {ra}, {rb}"),
            129 => format!("crandc {rt}, {ra}, {rb}"),
            417 => format!("crorc {rt}, {ra}, {rb}"),
            _ => format!(".long {w:#010x}"),
        },
        20 => format!("rlwimi{} r{ra}, r{rt}, {}, {}, {}", rc(i), i.sh5(), i.mb5(), i.me5()),
        21 => {
            let (sh, mb, me) = (i.sh5(), i.mb5(), i.me5());
            if mb == 0 && me == 31 - sh {
                format!("slwi{} r{ra}, r{rt}, {sh}", rc(i))
            } else if me == 31 && sh != 0 && sh == 32 - mb {
                format!("srwi{} r{ra}, r{rt}, {mb}", rc(i))
            } else if sh == 0 && me == 31 {
                format!("clrlwi{} r{ra}, r{rt}, {mb}", rc(i))
            } else {
                format!("rlwinm{} r{ra}, r{rt}, {sh}, {mb}, {me}", rc(i))
            }
        }
        23 => format!("rlwnm{} r{ra}, r{rt}, r{rb}, {}, {}", rc(i), i.mb5(), i.me5()),
        24 if w == 0x6000_0000 => "nop".into(),
        24 => format!("ori r{ra}, r{rt}, {:#x}", i.uimm()),
        25 => format!("oris r{ra}, r{rt}, {:#x}", i.uimm()),
        26 => format!("xori r{ra}, r{rt}, {:#x}", i.uimm()),
        27 => format!("xoris r{ra}, r{rt}, {:#x}", i.uimm()),
        28 => format!("andi. r{ra}, r{rt}, {:#x}", i.uimm()),
        29 => format!("andis. r{ra}, r{rt}, {:#x}", i.uimm()),
        30 => {
            let (sh, mb) = (i.sh6(), i.mb6());
            match (w >> 2) & 7 {
                0 if mb == 0 => format!("rotldi{} r{ra}, r{rt}, {sh}", rc(i)),
                0 if sh == 0 => format!("clrldi{} r{ra}, r{rt}, {mb}", rc(i)),
                0 if sh + mb == 64 => format!("srdi{} r{ra}, r{rt}, {mb}", rc(i)),
                0 => format!("rldicl{} r{ra}, r{rt}, {sh}, {mb}", rc(i)),
                1 if mb + sh == 63 => format!("sldi{} r{ra}, r{rt}, {sh}", rc(i)),
                1 => format!("rldicr{} r{ra}, r{rt}, {sh}, {mb}", rc(i)),
                2 => format!("rldic{} r{ra}, r{rt}, {sh}, {mb}", rc(i)),
                3 => format!("rldimi{} r{ra}, r{rt}, {sh}, {mb}", rc(i)),
                4 => match (w >> 1) & 0xF {
                    8 => format!("rldcl{} r{ra}, r{rt}, r{rb}, {mb}", rc(i)),
                    9 => format!("rldcr{} r{ra}, r{rt}, r{rb}, {mb}", rc(i)),
                    _ => format!(".long {w:#010x}"),
                },
                _ => format!(".long {w:#010x}"),
            }
        }
        31 => op31(i),
        32 => dform("lwz"),
        33 => dform("lwzu"),
        34 => dform("lbz"),
        35 => dform("lbzu"),
        36 => dform("stw"),
        37 => dform("stwu"),
        38 => dform("stb"),
        39 => dform("stbu"),
        40 => dform("lhz"),
        41 => dform("lhzu"),
        42 => dform("lha"),
        43 => dform("lhau"),
        44 => dform("sth"),
        45 => dform("sthu"),
        46 => dform("lmw"),
        47 => dform("stmw"),
        48 => fdform("lfs"),
        49 => fdform("lfsu"),
        50 => fdform("lfd"),
        51 => fdform("lfdu"),
        52 => fdform("stfs"),
        53 => fdform("stfsu"),
        54 => fdform("stfd"),
        55 => fdform("stfdu"),
        58 => match w & 3 {
            0 => dsform("ld"),
            1 => dsform("ldu"),
            2 => dsform("lwa"),
            _ => format!(".long {w:#010x}"),
        },
        62 => match w & 3 {
            0 => dsform("std"),
            1 => dsform("stdu"),
            _ => format!(".long {w:#010x}"),
        },
        4..=6 => format!("<vmx> {w:#010x}"),
        59 | 63 => format!("<fpu> {w:#010x}"),
        _ => format!(".long {w:#010x}"),
    }
}

fn bc_mnemonic(i: Insn, to: &str) -> String {
    let (bo, bi) = (i.bo(), i.bi());
    let l = if i.lk() { "l" } else { "" };
    let a = if i.aa() && to.is_empty() { "a" } else { "" };
    let cr = bi / 4;
    let crs = if cr == 0 { String::new() } else { format!("cr{cr}") };
    let conds = ["lt", "gt", "eq", "so"];
    let ncond = ["ge", "le", "ne", "ns"];
    let base = match bo & 0x1E {
        0x14 => format!("b{to}"),
        0x0C => format!("b{}{to}", conds[(bi % 4) as usize]),
        0x04 => format!("b{}{to}", ncond[(bi % 4) as usize]),
        0x10 => format!("bdnz{to}"),
        0x12 => format!("bdz{to}"),
        0x08 => format!("bdnzt{to} {bi},"),
        0x00 => format!("bdnzf{to} {bi},"),
        _ => format!("bc{to} {bo}, {bi},"),
    };
    let mut s = format!("{base}{l}{a}");
    if matches!(bo & 0x1E, 0x0C | 0x04) && !crs.is_empty() {
        s += &format!(" {crs}");
        if to.is_empty() {
            s += ",";
        }
    }
    s
}

fn op31(i: Insn) -> String {
    let (rt, ra, rb) = (i.rt(), i.ra(), i.rb());
    let w = i.0;
    let x = i.xo10();
    let o = if i.oe() { "o" } else { "" };
    let r = rc(i);
    let xo3 = |m: &str| format!("{m}{o}{r} r{rt}, r{ra}, r{rb}");
    let xo2 = |m: &str| format!("{m}{o}{r} r{rt}, r{ra}");
    let log = |m: &str| format!("{m}{r} r{ra}, r{rt}, r{rb}");
    let un = |m: &str| format!("{m}{r} r{ra}, r{rt}");
    let mx = |m: &str| format!("{m} r{rt}, r{ra}, r{rb}");
    let fx = |m: &str| format!("{m} f{rt}, r{ra}, r{rb}");
    match x & 0x1FF {
        266 => return xo3("add"),
        10 => return xo3("addc"),
        138 => return xo3("adde"),
        234 => return xo2("addme"),
        202 => return xo2("addze"),
        40 => return xo3("subf"),
        8 => return xo3("subfc"),
        136 => return xo3("subfe"),
        232 => return xo2("subfme"),
        200 => return xo2("subfze"),
        104 => return xo2("neg"),
        235 => return xo3("mullw"),
        233 => return xo3("mulld"),
        75 => return xo3("mulhw"),
        11 => return xo3("mulhwu"),
        73 => return xo3("mulhd"),
        9 => return xo3("mulhdu"),
        491 => return xo3("divw"),
        459 => return xo3("divwu"),
        489 => return xo3("divd"),
        457 => return xo3("divdu"),
        _ => {}
    }
    match x {
        0 => format!("cmp{} cr{}, r{ra}, r{rb}", if i.cmp_l() { "d" } else { "w" }, i.crfd()),
        32 => format!("cmpl{} cr{}, r{ra}, r{rb}", if i.cmp_l() { "d" } else { "w" }, i.crfd()),
        4 if rt == 31 && ra == 0 && rb == 0 => "trap".into(),
        4 => format!("tw {rt}, r{ra}, r{rb}"),
        68 => format!("td {rt}, r{ra}, r{rb}"),
        28 => log("and"),
        60 => log("andc"),
        124 => log("nor"),
        284 => log("eqv"),
        316 => log("xor"),
        412 => log("orc"),
        444 if rt == rb => format!("mr{r} r{ra}, r{rt}"),
        444 => log("or"),
        476 => log("nand"),
        24 => log("slw"),
        536 => log("srw"),
        27 => log("sld"),
        539 => log("srd"),
        792 => log("sraw"),
        794 => log("srad"),
        824 => format!("srawi{r} r{ra}, r{rt}, {rb}"),
        826 | 827 => format!("sradi{r} r{ra}, r{rt}, {}", i.sh6()),
        26 => un("cntlzw"),
        58 => un("cntlzd"),
        922 => un("extsh"),
        954 => un("extsb"),
        986 => un("extsw"),
        19 => format!("mfcr r{rt}"),
        144 => format!("mtcrf {:#x}, r{rt}", i.fxm()),
        512 => format!("mcrxr cr{}", i.crfd()),
        83 => format!("mfmsr r{rt}"),
        146 => format!("mtmsr r{rt}{}", if (w >> 16) & 1 != 0 { ", 1" } else { "" }),
        178 => format!("mtmsrd r{rt}{}", if (w >> 16) & 1 != 0 { ", 1" } else { "" }),
        339 => match i.spr() {
            8 => format!("mflr r{rt}"),
            9 => format!("mfctr r{rt}"),
            n => format!("mfspr r{rt}, {}", spr_str(n)),
        },
        467 => match i.spr() {
            8 => format!("mtlr r{rt}"),
            9 => format!("mtctr r{rt}"),
            n => format!("mtspr {}, r{rt}", spr_str(n)),
        },
        371 => format!("mftb r{rt}, {}", i.spr()),
        21 => mx("ldx"),
        23 => mx("lwzx"),
        87 => mx("lbzx"),
        279 => mx("lhzx"),
        341 => mx("lwax"),
        343 => mx("lhax"),
        53 => mx("ldux"),
        55 => mx("lwzux"),
        119 => mx("lbzux"),
        311 => mx("lhzux"),
        373 => mx("lwaux"),
        375 => mx("lhaux"),
        149 => mx("stdx"),
        151 => mx("stwx"),
        215 => mx("stbx"),
        407 => mx("sthx"),
        181 => mx("stdux"),
        183 => mx("stwux"),
        247 => mx("stbux"),
        439 => mx("sthux"),
        532 => mx("ldbrx"),
        534 => mx("lwbrx"),
        790 => mx("lhbrx"),
        660 => mx("stdbrx"),
        662 => mx("stwbrx"),
        918 => mx("sthbrx"),
        20 => mx("lwarx"),
        84 => mx("ldarx"),
        150 => mx("stwcx."),
        214 => mx("stdcx."),
        535 => fx("lfsx"),
        567 => fx("lfsux"),
        599 => fx("lfdx"),
        631 => fx("lfdux"),
        663 => fx("stfsx"),
        695 => fx("stfsux"),
        727 => fx("stfdx"),
        759 => fx("stfdux"),
        983 => fx("stfiwx"),
        54 => format!("dcbst r{ra}, r{rb}"),
        86 => format!("dcbf r{ra}, r{rb}"),
        246 => format!("dcbtst r{ra}, r{rb}"),
        278 => format!("dcbt r{ra}, r{rb}"),
        470 => format!("dcbi r{ra}, r{rb}"),
        982 => format!("icbi r{ra}, r{rb}"),
        1014 if rt == 1 => format!("dcbz128 r{ra}, r{rb}"),
        1014 => format!("dcbz r{ra}, r{rb}"),
        598 => {
            if rt & 1 != 0 {
                "lwsync".into()
            } else {
                "sync".into()
            }
        }
        854 => "eieio".into(),
        306 => format!("tlbie r{rb}"),
        274 => format!("tlbiel r{rb}"),
        566 => "tlbsync".into(),
        370 => "tlbia".into(),
        402 => format!("slbmte r{rt}, r{rb}"),
        434 => format!("slbie r{rb}"),
        498 => "slbia".into(),
        851 => format!("slbmfev r{rt}, r{rb}"),
        915 => format!("slbmfee r{rt}, r{rb}"),
        _ => format!(".long {w:#010x}"),
    }
}

#[cfg(test)]
mod tests {
    use super::disasm;
    use crate::asm::*;

    #[test]
    fn basics() {
        assert_eq!(disasm(0, li(3, -1)), "li r3, -0x1");
        assert_eq!(disasm(0, nop()), "nop");
        assert_eq!(disasm(0, blr()), "blr");
        assert_eq!(disasm(0x100, b(-4)), "b 0xfc");
        assert_eq!(disasm(0x100, bl(0x40)), "bl 0x140");
        assert_eq!(disasm(0x100, beq(0, 8)), "beq 0x108");
        assert_eq!(disasm(0x100, bne(6, -8)), "bne cr6, 0xf8");
        assert_eq!(disasm(0, mflr(0)), "mflr r0");
        assert_eq!(disasm(0, mtspr(313, 4)), "mtspr hrmor, r4");
        assert_eq!(disasm(0, slwi(3, 4, 2)), "slwi r3, r4, 2");
        assert_eq!(disasm(0, sldi(3, 4, 32)), "sldi r3, r4, 32");
        assert_eq!(disasm(0, mr(3, 4)), "mr r3, r4");
        assert_eq!(disasm(0, std(31, 1, -8)), "std r31, -0x8(r1)");
    }
}
