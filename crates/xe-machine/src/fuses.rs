//! eFuse rows, read from a J-Runner / XeLL style `fuseset NN: HEX` listing.

pub fn parse(text: &str) -> Result<[u64; 12], String> {
    let mut rows = [0u64; 12];
    let mut seen = [false; 12];
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("fuseset") else { continue };
        let (idx, val) = rest.split_once(':').ok_or_else(|| format!("bad fuse line `{line}`"))?;
        let idx: usize = idx.trim().parse().map_err(|e| format!("bad fuse index in `{line}`: {e}"))?;
        if idx >= 12 {
            return Err(format!("fuse index {idx} out of range"));
        }
        let hex: String = val.chars().filter(|c| c.is_ascii_hexdigit()).collect();
        rows[idx] = u64::from_str_radix(&hex, 16).map_err(|e| format!("bad fuse value in `{line}`: {e}"))?;
        seen[idx] = true;
    }
    if !seen.iter().all(|&s| s) {
        return Err("expected fusesets 00 through 11".into());
    }
    Ok(rows)
}

/// The CPU key as the boot code derives it from fuse rows 3 and 5
/// (rows 4 and 6 hold copies).
pub fn cpu_key(rows: &[u64; 12]) -> [u8; 16] {
    let mut k = [0u8; 16];
    k[..8].copy_from_slice(&rows[3].to_be_bytes());
    k[8..].copy_from_slice(&rows[5].to_be_bytes());
    k
}

/// How many updates have been burned in: a digit each, from row 7 on.
pub fn updates(rows: &[u64; 12]) -> u8 {
    rows[7..].iter().map(|r| (0..16).filter(|d| r >> (4 * d) & 0xF != 0).count() as u8).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_listing() {
        let mut text = String::new();
        for i in 0..12 {
            text += &format!("fuseset {i:02}: {:016X}\n", (i as u64) * 0x1111_1111_1111_1111);
        }
        text += "\nYour CPU key : 0011\n";
        let rows = parse(&text).unwrap();
        assert_eq!(rows[11], 0xBBBB_BBBB_BBBB_BBBB);
        assert_eq!(&cpu_key(&rows)[..2], &[0x33, 0x33]);
        assert!(parse("fuseset 00: 00").is_err());
    }

    #[test]
    fn counts_updates_across_rows() {
        let mut rows = [0xF; 12];
        rows[7..].fill(0);
        assert_eq!(updates(&rows), 0);
        rows[7] = 0xFFF0_0000_0000_0000;
        assert_eq!(updates(&rows), 3);
        rows[7] = !0;
        rows[8] = 0xF << 60;
        assert_eq!(updates(&rows), 17);
    }
}
