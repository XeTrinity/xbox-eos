//! The console's two big fonts. An update only has patches for them: whole they
//! are in the flash memory of every console. They come from a NAND dump if the
//! user has one, and otherwise another font of the update stands in.
//!
//! All as observed: a font begins with its signature. Behind that are the sizes
//! of what is signed, of the whole font, of the packed tables with what fills
//! them up, and of the unpacked ones. Then come the tables, as in a TrueType
//! font, and the letters. The table `xchk` has a SHA-1 of each page of letters.
//! In a patch, `xttf` has the signature of its font after two words.

use std::collections::BTreeMap;
use std::io::Read;
use std::ops::Range;

use crate::public_key;
use crate::update::Update;
use crate::xex::word;

type Files = BTreeMap<String, Vec<u8>>;

const PATCHED: [&str; 2] = ["xenonclatin.xtt", "xenonjklatin.xtt"];
/// The one that an update has whole: Latin letters, too, but Chinese ones where
/// the others have Japanese and Korean ones.
pub(crate) const STAND_IN: &str = "xenonsclatin.xtt";
/// What the name of a font has behind it for its patch on a console.
pub(crate) const INSTALLED_PATCH: &str = "p1";

const MAGIC: &[u8] = b"xttf";
const SIGNATURE: Range<usize> = 4..0x104;
const SIZE: usize = 0x108;
const PACKED_SIZE: usize = 0x10C;
const TABLES_SIZE: usize = 0x110;
const TABLES: usize = 0x118;
const PAGE: usize = 0x1000;
/// What a file in the flash memory starts at a multiple of.
const BLOCK: usize = 0x4000;

/// Give the console its fonts: those in the flash memory of a `dump`, or else
/// one in their place. Which of them are its own.
pub(crate) fn complete(files: &Files, flash: &mut Files, dump: Option<&[u8]>) -> [bool; 2] {
    PATCHED.map(|name| {
        let patch = flash.remove(&format!("{name}p"));
        let own = dump.zip(patch.as_ref()).and_then(|(dump, patch)| find(dump, patch));
        if let Some(patch) = patch {
            // The name it gets when the update is installed.
            flash.insert(format!("{name}{INSTALLED_PATCH}"), patch);
        }
        let is_own = own.is_some();
        match own {
            Some(font) => _ = flash.insert(name.to_owned(), font),
            None if !flash.contains_key(name) => stand_in(files, flash, name),
            None => {}
        }
        is_own
    })
}

/// Go on as a console that `had` these fonts of its own. False if one of them
/// is not here.
pub(crate) fn go_back(update: &mut Update, had: [bool; 2]) -> bool {
    for ((name, had), own) in PATCHED.into_iter().zip(had).zip(&mut update.own_fonts) {
        if !had && std::mem::take(own) {
            update.flash.remove(name);
            stand_in(&update.files, &mut update.flash, name);
        }
    }
    update.own_fonts == had
}

fn stand_in(files: &Files, flash: &mut Files, name: &str) {
    let Some(font) = files.get(STAND_IN) else { return };
    if let Some(patch) = flash.get_mut(&format!("{name}{INSTALLED_PATCH}"))
        && let Some(new) = patch_for(font, patch)
    {
        *patch = new;
    }
    flash.insert(name.to_owned(), font.clone());
}

/// The font that a patch is for, as Microsoft signed it. The patch names its
/// signature, so it is found in any kind of flash memory. In all dumps seen
/// its blocks follow each other.
fn find(dump: &[u8], patch: &Vec<u8>) -> Option<Vec<u8>> {
    let tables = unpack(patch)?;
    let signature = tables.get(named(&tables)?)?;
    let starts = (0..dump.len()).step_by(BLOCK);
    let mut starts = starts.filter(|&at| dump[at..].strip_prefix(MAGIC).is_some_and(|f| f.starts_with(signature)));
    starts.find_map(|at| whole(&dump[at..])).filter(|font| public_key::common([font, patch].into_iter()).is_some())
}

/// The font that `dump` starts with, if its letters are not damaged.
fn whole(dump: &[u8]) -> Option<Vec<u8>> {
    let font = dump.get(..word(dump, SIZE).ok()? as usize)?;
    let tables = unpack(font)?;
    let sums = tables.get(table(&tables, b"xchk")?)?.as_chunks::<20>().0;
    let pages = font.get(table(&tables, b"xglf")?)?.chunks(PAGE);
    pages.map(|page| xe_crypto::sha1(&[page])).eq(sums.iter().copied()).then(|| font.to_vec())
}

/// A patch, but for another font.
///
/// The system asks the kernel to check signatures, which does not. A program
/// that checks them itself takes the font, which is as Microsoft signed it, but
/// not the patch, and then has letters of another shape.
fn patch_for(font: &[u8], patch: &[u8]) -> Option<Vec<u8>> {
    let mut tables = unpack(patch)?;
    let named = named(&tables)?;
    tables.get_mut(named)?.copy_from_slice(font.get(SIGNATURE)?);
    let mut again = Vec::new();
    flate2::read::ZlibEncoder::new(&tables[..], flate2::Compression::best()).read_to_end(&mut again).ok()?;
    let mut out = patch.to_vec();
    let packed = out.get_mut(TABLES..)?.get_mut(..word(patch, PACKED_SIZE).ok()? as usize)?;
    packed.fill(0);
    packed.get_mut(..again.len())?.copy_from_slice(&again);
    Some(out)
}

fn unpack(font: &[u8]) -> Option<Vec<u8>> {
    let packed = font.get(TABLES..)?.get(..word(font, PACKED_SIZE).ok()? as usize)?;
    let size = word(font, TABLES_SIZE).ok()?;
    let mut tables = Vec::new();
    flate2::read::ZlibDecoder::new(packed).take(size as u64).read_to_end(&mut tables).ok()?;
    Some(tables)
}

/// Where a table is, from the start of the tables or, for the letters, of the
/// font.
fn table(tables: &[u8], name: &[u8; 4]) -> Option<Range<usize>> {
    let count = word(tables, 4).ok()? >> 16;
    let mut entries = (0..count as usize).map(|i| 12 + 16 * i);
    let entry = entries.find(|&at| tables.get(at..at + 4) == Some(name))?;
    let (start, size) = (word(tables, entry + 8).ok()? as usize, word(tables, entry + 12).ok()? as usize);
    Some(start..start.checked_add(size)?)
}

/// Where a patch has the signature of its font.
fn named(tables: &[u8]) -> Option<Range<usize>> {
    let start = table(tables, b"xttf")?.start.checked_add(8)?;
    Some(start..start.checked_add(SIGNATURE.len())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::public_key::tests::sign;

    const LETTERS: usize = 0x1000;
    const FONT: usize = LETTERS + 5 * PAGE;

    /// With `tables` by name, and letters behind them.
    fn font(tables: &[(&[u8; 4], &[u8])], letters: &[u8]) -> Vec<u8> {
        let words = |w: &[usize]| w.iter().flat_map(|&w| (w as u32).to_be_bytes()).collect::<Vec<u8>>();
        let count = tables.len() + 1;
        let mut head = words(&[0x1_0000, count << 16, 0]);
        let mut data: Vec<u8> = Vec::new();
        for (name, table) in tables {
            head.extend([&name[..], &words(&[0, 12 + 16 * count + data.len(), table.len()])].concat());
            data.extend(*table);
        }
        head.extend([b"xglf", &words(&[0, LETTERS, letters.len()])[..]].concat());
        head.extend(data);
        let mut packed = Vec::new();
        flate2::read::ZlibEncoder::new(&head[..], flate2::Compression::fast()).read_to_end(&mut packed).unwrap();
        let sizes = words(&[LETTERS - SIGNATURE.end, LETTERS + letters.len(), LETTERS - TABLES, head.len(), 0]);
        packed.resize(LETTERS - TABLES, 0);
        let mut font = [MAGIC, &[0; 0x100], &sizes, &packed, letters].concat();
        sign(&mut font);
        font
    }

    fn whole_font(filling: u8) -> Vec<u8> {
        let letters: Vec<u8> = (0..FONT - LETTERS).map(|i| (i / PAGE) as u8 ^ filling).collect();
        let sums: Vec<u8> = letters.chunks(PAGE).flat_map(|p| xe_crypto::sha1(&[p])).collect();
        font(&[(b"xchk", &sums)], &letters)
    }

    fn patch(of: &[u8]) -> Vec<u8> {
        font(&[(b"xttf", &[&[0; 8], &of[SIGNATURE]].concat())], b"new letters")
    }

    fn patched(of: &[Vec<u8>; 2]) -> Files {
        PATCHED.iter().zip(of).map(|(name, font)| (format!("{name}p"), patch(font))).collect()
    }

    /// A flash memory with both fonts, and where they are.
    fn dump(fonts: &[Vec<u8>; 2]) -> (Vec<u8>, [usize; 2]) {
        let mut dump = vec![0xFF; 16 * BLOCK];
        let places = [3 * BLOCK, 7 * BLOCK];
        for (font, at) in fonts.iter().zip(places) {
            dump[at..at + font.len()].copy_from_slice(font);
        }
        (dump, places)
    }

    #[test]
    fn a_patch_goes_with_the_font_that_stands_in() {
        let fonts = [whole_font(0x10), whole_font(0x20)];
        let (files, mut flash) = (Files::from([(STAND_IN.to_owned(), whole_font(0x30))]), patched(&fonts));
        let old = flash[&format!("{}p", PATCHED[0])].clone();
        assert_eq!(complete(&files, &mut flash, None), [false; 2]);
        assert_eq!(flash.len(), 4);
        assert_eq!(flash[PATCHED[0]], files[STAND_IN]);
        let new = &flash[&format!("{}p1", PATCHED[0])];
        assert_eq!((new.len(), &new[..TABLES], new.ends_with(b"new letters")), (old.len(), &old[..TABLES], true));
        let tables = unpack(new).unwrap();
        assert_eq!(tables[named(&tables).unwrap()], files[STAND_IN][SIGNATURE]);

        for end in 0..LETTERS {
            assert!(patch_for(&files[STAND_IN], &old[..end]).is_none());
        }
        assert!(patch_for(&files[STAND_IN][..0x20], &old).is_none());
    }

    #[test]
    fn the_fonts_of_a_nand_dump_are_used_with_the_patches_as_they_are() {
        let fonts = [whole_font(0x10), whole_font(0x20)];
        let (files, patches) = (Files::from([(STAND_IN.to_owned(), whole_font(0x30))]), patched(&fonts));
        let own = |dump: &[u8]| {
            let mut flash = patches.clone();
            let own = complete(&files, &mut flash, Some(dump));
            for ((name, font), own) in PATCHED.iter().zip(&fonts).zip(own) {
                assert_eq!(flash[*name], *if own { font } else { &files[STAND_IN] });
                assert_eq!(flash[&format!("{name}p1")] == patches[&format!("{name}p")], own);
            }
            own
        };
        let (whole, [_, second]) = dump(&fonts);
        assert_eq!(own(&whole), [true; 2]);

        // An older copy of which only the start is left.
        let mut older = whole.clone();
        older.copy_within(second..second + BLOCK, 0);
        assert_eq!(own(&older), [true; 2]);

        // The other one is still good.
        for at in [SIGNATURE.start, SIGNATURE.end, SIZE, PACKED_SIZE, TABLES_SIZE, TABLES + 9, LETTERS - 1, LETTERS, FONT - 1] {
            let mut damaged = whole.clone();
            damaged[second + at] ^= 0xFF;
            assert_eq!(own(&damaged), [true, false], "{at:#x}");
            assert_eq!(own(&whole[..second + at]), [true, false], "{at:#x}");
        }
        assert_eq!(own(&[]), [false; 2]);
    }

    #[test]
    fn a_console_can_go_back_to_the_fonts_it_had() {
        let fonts = [whole_font(0x10), whole_font(0x20)];
        let files = Files::from([(STAND_IN.to_owned(), whole_font(0x30))]);
        let with = |dump: Option<&[u8]>| {
            let mut flash = patched(&fonts);
            let own_fonts = complete(&files, &mut flash, dump);
            Update { files: files.clone(), flash, own_fonts, ..Update::default() }
        };
        let dump = dump(&fonts).0;
        let mut update = with(Some(&dump));
        assert!(go_back(&mut update, [true; 2]) && update.flash == with(Some(&dump)).flash);
        assert!(go_back(&mut update, [false; 2]) && update.flash == with(None).flash);
        assert!(!go_back(&mut update, [false, true]));

        // A package alone has no font that could stand in.
        let bare = |dump: Option<&[u8]>| {
            let mut flash = patched(&fonts);
            let own_fonts = complete(&Files::new(), &mut flash, dump);
            Update { flash, own_fonts, ..Update::default() }
        };
        let mut update = bare(Some(&dump));
        assert!(go_back(&mut update, [false; 2]) && update.flash == bare(None).flash);
    }
}
