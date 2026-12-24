//! What a hard drive holds, as a player thinks of it: games, saves, profiles.
//! The console keeps each as `Content/PROFILE/TITLE/KIND/FILE`, and the file
//! starts with the header that names it. A large one has the rest of its data
//! in a directory with `.data` after its name.

use std::io::Result;

use crate::fatx::{Item, Volume};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Kind {
    Game,
    AddOn,
    Update,
    Save,
    Profile,
    Other,
}

impl Kind {
    pub fn new(kind: u32) -> Kind {
        match kind {
            0x1 => Kind::Save,
            0x2 => Kind::AddOn,
            0xB_0000 => Kind::Update,
            0x1_0000 => Kind::Profile,
            0x1000 | 0x4000 | 0x5000 | 0x7000 | 0x8_0000 | 0xD_0000 | 0xE_0000 => Kind::Game,
            _ => Kind::Other,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Content {
    pub kind: Kind,
    /// What it is called, and the game it belongs to.
    pub name: String,
    pub game: String,
    pub title: u32,
    pub bytes: u64,
    /// From the root to the file.
    pub path: Vec<Item>,
}

const NAME: usize = 0x411;
const GAME: usize = 0x1691;
const HEADER: usize = GAME + 0x80;

fn text(b: &[u8]) -> String {
    let c = b.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).take_while(|&c| c != 0);
    char::decode_utf16(c).map(|c| c.unwrap_or('?')).collect::<String>().trim().into()
}

/// Bytes of everything under an item.
pub fn bytes(v: &mut Volume, item: &Item) -> Result<u64> {
    let inside = v.list(item)?;
    inside.iter().try_fold(item.size as u64, |n, i| Ok(n + bytes(v, i)?))
}

pub fn contents(v: &mut Volume) -> Result<Vec<Content>> {
    let mut out = Vec::new();
    let mut places: Vec<Vec<Item>> = v.root()?.into_iter().filter(|i| i.directory && i.name == "Content").map(|i| vec![i]).collect();
    for _ in ["profile", "title", "kind", "file"] {
        let mut next = Vec::new();
        for p in places {
            next.extend(v.list(p.last().unwrap())?.into_iter().map(|i| [&p[..], &[i]].concat()));
        }
        places = next;
    }
    for path in places.into_iter().filter(|p| !p[4].directory) {
        let mut h = Vec::new();
        v.copy(&path[4], HEADER as u32, &mut h, |_| ())?;
        if !matches!(h.get(..4), Some(b"CON " | b"LIVE" | b"PIRS")) || h.len() < HEADER {
            continue;
        }
        let word = |at: usize| u32::from_be_bytes(h[at..at + 4].try_into().unwrap());
        let data = v.list(&path[3])?.into_iter().find(|i| i.directory && i.name == format!("{}.data", path[4].name));
        let more = data.map_or(Ok(0), |d| bytes(v, &d))?;
        out.push(Content {
            kind: Kind::new(word(0x344)),
            name: text(&h[NAME..NAME + 0x100]),
            game: text(&h[GAME..HEADER]),
            title: word(0x360),
            bytes: path[4].size as u64 + more,
            path,
        });
    }
    out.sort_by(|a, b| (a.kind, &a.game, &a.name).cmp(&(b.kind, &b.game, &b.name)));
    Ok(out)
}
