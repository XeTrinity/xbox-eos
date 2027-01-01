//! Xbox 360 NAND images: parsing, integrity checks and boot chain decryption.
//!
//! Everything here works on the user's own dump with the user's own keys.
//! No console keys are embedded anywhere in this project.

pub mod boot;
pub mod files;
pub mod header;
pub mod image;
pub mod keys;
pub mod kv;

pub use boot::{Chain, Loader};
use files::Files;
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
        Nand::of(NandImage::from_bytes(raw)?, keys)
    }

    pub fn of(image: NandImage, keys: &Keys) -> Result<Self, String> {
        let header = NandHeader::parse(&image)?;

        let keyvault = keys.cpu.as_ref().map(|cpu| {
            let len = if (0x1000..=0x10000).contains(&header.kv_length) { header.kv_length } else { 0x4000 };
            image.slice(header.kv_offset as usize, len as usize).map(|enc| Keyvault::open(enc, cpu, keys.dvd.as_ref()))
        });

        let patch = (header.cf1_offset != 0 && (header.cf1_offset as usize) < image.data.len())
            .then_some(header.cf1_offset as usize)
            .or_else(|| {
                (header.sysupdate_offset != 0 && (header.sysupdate_offset as usize) < image.data.len())
                    .then_some(header.sysupdate_offset as usize)
            });
        // Consoles have two slots. More would be a damaged header.
        let slots = if header.patch_slot_size == 0 { 1 } else { header.patch_slots.clamp(1, 4) as usize };
        let patches: Vec<usize> =
            patch.iter().flat_map(|p| (0..slots).map_while(|i| p.checked_add(i.checked_mul(header.patch_slot_size as usize)?))).collect();
        let chain = boot::walk_chain(&image, header.cb_offset as usize, &patches, keys.onebl.as_ref(), keys.cpu.as_ref());
        Ok(Nand { image, header, keyvault, chain })
    }

    /// For how many updates the console has burned a fuse: for all here, or all but
    /// the newest. The one in `secdata.bin` follows when the console starts with an
    /// update whose fuse is not burned yet. With one that is behind the fuses it
    /// takes no further updates (status 0xC0050012, observed with 16202).
    pub fn burned_updates(&self, cpu_key: &[u8; 16]) -> u8 {
        let newest = self.chain.newest_update();
        let secdata = Files::of(&self.image).ok().and_then(|f| f.read(&self.image, "secdata.bin"));
        let known = secdata.and_then(|d| files::secdata_updates(&d, cpu_key));
        if known.is_some_and(|k| k.checked_add(1) == Some(newest)) { newest - 1 } else { newest }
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
        let code =
            [lis(3, 0x200), ori(3, 3, 0x1000), mtspr(313, 3), li(4, 0), stw(4, 3, 0), addi(4, 4, 1), cmpwi(0, 4, 16), bne(0, -8), blr()];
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
        Keys { cpu: Some(TEST_CPU), dvd: Some(TEST_DVD), onebl: onebl.then_some(TEST_1BL), ..Keys::default() }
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
        assert_eq!(n.chain.loaders[1].key_source.as_ref().unwrap().to_string(), "HMAC-SHA1(CB#0 key, salt || CPU key)");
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

    /// Two update slots, as an updated console has them. The counter of each is
    /// in the encrypted part of its CF.
    fn build_updated_image() -> Vec<u8> {
        let mut img = build_image();
        img.resize(0x9_0000, 0);
        img[0xC..0x10].copy_from_slice(&0x7_0000u32.to_be_bytes());
        img[0x68..0x6A].copy_from_slice(&2u16.to_be_bytes());
        img[0x70..0x74].copy_from_slice(&0x1_0000u32.to_be_bytes());
        for (at, build, count) in [(0x7_0000, 1000u16, 3), (0x8_0000, 2000u16, 4)] {
            let mut cf = loader(b"CF", 0x500, 0);
            cf[2..4].copy_from_slice(&build.to_be_bytes());
            cf[8..12].copy_from_slice(&0x400u32.to_be_bytes());
            cf.copy_within(0x40..0x140, 0x400);
            cf[0x20..0x30].copy_from_slice(&[0xC3; 16]);
            cf[boot::CF_UPDATE_COUNT] = count;
            xe_crypto::rc4(&derive(&TEST_1BL, &[0xC3; 16], None), &mut cf[0x30..]);
            img[at..at + 0x500].copy_from_slice(&cf);
            let mut cg = loader(b"CG", 0x300, 0xD4);
            cg[2..4].copy_from_slice(&build.to_be_bytes());
            img[at + 0x500..at + 0x800].copy_from_slice(&encrypt(cg, b"not derived here"));
        }
        img
    }

    #[test]
    fn the_newest_update_starts() {
        let names = |l: Vec<&Loader>| l.iter().map(|l| format!("{} {}", l.header.name(), l.header.build)).collect::<Vec<_>>();
        let mut img = build_updated_image();
        let n = Nand::open(img.clone(), &keys(true)).unwrap();
        assert_eq!(names(n.chain.loaders.iter().collect()), ["CB 1234", "CD 1234", "CF 1000", "CG 1000", "CF 2000", "CG 2000"]);
        assert_eq!(names(n.chain.in_use()), ["CB 1234", "CD 1234", "CF 2000", "CG 2000"]);
        assert_eq!(Nand::open(img.clone(), &keys(false)).unwrap().chain.in_use().len(), 6, "no telling: name them all");

        let (a, b) = img[0x7_0000..].split_at_mut(0x1_0000);
        a.swap_with_slice(b);
        assert_eq!(names(Nand::open(img, &keys(true)).unwrap().chain.in_use()), ["CB 1234", "CD 1234", "CF 2000", "CG 2000"]);
    }

    #[test]
    fn the_loaders_say_what_fuses_they_expect() {
        let expects = |img, k: &Keys| {
            let n = Nand::open(img, k).unwrap();
            (n.chain.newest_update(), n.chain.newest_accepted())
        };
        let with = |mask: u16| {
            let mut img = build_updated_image();
            let mut cb = loader(b"CB", 0x400, 0xA1);
            cb[0x3B2..0x3B4].copy_from_slice(&mask.to_be_bytes());
            img[0x8000..0x8400].copy_from_slice(&encrypt(cb, &derive(&TEST_1BL, &[0xA1; 16], None)));
            img
        };
        assert_eq!(expects(with(0b1101), &keys(true)), (4, Some(4)));
        assert_eq!(expects(with(1), &keys(true)), (4, Some(1)));
        assert_eq!(expects(with(0), &keys(true)), (4, None), "a CB that does not look");
        assert_eq!(expects(with(1), &keys(false)), (0, None), "nothing can be decrypted");
        assert_eq!(expects(build_image(), &keys(true)).0, 0, "never updated");
    }

    #[test]
    fn a_bogus_slot_table_is_survived() {
        let mut img = build_updated_image();
        img[0x68..0x6A].copy_from_slice(&[0xFF; 2]);
        img[0x70..0x74].copy_from_slice(&[0xFF; 4]);
        assert_eq!(Nand::open(img, &keys(true)).unwrap().chain.loaders.len(), 4);
    }

    #[test]
    fn wrong_or_missing_keys_are_reported() {
        let n = Nand::open(build_image(), &keys(false)).unwrap();
        assert!(n.chain.loaders.iter().all(|l| l.decrypted.is_none()));
        assert!(n.chain.notes.iter().any(|s| s.contains("no 1BL key")));

        let bad = Keys { cpu: Some([9; 16]), dvd: Some(TEST_DVD), onebl: Some(TEST_1BL), ..Keys::default() };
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
