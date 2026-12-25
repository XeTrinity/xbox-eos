//! eFuse rows, read from a J-Runner / XeLL style `fuseset NN: HEX` listing.

/// Letters may be capitals, line breaks may be lost and notes may follow a value.
/// Errors do not repeat the values, which hold the CPU key.
pub fn parse(text: &str) -> Result<[u64; 12], String> {
    let mut rows = [None; 12];
    for part in text.to_ascii_lowercase().split("fuseset").skip(1) {
        let (n, value) = part.split_once(':').ok_or("a fuseset has no value")?;
        let n: usize = n.trim().parse().map_err(|_| "a fuseset has no number")?;
        let row = rows.get_mut(n).ok_or_else(|| format!("there is no fuseset {n}"))?;
        let words = value.split(|c: char| !c.is_ascii_alphanumeric()).map(|w| w.strip_prefix("0x").unwrap_or(w));
        let digits = words.filter(|w| w.len() == 16).find_map(|w| u64::from_str_radix(w, 16).ok());
        let value = digits.ok_or_else(|| format!("fuseset {n:02} does not have 16 digits"))?;
        // A tool's guess at the fuses lists one row twice.
        if row.is_some_and(|r| r != value) {
            return Err(format!("fuseset {n:02} is there twice, with different values"));
        }
        *row = Some(value);
    }
    let rows: Option<Vec<u64>> = rows.into_iter().collect();
    rows.and_then(|r| r.try_into().ok()).ok_or_else(|| "expected fusesets 00 through 11".into())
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
    fn listings_from_other_tools_are_read_the_same() {
        let rows = |f: &dyn Fn(usize) -> String| (0..12).map(f).collect::<String>();
        let xell = rows(&|i| format!("fuseset {i:02}: {:016x}\r\n", i)) + "\r\nYour CPU key : 00112233445566778899AABBCCDDEEFF\n";
        assert_eq!(parse(&xell).unwrap()[11], 11);
        assert_eq!(parse(&xell.replace("\r\n", " ")).unwrap()[11], 11, "pasted into one line");
        let noted = rows(&|i| format!("  FUSESET {i:02}: {:016X} (retail)\n", i * 16));
        assert_eq!(parse(&noted).unwrap()[11], 176);
        let guess = xell.clone() + "fuseset 02: 00000000000000F0 (allow cseq 2)\n";
        assert!(parse(&guess).is_err(), "one row twice");
        assert!(parse(&(xell + "fuseset 12: 0000000000000000")).is_err());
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
