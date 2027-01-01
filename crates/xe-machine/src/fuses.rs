//! eFuse rows. The console's own are not used, except for the CPU key in them:
//! the emulator makes rows that suit what is in the flash. A real console
//! refuses programs older than its fuses; one with rows from here starts them.

/// A slim console for sale has these in rows 0 and 1 (Free60, "Fusesets"; the same
/// on a Trinity and two Coronas). Row 1 is the kind of console.
const RETAIL_SLIM: [u64; 2] = [0xC0FF_FFFF_FFFF_FFFF, 0x0F0F_0F0F_0F0F_F0F0];

/// Rows for a console with this CPU key, whose CB accepts digit `accepted` of row 2
/// (counted from 1) as the last one burned, and with this many `updates` burned.
pub fn make(cpu_key: &[u8; 16], accepted: u8, updates: u8) -> [u64; 12] {
    let mut rows = [0; 12];
    rows[..2].copy_from_slice(&RETAIL_SLIM);
    rows[2] = digit(accepted.clamp(1, 16) - 1);
    let (a, b) = cpu_key.split_at(8);
    let [a, b] = [a, b].map(|h| u64::from_be_bytes(h.try_into().unwrap()));
    rows[3..7].copy_from_slice(&[a, a, b, b]);
    for n in 0..updates.min(5 * 16) {
        rows[7 + n as usize / 16] |= digit(n % 16);
    }
    rows
}

/// A burned digit, counted from the first.
fn digit(n: u8) -> u64 {
    0xF << (60 - 4 * n)
}

/// Reads a J-Runner / XeLL style `fuseset NN: HEX` listing.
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
    fn made_rows_are_laid_out_as_on_a_console() {
        let key = std::array::from_fn(|i| i as u8);
        let rows = make(&key, 4, 17);
        assert_eq!(cpu_key(&rows), key);
        assert_eq!([rows[4], rows[6]], [rows[3], rows[5]]);
        assert_eq!(rows[2], 0x000F_0000_0000_0000);
        assert_eq!(rows[7..], [!0, 0xF << 60, 0, 0, 0]);
        assert_eq!(make(&key, 1, 0)[7..], [0; 5]);
        assert_eq!(make(&key, 1, 3)[7], 0xFFF0_0000_0000_0000);
        assert_eq!(make(&key, 0, 255)[7..], [!0; 5], "a damaged count");
    }
}
