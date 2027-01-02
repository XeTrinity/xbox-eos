//! What is on a disc image: which game, whether the console can start it, and
//! why not.

use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use xe_kernel::xex::{Xex, header};
use xe_machine::disc::Disc;
use xe_machine::disc_volume::Volume;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    /// It can be started.
    Game,
    /// A game that cannot, and why.
    Unplayable(String),
    /// Something else that a console may read.
    Data,
}

/// A disc image in the library.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub path: PathBuf,
    pub bytes: u64,
    pub kind: Kind,
    pub title: String,
    /// Whether the title is only what the file is called.
    pub guessed: bool,
    pub title_id: Option<u32>,
    /// This disc and how many the game has, if it is more than one.
    pub disc: Option<[u8; 2]>,
    pub download: bool,
    /// A PNG the disc carries for itself.
    #[serde(with = "crate::seen::picture")]
    pub picture: Option<Vec<u8>>,
    /// Whether the same file would give this again. Not if its drive failed.
    pub certain: bool,
}

fn invalid(why: &str) -> Error {
    Error::new(ErrorKind::InvalidData, why)
}

/// Whether an error is about what is in a file, and not about getting at it.
fn in_the_file(e: &Error) -> bool {
    matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::UnexpectedEof)
}

fn be(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().unwrap()))
}

fn utf16(b: &[u8]) -> String {
    let units = b.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).take_while(|&c| c != 0);
    char::decode_utf16(units).map(|c| c.unwrap_or('?')).collect::<String>().trim().to_string()
}

/// The title's number, the disc's and how many discs there are.
fn execution(xex: &[u8]) -> Option<(u32, [u8; 2])> {
    const EXECUTION: u32 = 0x0004_0006;
    let count = (xex.get(..4)? == b"XEX2").then(|| be(xex, 0x14))??.min(256) as usize;
    let at = (0..count).find(|&i| be(xex, 0x18 + 8 * i) == Some(EXECUTION)).and_then(|i| be(xex, 0x1C + 8 * i))? as usize;
    let info = xex.get(at..at + 24)?;
    Some((be(info, 12)?, [info[18], info[19]]))
}

/// Whether a program is only for downloads. The media it may start from are at
/// 0x17C of its security information, says Xenia's `xex2_info.h`; what the bits
/// mean was observed on four discs and three downloads.
fn for_downloads(xex: &[u8]) -> bool {
    const DISC: u32 = 0x4;
    const DOWNLOAD: u32 = 0x1000;
    let media = || be(xex, (be(xex, 0x10)? as usize).checked_add(0x17C)?);
    media().is_some_and(|m| m & (DISC | DOWNLOAD) == DOWNLOAD)
}

/// Name and picture from the header of a package, which newer discs have in
/// a file called `nxeart` for the dashboard to show.
fn package_header(p: &[u8]) -> Option<(String, Option<Vec<u8>>)> {
    matches!(p.get(..4)?, b"LIVE" | b"PIRS" | b"CON ").then_some(())?;
    let title = Some(utf16(p.get(0x1691..0x1711)?)).filter(|t| !t.is_empty()).unwrap_or_else(|| utf16(&p[0x411..0x511]));
    let picture = |size: usize, at: usize| {
        let n = be(p, size)? as usize;
        p.get(at..at + n).filter(|d| n <= 0x4000 && d.starts_with(b"\x89PNG")).map(<[u8]>::to_vec)
    };
    Some((title, picture(0x1716, 0x571A).or_else(|| picture(0x1712, 0x171A))))
}

/// The name and picture of a running game, from the resource it has in the
/// console's memory.
pub fn find_resource(ram: &[u8], title_id: u32) -> Option<(String, Vec<u8>)> {
    ram.as_chunks::<0x1000>()
        .0
        .iter()
        .enumerate()
        .filter(|(_, page)| page.starts_with(b"XDBF"))
        .find_map(|(n, _)| resource(&ram[n * 0x1000..], title_id))
}

/// The name and picture a game has for itself, from its program on the disc. Of a large
/// one that takes a good part of a second. None if it has none. A program that cannot be
/// read is an error: the image may not be copied to its end yet.
pub fn look_inside(path: &Path) -> Result<Option<(String, Vec<u8>)>> {
    const LARGEST: usize = 256 << 20;
    let Some(mut v) = Volume::open(path)? else { return Ok(None) };
    let Some(at) = v.find("default.xex")? else { return Ok(None) };
    let program = Xex::parse(&v.read(at, LARGEST)?).map_err(|e| Error::new(ErrorKind::InvalidData, e))?;
    Ok(of_program(&program))
}

fn of_program(x: &Xex) -> Option<(String, Vec<u8>)> {
    let id = be(&x.header, (x.find(header::EXECUTION)? as usize).checked_add(12)?)?;
    let (at, _) = x.resource(&format!("{id:08X}"))?;
    resource(x.image.get(at.checked_sub(x.base)? as usize..)?, id)
}

fn resource(r: &[u8], title_id: u32) -> Option<(String, Vec<u8>)> {
    const ENTRY: usize = 18;
    const PICTURES: u16 = 2;
    const TEXTS: u16 = 3;
    const TITLE: u32 = 0x8000;
    const ENGLISH: u32 = 1;
    const HEADER: u32 = u32::from_be_bytes(*b"XTHD");
    let [room, count, free] = [be(r, 8)?, be(r, 12)?, be(r, 16)?].map(|n| n.min(0x1_0000) as usize);
    let data = r.get(24 + room * ENTRY + free * 8..)?;
    let entries: Vec<(u16, u32, &[u8])> = (0..count)
        .filter_map(|i| {
            let e = r.get(24 + i * ENTRY..)?.get(..ENTRY)?;
            let at = be(e, 10)? as usize;
            Some((u16::from_be_bytes([e[0], e[1]]), be(e, 6)?, data.get(at..at.checked_add(be(e, 14)? as usize)?)?))
        })
        .collect();
    entries.iter().find(|e| e.1 == HEADER && be(e.2, 12) == Some(title_id))?;
    let title = |text: &[u8]| {
        let mut rest = text.get(14..)?;
        while let [a, b, c, d, more @ ..] = rest {
            let (value, next) = more.split_at_checked(u16::from_be_bytes([*c, *d]) as usize)?;
            if u16::from_be_bytes([*a, *b]) as u32 == TITLE {
                return Some(String::from_utf8_lossy(value).trim_matches(['\0', ' ']).to_string());
            }
            rest = next;
        }
        None
    };
    let mut texts: Vec<_> = entries.iter().filter(|e| e.0 == TEXTS && e.2.starts_with(b"XSTR")).collect();
    texts.sort_by_key(|e| e.1 != ENGLISH);
    let name = texts.iter().find_map(|e| title(e.2)).filter(|t| !t.is_empty())?;
    let picture = entries.iter().find(|e| e.0 == PICTURES && e.1 == TITLE).map(|e| e.2.to_vec()).unwrap_or_default();
    Some((name, picture))
}

/// A title made from a file's name, without what dumping tools add to it.
fn from_name(path: &Path) -> String {
    tidy(&path.file_stem().unwrap_or_default().to_string_lossy())
}

fn tidy(name: &str) -> String {
    let name = name.replace(['_', '.'], " ");
    let mut out = String::new();
    let mut depth = 0;
    for c in name.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = (depth - 1).max(0),
            c if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if out.is_empty() { name } else { out }
}

impl Entry {
    pub fn read(path: &Path) -> Result<Entry> {
        let bytes = std::fs::metadata(path)?.len();
        let mut e = Entry {
            path: path.into(),
            bytes,
            kind: Kind::Data,
            title: from_name(path),
            guessed: true,
            title_id: None,
            disc: None,
            download: false,
            picture: None,
            certain: true,
        };
        // Whatever the machine would refuse, in its own words.
        let disc = Disc::open(path);
        let Some(mut v) = Volume::open(path)? else {
            return disc.map(|_| e);
        };
        if v.original_xbox() || v.find("default.xex")?.is_none() && v.find("default.xbe")?.is_some() {
            e.kind = Kind::Unplayable("This is a game for the first Xbox. Those have not been tried.".into());
            return Ok(e);
        }
        if let Some(at) = v.find("default.xex")?
            && let xex = v.read(at, 1 << 16)?
            && let Some((id, disc)) = execution(&xex)
        {
            e.title_id = Some(id);
            e.disc = Some(disc).filter(|d| d[1] > 1);
            e.download = for_downloads(&xex);
        }
        if let Some(at) = v.find("nxeart")?
            && let Some((title, picture)) = package_header(&v.read(at, 0x971A)?)
        {
            if !title.is_empty() {
                (e.title, e.guessed) = (title, false);
            }
            e.picture = picture;
        }
        e.certain = disc.as_ref().err().is_none_or(in_the_file);
        e.kind = match disc {
            Ok(d) if d.game.is_some() => Kind::Game,
            Ok(_) => Kind::Unplayable("There is no Xbox 360 program on this disc, or it is damaged.".into()),
            Err(why) => Kind::Unplayable(format!("{}.", capital(&why.to_string()))),
        };
        Ok(e)
    }

    pub(crate) fn name_by_folder(&mut self) {
        let file = self.path.file_stem().unwrap_or_default().to_string_lossy();
        let numbered = |id: u32| file.get(..8).is_some_and(|n| n.eq_ignore_ascii_case(&format!("{id:08X}")));
        if self.guessed
            && self.title_id.is_some_and(numbered)
            && let Some(folder) = self.path.parent().and_then(Path::file_name)
        {
            self.title = tidy(&folder.to_string_lossy());
        }
    }

    pub fn playable(&self) -> bool {
        self.kind == Kind::Game
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// The disc images in a folder and up to `depth` folders below it.
pub fn images(folder: &Path, depth: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut left = vec![(folder.to_path_buf(), depth)];
    while let Some((dir, depth)) = left.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for p in entries.flatten().map(|e| e.path()) {
            if p.is_dir() {
                if depth > 0 && !p.is_symlink() {
                    left.push((p, depth - 1));
                }
            } else if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("iso")) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// The error for a file that is no image at all.
pub fn unreadable(path: &Path, e: &Error) -> Entry {
    let why = if e.kind() == ErrorKind::UnexpectedEof { invalid("the image is cut off").to_string() } else { e.to_string() };
    Entry {
        path: path.into(),
        bytes: 0,
        kind: Kind::Unplayable(format!("{}.", capital(&why))),
        title: from_name(path),
        guessed: true,
        title_id: None,
        disc: None,
        download: false,
        picture: None,
        certain: in_the_file(e),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use xe_machine::disc::BLOCK;
    use xe_machine::disc_volume::MAGIC;

    fn entry(folder: &mut Vec<u8>, left: u16, right: u16, block: u32, size: u32, name: &str) -> u16 {
        let at = folder.len();
        folder.extend(left.to_le_bytes());
        folder.extend(right.to_le_bytes());
        folder.extend(block.to_le_bytes());
        folder.extend(size.to_le_bytes());
        folder.extend([0x80, name.len() as u8]);
        folder.extend(name.as_bytes());
        folder.resize(folder.len().next_multiple_of(4), 0xFF);
        (at / 4) as u16
    }

    pub(crate) fn image(base: usize, looped: bool) -> Vec<u8> {
        let mut folder = Vec::new();
        entry(&mut folder, 7, if looped { 0 } else { 14 }, 0, 0, "movie.bik");
        folder.resize(28, 0);
        entry(&mut folder, if looped { 7 } else { 0 }, 0, 34, 0x400, "Default.xex");
        folder.resize(56, 0);
        entry(&mut folder, 0, 0, 35, 0x971A, "nxeart");
        let mut xex = vec![0; 0x400];
        xex[..4].copy_from_slice(b"XEX2");
        for (at, word) in
            [(0x10, 0x200u32), (0x14, 2), (0x18, 0x103FF), (0x20, 0x40006), (0x24, 0x80), (0x8C, 0x1234_5678), (0x90, 0x0000_0102)]
        {
            xex[at..at + 4].copy_from_slice(&word.to_be_bytes());
        }
        let mut art = vec![0; 0x971A];
        art[..4].copy_from_slice(b"PIRS");
        for (i, c) in "A Game".encode_utf16().enumerate() {
            art[0x1691 + 2 * i..][..2].copy_from_slice(&c.to_be_bytes());
        }
        art[0x1712..0x1716].copy_from_slice(&8u32.to_be_bytes());
        art[0x171A..0x1722].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut out = vec![0; base + 64 * BLOCK];
        let mut put = |block: usize, data: &[u8]| out[base + block * BLOCK..][..data.len()].copy_from_slice(data);
        put(32, &[&MAGIC[..], &33u32.to_le_bytes(), &(folder.len() as u32).to_le_bytes()].concat());
        put(33, &folder);
        put(34, &xex);
        put(35, &art);
        out
    }

    fn read(name: &str, image: &[u8]) -> Entry {
        let path = std::env::temp_dir().join(format!("xe-boot-{}-{name}", std::process::id()));
        std::fs::write(&path, image).unwrap();
        let e = Entry::read(&path);
        std::fs::remove_file(&path).unwrap();
        e.unwrap()
    }

    #[test]
    fn a_game_is_named_by_its_disc() {
        let e = read("whole.iso", &image(0x208_0000, false));
        assert_eq!((e.title.as_str(), e.title_id, e.disc), ("A Game", Some(0x1234_5678), Some([1, 2])));
        assert_eq!(e.picture.unwrap().len(), 8);
        assert_eq!(e.kind, Kind::Game);
    }

    #[test]
    fn a_drive_that_fails_says_nothing_certain_about_a_disc() {
        let certain = |kind: ErrorKind| unreadable(Path::new("x.iso"), &kind.into()).certain;
        assert!(certain(ErrorKind::UnexpectedEof) && certain(ErrorKind::InvalidData));
        assert!(!certain(ErrorKind::NotFound) && !certain(ErrorKind::PermissionDenied) && !certain(ErrorKind::Other));
    }

    #[test]
    fn a_game_by_itself_a_damaged_one_and_other_discs_are_told_apart() {
        assert_eq!(read("part.iso", &image(0, false)).kind, Kind::Game);
        let mut damaged = image(0, false);
        damaged[34 * BLOCK..][..4].fill(0);
        assert!(matches!(read("damaged.iso", &damaged).kind, Kind::Unplayable(why) if why.contains("no Xbox 360 program")));
        assert_eq!(read("loop.iso", &image(0, true)).title_id, Some(0x1234_5678));
        assert_eq!(read("data.iso", &vec![0; 64 * BLOCK]).kind, Kind::Data);
    }

    #[test]
    fn a_program_for_downloads_is_told_from_one_for_discs() {
        let mut disc = image(0, false);
        for (media, download) in [(0x4u32, false), (0x1000, true), (0x1004, false), (0, false)] {
            disc[34 * BLOCK + 0x200 + 0x17C..][..4].copy_from_slice(&media.to_be_bytes());
            assert_eq!(read("media.iso", &disc).download, download, "{media:#x}");
        }
    }

    #[test]
    fn a_game_called_by_its_number_has_the_name_of_its_folder() {
        let name = |file: &str| {
            let mut e = unreadable(Path::new(file), &ErrorKind::NotFound.into());
            e.title_id = Some(0x1234_ABCD);
            e.name_by_folder();
            e.title
        };
        assert_eq!(name("Some_Game Vol. 2/1234abcd-00-11.iso"), "Some Game Vol 2");
        assert_eq!(name("Games/Other Game.iso"), "Other Game");
    }

    /// What game 0x1234_5678 has about itself in its program.
    fn about_itself() -> Vec<u8> {
        let text = |t: &str| [&b"XSTR\0\0\0\x01\0\0\0\0\0\x02"[..], &[0, 5, 0, 1, b'x', 0x80, 0, 0, t.len() as u8], t.as_bytes()].concat();
        let head = [&b"XTHD\0\0\0\x01\0\0\0\0"[..], &0x1234_5678u32.to_be_bytes()].concat();
        let parts =
            [(1u16, u32::from_be_bytes(*b"XTHD"), head), (2, 0x8000, b"\x89PNG".to_vec()), (3, 2, text("Un jeu")), (3, 1, text("A Game"))];
        let mut r = b"XDBF\0\x01\0\0\0\0\0\x08\0\0\0\x04\0\0\0\x01\0\0\0\0".to_vec();
        let mut data = Vec::<u8>::new();
        for (kind, id, d) in &parts {
            r.extend(kind.to_be_bytes());
            r.extend((*id as u64).to_be_bytes());
            r.extend((data.len() as u32).to_be_bytes());
            r.extend((d.len() as u32).to_be_bytes());
            data.extend(d);
        }
        r.resize(24 + 8 * 18 + 8, 0);
        r.extend(data);
        r
    }

    #[test]
    fn a_game_has_its_name_and_picture_in_its_program() {
        let mut x = Xex::default();
        x.base = 0x8200_0000;
        x.image = [vec![0; 0x123], about_itself()].concat();
        x.header = vec![0; 0x80];
        let words = [
            (0x14, 2),
            (0x18, 0x2FF),
            (0x1C, 0x30),
            (0x20, header::EXECUTION),
            (0x24, 0x50),
            (0x30, 20),
            (0x3C, 0x8200_0123),
            (0x40, 0x100),
            (0x5C, 0x1234_5678),
        ];
        for (at, word) in words {
            x.header[at..at + 4].copy_from_slice(&u32::to_be_bytes(word));
        }
        x.header[0x34..0x3C].copy_from_slice(b"12345678");
        assert_eq!(of_program(&x), Some(("A Game".into(), b"\x89PNG".to_vec())));
        x.header[0x3C..0x40].fill(0xFF);
        assert_eq!(of_program(&x), None, "outside of the program");
        x.header[0x3C..0x40].fill(0);
        assert_eq!(of_program(&x), None, "in front of it");
    }

    #[test]
    fn a_game_that_is_not_copied_to_its_end_is_not_one_without_a_picture() {
        let path = std::env::temp_dir().join(format!("xe-boot-{}-half.iso", std::process::id()));
        std::fs::write(&path, image(0, false)).unwrap();
        let found = look_inside(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(found.is_err());
    }

    #[test]
    fn a_running_game_is_recognised_by_its_number() {
        let r = about_itself();
        let mut ram = vec![0; 0x4000];
        ram[0x1000..0x1004].copy_from_slice(b"XDBF");
        ram[0x2000..0x2000 + r.len()].copy_from_slice(&r);
        assert_eq!(find_resource(&ram, 0x1234_5678), Some(("A Game".into(), b"\x89PNG".to_vec())));
        assert_eq!(find_resource(&ram, 1), None);
        for end in (0x2000..0x2000 + r.len()).step_by(7) {
            ram[end..].fill(0xFF);
            find_resource(&ram, 0x1234_5678);
        }
    }

    #[test]
    fn titles_from_file_names() {
        let t = |s: &str| from_name(Path::new(s));
        assert_eq!(t("D:/x/Some_Game (USA) (Disc 1) [v2].iso"), "Some Game");
        assert_eq!(t("(only).iso"), "(only)");
    }
}
