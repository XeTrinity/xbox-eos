//! Xbox 360 NAND images: parsing, integrity checks and boot chain decryption.
//!
//! Everything here works on the user's own dump with the user's own keys.
//! No console keys are embedded anywhere in this project.

pub mod boot;
pub mod header;
pub mod image;
pub mod keys;
pub mod kv;

pub use boot::{Chain, Loader};
pub use header::NandHeader;
pub use image::NandImage;
pub use keys::Keys;
pub use kv::Keyvault;

/// A NAND image opened with whatever keys are available.
pub struct Nand {
    pub image: NandImage,
    pub header: NandHeader,
    pub keyvault: Option<Result<Keyvault, String>>,
    pub chain: Chain,
}

impl Nand {
    pub fn open(raw: Vec<u8>, keys: &Keys) -> Result<Self, String> {
        let image = NandImage::from_bytes(raw)?;
        let header = NandHeader::parse(&image)?;

        let keyvault = keys.cpu.as_ref().map(|cpu| {
            let len = if (0x1000..=0x10000).contains(&header.kv_length) { header.kv_length } else { 0x4000 };
            image
                .slice(header.kv_offset as usize, len as usize)
                .map(|enc| Keyvault::open(enc, cpu, keys.dvd.as_ref()))
        });

        let patch = (header.cf1_offset != 0 && (header.cf1_offset as usize) < image.data.len())
            .then_some(header.cf1_offset as usize)
            .or_else(|| {
                (header.sysupdate_offset != 0 && (header.sysupdate_offset as usize) < image.data.len())
                    .then_some(header.sysupdate_offset as usize)
            });
        let chain = boot::walk_chain(&image, header.cb_offset as usize, patch, keys.onebl.as_ref(), keys.cpu.as_ref());
        Ok(Nand { image, header, keyvault, chain })
    }
}

#[cfg(test)]
mod tests {
    //! A synthetic NAND built with made-up test keys: proves the parser,
    //! EDC, keyvault and chain decryption agree with each other. The
    //! real-format check is running it on an actual dump.
    use super::*;
    use crate::boot::{HEADER_LEN, derive};
    use crate::image::{PAGE, RAW_PAGE, SPARE, fix_edc};
    use xe_cpu::asm::*;

    const TEST_1BL: [u8; 16] = *b"test-1bl-key-000";
    const TEST_CPU: [u8; 16] = *b"test-cpu-key-111";
    const TEST_DVD: [u8; 16] = *b"test-dvd-key-222";

    fn loader(name: &[u8; 2], size: usize, salt_byte: u8) -> Vec<u8> {
        let mut l = vec![0u8; size];
        l[0..2].copy_from_slice(name);
        l[2..4].copy_from_slice(&1234u16.to_be_bytes());
        let entry = 0x40u32;
        l[8..12].copy_from_slice(&entry.to_be_bytes());
        l[12..16].copy_from_slice(&(size as u32).to_be_bytes());
        for b in &mut l[16..32] {
            *b = salt_byte;
        }
        // Plausible code at the entry point.
        let code = [lis(3, 0x200), ori(3, 3, 0x1000), mtspr(313, 3), li(4, 0), stw(4, 3, 0), addi(4, 4, 1), cmpwi(0, 4, 16), bne(0, -8), blr()];
        for (i, w) in code.iter().cycle().take(64).enumerate() {
            let o = entry as usize + 4 * i;
            if o + 4 <= size {
                l[o..o + 4].copy_from_slice(&w.to_be_bytes());
            }
        }
        l
    }

    fn encrypt(mut l: Vec<u8>, key: &[u8; 16]) -> Vec<u8> {
        xe_crypto::rc4(key, &mut l[HEADER_LEN..]);
        l
    }

    fn build_image() -> Vec<u8> {
        let mut img = vec![0u8; 0x4_0000];
        img[0] = 0xFF;
        img[1] = 0x4F;
        img[2..4].copy_from_slice(&1888u16.to_be_bytes());
        img[8..12].copy_from_slice(&0x8000u32.to_be_bytes());
        img[0x10..0x1A].copy_from_slice(b"(c) tests ");
        img[0x60..0x64].copy_from_slice(&0x4000u32.to_be_bytes());
        img[0x6C..0x70].copy_from_slice(&0x4000u32.to_be_bytes());

        // Keyvault.
        let mut kv = vec![0u8; 0x4000];
        kv[..0x10].copy_from_slice(b"kv-nonce-0123456");
        kv[0xB0..0xBC].copy_from_slice(b"012345678901");
        kv[0x100..0x110].copy_from_slice(&TEST_DVD);
        img[0x4000..0x8000].copy_from_slice(&kv::encrypt(&kv, &TEST_CPU));

        // CB (1BL key), CD (CB key + CPU key), back to back.
        let cb = loader(b"CB", 0x400, 0xA1);
        let cb_key = derive(&TEST_1BL, &[0xA1; 16], None);
        let cd = loader(b"CD", 0x300, 0xB2);
        let cd_key = derive(&cb_key, &[0xB2; 16], Some(&TEST_CPU));
        img[0x8000..0x8400].copy_from_slice(&encrypt(cb, &cb_key));
        img[0x8400..0x8700].copy_from_slice(&encrypt(cd, &cd_key));
        img
    }

    fn with_spare(data: &[u8]) -> Vec<u8> {
        let mut raw = Vec::new();
        for (p, page) in data.chunks(PAGE).enumerate() {
            let mut s = [0xFFu8; SPARE];
            let block = p / 32;
            s[0] = block as u8;
            s[1] = (block >> 8) as u8 & 0xF;
            s[0xC] = 0;
            fix_edc(page, &mut s);
            raw.extend_from_slice(page);
            raw.extend_from_slice(&s);
        }
        raw
    }

    fn keys(onebl: bool) -> Keys {
        Keys { cpu: Some(TEST_CPU), dvd: Some(TEST_DVD), onebl: onebl.then_some(TEST_1BL), rom_pubkey: None, security_value: None }
    }

    #[test]
    fn opens_plain_image() {
        let n = Nand::open(build_image(), &keys(true)).unwrap();
        assert!(!n.image.has_spare());
        assert_eq!(n.header.build, 1888);
        assert_eq!(n.header.kv_offset, 0x4000);
        let kv = n.keyvault.unwrap().unwrap();
        assert_eq!(kv.dvd_key_at, Some(0x100));
        assert_eq!(kv.serial().unwrap(), (0xB0, "012345678901".to_string()));
        let names: Vec<_> = n.chain.loaders.iter().map(|l| l.header.name()).collect();
        assert_eq!(names, ["CB", "CD"]);
        assert!(n.chain.loaders.iter().all(|l| l.decrypted.is_some()), "{:?}", n.chain.notes);
        assert_eq!(
            n.chain.loaders[1].key_source.as_ref().unwrap().to_string(),
            "HMAC-SHA1(CB#0 key, salt || CPU key)"
        );
    }

    #[test]
    fn opens_image_with_spare() {
        let raw = with_spare(&build_image());
        assert_eq!(raw.len() % RAW_PAGE, 0);
        let n = Nand::open(raw, &keys(true)).unwrap();
        assert!(n.image.has_spare());
        assert_eq!(n.image.layout, Some(image::SpareLayout::SmallBlock));
        let edc = n.image.check_edc().unwrap();
        assert!(edc.bad_pages.is_empty());
        assert!(n.chain.loaders.iter().all(|l| l.decrypted.is_some()));
    }

    #[test]
    fn wrong_or_missing_keys_are_reported() {
        let n = Nand::open(build_image(), &keys(false)).unwrap();
        assert!(n.chain.loaders.iter().all(|l| l.decrypted.is_none()));
        assert!(n.chain.notes.iter().any(|s| s.contains("no 1BL key")));

        let bad = Keys { cpu: Some([9; 16]), dvd: Some(TEST_DVD), onebl: Some(TEST_1BL), rom_pubkey: None, security_value: None };
        let n = Nand::open(build_image(), &bad).unwrap();
        let kv = n.keyvault.unwrap().unwrap();
        assert_eq!(kv.dvd_key_at, None, "wrong CPU key cannot reveal the DVD key");
        assert!(n.chain.loaders[0].decrypted.is_some(), "CB needs only the 1BL key");
        assert!(n.chain.loaders[1].decrypted.is_none(), "CD needs the right CPU key");
    }

    #[test]
    fn a_bogus_keyvault_length_is_survived() {
        let mut img = build_image();
        img[0x60..0x64].copy_from_slice(&1u32.to_be_bytes());
        let n = Nand::open(img, &keys(true)).unwrap();
        assert_eq!(n.keyvault.unwrap().unwrap().dvd_key_at, Some(0x100));
    }

    #[test]
    fn rejects_non_nand() {
        assert!(Nand::open(vec![0; 0x20000], &Keys::default()).is_err());
    }
}
