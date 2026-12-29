//! Where the tiles, tabs and rows of the dashboard and the Guide are, and which of them
//! is selected, so that a mouse can work them.
//!
//! The console has no notion of a pointer, and where a program keeps its menus differs
//! from version to version. So this goes by what is drawn, and only looks on. Observed in
//! dashboard 17559:
//!
//! - Each part of a page is a draw of its own, without indices. Its corners are at fetch
//!   constant 95, and vertex constants 0 and 1 are the rows of a matrix from there to
//!   pixels.
//! - A tile is a fan of four corners. Around the selected tile goes a glow, a strip of 28.
//! - The tabs at the top are texts in one row, drawn from left to right. The selected one
//!   is in another font, and each font has a texture of its own.
//! - The row of a list has a line below and a line above, drawn in that order. The selected
//!   one has a fan of its size, and in the dashboard no lines.
//! - The Guide is a picture of its own, drawn in between those of what is behind it. Its
//!   panel and the blades beside that are strips of 25. Questions and the keyboard are
//!   made like it, without blades, in games as well.
//! - Every page of the dashboard starts with the same backdrop.

use std::sync::{Arc, Mutex, PoisonError};

use crate::gpu::reg;

/// A part of the picture, which goes from 0 to 1 across and down.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Area {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Area {
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Area {
        Area { left, top, right, bottom }
    }

    pub fn width(self) -> f32 {
        self.right - self.left
    }

    pub fn height(self) -> f32 {
        self.bottom - self.top
    }

    pub fn middle(self) -> [f32; 2] {
        [(self.left + self.right) / 2.0, (self.top + self.bottom) / 2.0]
    }

    pub fn contains(self, [x, y]: [f32; 2]) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }

    /// Whether no edge is further from the other's than this.
    pub fn near(self, b: Area, by: f32) -> bool {
        let edges = [self.left - b.left, self.top - b.top, self.right - b.right, self.bottom - b.bottom];
        edges.iter().all(|d| d.abs() < by)
    }
}

/// What can be chosen in a picture.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Page {
    /// Whether it is the dashboard's or the Guide's. If not, there is nothing else.
    pub menu: bool,
    /// Tiles, or the rows of a list. A tile can be there more than once, and so can parts
    /// of one, and the ground they are on.
    pub tiles: Vec<Area>,
    /// The selected tile or row. A glow reaches over its tile's edges.
    pub selected: Option<Area>,
    pub tabs: Vec<Area>,
    /// Which of the tabs is open.
    pub tab: Option<usize>,
    /// The blades left and right of the open one, if this is the Guide. The one next to it
    /// comes first.
    pub blades: Option<[Vec<Area>; 2]>,
    /// Where to press for the rows above and below those that a list shows.
    pub arrows: [Option<Area>; 2],
    /// Pictures since the start.
    pub number: u64,
}

/// The newest page, for whoever works the menus.
pub type Shown = Arc<Mutex<Page>>;

/// Looks at the draws, and keeps [`Shown`] up to date.
#[derive(Debug)]
pub struct Watch {
    shown: Shown,
    drawing: Drawing,
    number: u64,
    /// The console's swaps at the last picture of the Guide.
    guide: Option<u64>,
    /// How pages of the dashboard start.
    backdrop: Option<Area>,
}

/// What has been drawn of a picture so far, by its shape.
#[derive(Default, Debug)]
struct Drawing {
    fans: Vec<Area>,
    glow: Option<Area>,
    strips: Vec<Area>,
    /// Pictures and single letters.
    signs: Vec<Area>,
    /// The texts of one row with their fonts, and the longest row before.
    texts: Vec<(Area, u32)>,
    row: Vec<(Area, u32)>,
}

const FAN: u32 = 5;
const STRIP: u32 = 6;
const TRIANGLES: u32 = 4;
const QUADS: u32 = 13;

/// The shadow around the parts of the Guide.
const SHADOW: f32 = 0.016;
/// Swaps without a picture of the Guide until it is taken for closed.
const GONE: u64 = 4;

impl Watch {
    pub fn new(shown: Shown) -> Watch {
        // As dashboard 17559 has it, which can start with a page that has neither tabs nor a
        // list. That of another shows with the first page that has.
        let backdrop = Some(Area::new(-0.379, 0.0, 1.421, 1.0));
        Watch { shown, drawing: Drawing::default(), number: 0, guide: None, backdrop }
    }

    /// Look at a draw, given by its initiator and the state of the registers. `swaps` is
    /// how many pictures the console has shown.
    pub fn draw(&mut self, regs: &[u32], init: u32, swaps: u64, ram: &[u8]) {
        // The copy out of the embedded DRAM that ends a picture.
        if regs[reg::RB_MODECONTROL as usize] & 7 == 6 {
            return self.finish(swaps);
        }
        let (kind, from, count) = (init & 0x3F, init >> 6 & 3, init >> 16);
        if kind != QUADS {
            self.drawing.end_row();
        }
        // Most draws of games are given by indices or too large, and cost nothing here.
        if from != 2 || count > 512 {
            return;
        }
        let words = match (kind, count) {
            (FAN, 4) | (TRIANGLES, 6) => 2,
            (STRIP, 25 | 28) | (QUADS, _) => 4,
            _ => return,
        };
        let Some(area) = area(regs, count, words, ram) else { return };
        let d = &mut self.drawing;
        match (kind, count) {
            (FAN, _) => d.fans.push(area),
            (TRIANGLES, _) => d.signs.push(area),
            (STRIP, 28) => d.glow = Some(area),
            (STRIP, _) => d.strips.push(area),
            _ => {
                if count == 4 {
                    d.signs.push(area);
                }
                if !d.texts.last().is_some_and(|(b, _)| area.left > b.right && area.top < b.bottom && area.bottom > b.top) {
                    d.end_row();
                }
                d.texts.push((area, regs[TEXTURE + 1]));
            }
        }
    }

    fn finish(&mut self, swaps: u64) {
        let mut drawing = std::mem::take(&mut self.drawing);
        drawing.end_row();
        self.number += 1;
        let page = drawing.guide().inspect(|_| self.guide = Some(swaps)).or_else(|| {
            let page = drawing.dashboard(&mut self.backdrop);
            let covered = self.guide.is_some_and(|g| swaps.saturating_sub(g) < GONE);
            (!covered).then_some(page)
        });
        if let Some(page) = page {
            *self.shown.lock().unwrap_or_else(PoisonError::into_inner) = Page { number: self.number, ..page };
        }
    }
}

impl Drawing {
    fn end_row(&mut self) {
        let row = std::mem::take(&mut self.texts);
        if row.len() > self.row.len() {
            self.row = row;
        }
    }

    fn guide(&self) -> Option<Page> {
        let panel = *self.strips.iter().find(|a| a.width() > 0.4)?;
        // What shows of each, from the panel outwards.
        let side = |right: bool| {
            let is = |a: &&Area| a.width() < 0.2 && (a.middle()[0] > panel.middle()[0]) == right;
            let mut side: Vec<Area> = self.strips.iter().filter(is).copied().collect();
            side.sort_by(|a, b| if right { a.right.total_cmp(&b.right) } else { b.left.total_cmp(&a.left) });
            let mut edge = if right { panel.right - SHADOW } else { panel.left + SHADOW };
            for a in &mut side {
                let outer = if right { a.right - SHADOW } else { a.left + SHADOW };
                *a = Area::new(edge.min(outer), a.top + SHADOW, edge.max(outer), a.bottom - SHADOW);
                edge = outer;
            }
            side
        };
        let blades = Some([side(false), side(true)]);
        let page = if panel.width() > 0.8 { self.keyboard() } else { self.list() };
        Some(Page { menu: true, blades, ..page })
    }

    /// The keyboard has only its selected key as a shape, and always the same keys: four rows
    /// of ten, three large ones on either side, and two below.
    fn keyboard(&self) -> Page {
        let key = |left: f32, top: f32, width: f32, height: f32| Area::new(left, top, left + width, top + height);
        let mut keys = Vec::new();
        for row in 0..4 {
            keys.extend((0..10).map(|n| key(0.236 + 0.0532 * n as f32, 0.463 + 0.0563 * row as f32, 0.047, 0.047)));
        }
        for row in 0..3 {
            keys.extend([0.083, 0.771].map(|left| key(left, 0.461 + 0.1125 * row as f32, 0.143, 0.107)));
        }
        keys.extend([0.235, 0.5].map(|left| key(left, 0.743, 0.262, 0.05)));
        let selected = self.fans.iter().find(|a| keys.iter().any(|k| k.near(**a, 0.012))).copied();
        // One that is not known has none of them.
        Page { tiles: if selected.is_some() { keys } else { Vec::new() }, selected, ..Page::default() }
    }

    fn dashboard(self, backdrop: &mut Option<Area>) -> Page {
        // It is larger than the picture.
        let first = self.fans.first().copied().filter(|a| a.left <= 0.0 && a.top <= 0.0 && a.right >= 1.0 && a.bottom >= 1.0);
        let Some(first) = first else { return Page::default() };
        let list = self.list();
        let row = if self.row.len() >= 4 { &self.row[..] } else { &[] };
        let alone = |font: u32| row.iter().filter(|t| t.1 == font).count() == 1;
        let tab = row.iter().position(|t| alone(t.1));
        if tab.is_some() || list.selected.is_some() {
            *backdrop = Some(first);
        }
        if !backdrop.is_some_and(|b| b.near(first, 0.002)) {
            return Page::default();
        }
        if self.glow.is_none() && list.selected.is_some() {
            return Page { menu: true, ..list };
        }
        if let Some(people) = self.people().filter(|_| self.glow.is_none()) {
            return Page { menu: true, ..people };
        }
        Page { menu: true, tabs: row.iter().map(|t| t.0).collect(), tab, selected: self.glow, tiles: self.fans, ..Page::default() }
    }

    /// The people to sign in as. The selected one is larger, and that is all that shows it.
    fn people(&self) -> Option<Page> {
        let of_height = |from: f32, to: f32| self.signs.iter().filter(move |a| (from..to).contains(&a.height()) && a.width() < 0.6);
        // Each has their name on the right.
        let place = |a: &Area| Area::new(a.middle()[0] - 0.1, 0.25, a.middle()[0] + 0.2, 0.7);
        let selected = of_height(0.65, 0.75).map(place).next()?;
        let mut tiles: Vec<Area> = of_height(0.55, 0.65).map(place).collect();
        tiles.push(selected);
        (tiles.len() > 1).then_some(Page { tiles, selected: Some(selected), ..Page::default() })
    }

    /// The rows of a list.
    fn list(&self) -> Page {
        let lines: Vec<Area> = self.fans.iter().filter(|a| a.height() < 0.005 && a.width() > 0.03).copied().collect();
        let mut tiles: Vec<Area> = Vec::new();
        for pair in lines.windows(2) {
            let (below, above) = (pair[0], pair[1]);
            let row = Area { bottom: below.bottom, ..above };
            let level = (below.left - above.left).abs() < 0.002 && (below.right - above.right).abs() < 0.002;
            if level && (0.02..0.2).contains(&row.height()) && !tiles.contains(&row) {
                tiles.push(row);
            }
        }
        let same_size = |a: &Area, b: &Area| a.near(Area { top: a.top, bottom: a.top + b.height(), ..*b }, 0.01);
        let selected = self.fans.iter().find(|a| tiles.iter().any(|t| same_size(a, t))).copied();
        let Some(chosen) = selected else { return Page { tiles, ..Page::default() } };
        if !tiles.iter().any(|t| t.near(chosen, 0.01)) {
            tiles.push(chosen);
        }
        // The arrows are below the rows on the right, that up at 0.843 of the width and that
        // down at 0.890.
        let of_list = tiles.iter().filter(|t| (t.left - chosen.left).abs() < 0.01);
        let bottom = of_list.fold(chosen.bottom, |b, t| b.max(t.bottom));
        let arrow = |from: f32, to: f32| {
            let across = |part: f32| chosen.left + part * chosen.width();
            let place = Area::new(across(from), bottom, across(to), bottom + 0.08);
            self.signs.iter().any(|s| s.width() < 0.06 && place.contains(s.middle())).then_some(place)
        };
        Page { selected, arrows: [arrow(0.8, 0.866), arrow(0.866, 0.95)], tiles, ..Page::default() }
    }
}

const TEXTURE: usize = 0x4800;
const VERTICES: usize = TEXTURE + 2 * 95;
const MATRIX: usize = 0x4000;
/// Half the picture's width, and then half its height, which is negative.
const HALF_WIDTH: usize = 0x210F;
const HALF_HEIGHT: usize = 0x2111;

/// The part of the picture that a draw covers, if its corners take so many `words` each.
fn area(regs: &[u32], count: u32, words: u32, ram: &[u8]) -> Option<Area> {
    let float = |r: usize| f32::from_bits(regs[r]);
    // Where the corners are, and the size of that in words.
    let (from, size) = ((regs[VERTICES] & 0x1FFF_FFFC) as usize, regs[VERTICES + 1] >> 2 & 0xFF_FFFF);
    if size != count * words {
        return None;
    }
    let (mut width, mut height) = (2.0 * float(HALF_WIDTH).abs(), 2.0 * float(HALF_HEIGHT).abs());
    if (width - 852.0).abs() < 2.0 {
        // The Guide is drawn to this, but counts in these.
        (width, height) = (640.0, 480.0);
    }
    if width < 1.0 || height < 1.0 {
        return None;
    }
    let mut a = Area::new(f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for corner in ram.get(from..from + 4 * size as usize)?.chunks(4 * words as usize) {
        let read = |at: usize| f32::from_be_bytes([corner[at], corner[at + 1], corner[at + 2], corner[at + 3]]);
        let row = |r: usize| float(r) * read(0) + float(r + 1) * read(4) + float(r + 3);
        let (x, y) = (row(MATRIX) / width, row(MATRIX + 4) / height);
        a = Area::new(a.left.min(x), a.top.min(y), a.right.max(x), a.bottom.max(y));
    }
    [a.left, a.top, a.right, a.bottom].iter().all(|v| v.is_finite()).then_some(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BACKDROP: Area = Area::new(-0.379, 0.0, 1.421, 1.0);

    /// Draws as the console does, in places from 0 to 1.
    struct Screen {
        watch: Watch,
        shown: Shown,
        regs: Vec<u32>,
        ram: Vec<u8>,
        swaps: u64,
    }

    impl Screen {
        fn new() -> Screen {
            let shown = Shown::default();
            let mut s = Screen { watch: Watch::new(shown.clone()), shown, regs: vec![0; 0x5000], ram: vec![0; 0x1000], swaps: 0 };
            s.size(1280.0, 720.0, [1280.0, 720.0]);
            s
        }

        /// The size of the picture, and how far the corners count.
        fn size(&mut self, width: f32, height: f32, counts: [f32; 2]) {
            let regs = [(HALF_WIDTH, width / 2.0), (HALF_HEIGHT, -height / 2.0), (MATRIX, counts[0]), (MATRIX + 5, counts[1])];
            for (r, v) in regs {
                self.regs[r] = v.to_bits();
            }
        }

        fn draw(&mut self, kind: u32, count: u32, words: u32, a: Area) {
            for n in 0..count as usize {
                let corner = [[a.left, a.top], [a.right, a.top], [a.right, a.bottom], [a.left, a.bottom]][n % 4];
                for (i, v) in corner.into_iter().enumerate() {
                    let at = 0x100 + 4 * (n * words as usize + i);
                    self.ram[at..at + 4].copy_from_slice(&v.to_be_bytes());
                }
            }
            (self.regs[VERTICES], self.regs[VERTICES + 1]) = (0x100, (count * words) << 2);
            self.watch.draw(&self.regs, kind | 2 << 6 | count << 16, self.swaps, &self.ram);
        }

        fn fan(&mut self, a: Area) {
            self.draw(FAN, 4, 2, a);
        }

        fn text(&mut self, a: Area, font: u32) {
            self.regs[TEXTURE + 1] = font;
            self.draw(QUADS, 20, 4, a);
        }

        fn row(&mut self, a: Area) {
            self.fan(Area { top: a.bottom - 0.002, ..a });
            self.fan(Area { bottom: a.top + 0.002, ..a });
        }

        fn page(&mut self) -> Page {
            self.regs[reg::RB_MODECONTROL as usize] = 6;
            self.watch.draw(&self.regs, 0, self.swaps, &self.ram);
            self.regs[reg::RB_MODECONTROL as usize] = 4;
            self.swaps += 1;
            self.shown.lock().unwrap().clone()
        }

        fn home(&mut self) -> Page {
            self.fan(BACKDROP);
            for n in 0..5 {
                let left = 0.1 + 0.12 * n as f32;
                self.text(Area::new(left, 0.1, left + 0.1, 0.15), if n == 2 { 7 } else { 3 });
            }
            self.fan(Area::new(0.1, 0.2, 0.4, 0.5));
            self.fan(Area::new(0.5, 0.2, 0.8, 0.5));
            self.draw(STRIP, 28, 4, Area::new(0.49, 0.19, 0.81, 0.51));
            self.page()
        }

        fn guide(&mut self) -> Page {
            self.size(852.0, 480.0, [640.0, 480.0]);
            for (left, right) in [(0.2, 0.8), (0.14, 0.24), (0.76, 0.86), (0.76, 0.92)] {
                self.draw(STRIP, 25, 4, Area::new(left, 0.1, right, 0.9));
            }
            self.row(Area::new(0.21, 0.3, 0.79, 0.36));
            self.row(Area::new(0.21, 0.36, 0.79, 0.42));
            self.fan(Area::new(0.21, 0.36, 0.79, 0.42));
            let page = self.page();
            self.size(1280.0, 720.0, [1280.0, 720.0]);
            page
        }
    }

    fn at(a: Option<Area>, x: f32, y: f32) -> bool {
        a.is_some_and(|a| (a.middle()[0] - x).abs() < 0.01 && (a.middle()[1] - y).abs() < 0.01)
    }

    #[test]
    fn tiles_and_tabs_are_found_with_the_selected_ones() {
        let page = Screen::new().home();
        assert!(page.menu && page.blades.is_none());
        assert!(at(page.selected, 0.65, 0.35));
        assert!([0.25, 0.65].iter().all(|x| page.tiles.iter().any(|t| at(Some(*t), *x, 0.35))));
        assert_eq!((page.tabs.len(), page.tab), (5, Some(2)));
    }

    #[test]
    fn a_list_has_its_rows_and_only_the_arrows_that_show() {
        let mut s = Screen::new();
        s.fan(BACKDROP);
        s.row(Area::new(0.1, 0.2, 0.5, 0.26));
        s.row(Area::new(0.1, 0.32, 0.5, 0.38));
        s.fan(Area::new(0.1, 0.26, 0.5, 0.32));
        s.draw(TRIANGLES, 6, 2, Area::new(0.445, 0.4, 0.467, 0.43));
        let page = s.page();
        assert!(at(page.selected, 0.3, 0.29));
        assert!([0.23, 0.29, 0.35].iter().all(|y| page.tiles.iter().any(|t| at(Some(*t), 0.3, *y))));
        assert_eq!(page.arrows.map(|a| a.is_some()), [false, true]);
    }

    #[test]
    fn the_guide_goes_before_the_page_behind_it_until_it_is_gone() {
        let mut s = Screen::new();
        s.home();
        let guide = s.guide();
        assert!(at(guide.selected, 0.5, 0.39));
        assert_eq!(guide.blades.as_ref().map(|b| b.each_ref().map(Vec::len)), Some([1, 2]));
        assert_eq!(s.home(), guide);
        for _ in 0..GONE {
            s.home();
        }
        assert!(s.home().blades.is_none());
    }

    #[test]
    fn the_selected_key_tells_that_it_is_the_keyboard() {
        let mut s = Screen::new();
        s.size(852.0, 480.0, [640.0, 480.0]);
        s.draw(STRIP, 25, 4, Area::new(0.034, 0.104, 0.964, 0.879));
        s.fan(Area::new(0.236, 0.463, 0.283, 0.51));
        let page = s.page();
        assert!(at(page.selected, 0.26, 0.487));
        assert_eq!(page.tiles.len(), 48);
        s.draw(STRIP, 25, 4, Area::new(0.034, 0.104, 0.964, 0.879));
        assert_eq!(s.page().tiles, []);
    }

    #[test]
    fn the_largest_person_is_the_selected_one() {
        let mut s = Screen::new();
        s.fan(BACKDROP);
        s.draw(TRIANGLES, 6, 2, Area::new(-0.134, 0.076, 0.387, 0.771));
        s.draw(TRIANGLES, 6, 2, Area::new(0.302, 0.119, 0.567, 0.712));
        let page = s.page();
        assert_eq!(page.tiles.len(), 2);
        assert!(page.selected.is_some_and(|a| a.contains([0.13, 0.4]) && !a.contains([0.434, 0.4])));
    }

    #[test]
    fn a_game_is_no_menu_even_with_shapes_like_one() {
        let mut s = Screen::new();
        s.home();
        for ground in [Area::new(0.0, 0.0, 1.0, 1.0), Area::new(0.1, 0.1, 0.9, 0.9)] {
            s.fan(ground);
            s.fan(Area::new(0.1, 0.2, 0.4, 0.5));
            s.draw(STRIP, 28, 4, Area::new(0.09, 0.19, 0.41, 0.51));
            assert_eq!(Page { number: 0, ..s.page() }, Page::default());
        }
    }

    #[test]
    fn corners_outside_the_memory_are_left_out() {
        let mut s = Screen::new();
        s.ram.truncate(0x110);
        s.regs[VERTICES] = 0x100;
        s.regs[VERTICES + 1] = 8 << 2;
        s.watch.draw(&s.regs, FAN | 2 << 6 | 4 << 16, 0, &s.ram);
        assert!(s.watch.drawing.fans.is_empty());
    }
}
