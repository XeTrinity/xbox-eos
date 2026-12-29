//! A pointer for the dashboard and the Guide. The console has none, so this presses the
//! d-pad until the selection is where the pointer is, and looks after each press at where
//! that has led (`xe_machine::menu`).

use xe_machine::menu::{Area, Page};
use xe_machine::pad;

/// Seconds the selection may take to answer a press.
const ANSWER: f64 = 0.35;
/// Presses without an answer, and presses in all, until it gives up. From one corner of the
/// keyboard to the other takes 14.
const FAILURES: u32 = 3;
const PRESSES: u32 = 20;
/// Seconds without a selection until there really is none. It goes for a moment while
/// pages change.
const NONE: f64 = 0.6;
/// Seconds between two presses for another tab, and until the last must have worked.
const NEXT: f64 = 0.12;
const TURNED: f64 = 0.7;
const TURNS: u32 = 3;
/// Seconds between two presses for another card or channel.
const CARD: f64 = 0.25;

#[derive(Default)]
pub struct Pointer {
    /// The pointer was moved, and the selection has not come to it yet.
    seeking: bool,
    click: Option<Click>,
    /// On the way to another tab or blade.
    turn: Option<Turn>,
    /// The button that brings a card to the selection, how often it still has to be pressed,
    /// and when it was last.
    lead: Option<(u16, u32, f64)>,
    /// When there was a selection last.
    seen: f64,
    /// When the last press was made, and where the selection was.
    pressed: Option<(f64, [f32; 2])>,
    failed: u32,
    presses: u32,
    last: Page,
    /// How many pictures nothing has moved for.
    still: u32,
    /// Whether a click here would do something.
    pub over: bool,
}

/// What to press once the selection is at `on`.
struct Click {
    on: Area,
    button: u16,
}

/// Going to another tab of the dashboard or blade of the Guide, which takes a press for
/// each one on the way. All are made without looking, which is quicker, and then it checks.
struct Turn {
    to: usize,
    /// Where the presses so far should have led.
    at: usize,
    pressed: f64,
    tries: u32,
}

/// How much of the shorter one the two have in common, from one end to the other.
fn shared(a: (f32, f32), b: (f32, f32)) -> f32 {
    (a.1.min(b.1) - a.0.max(b.0)) / (a.1 - a.0).min(b.1 - b.0)
}

/// Whether the two are the same tile, or one of them is a part of the other.
fn same(a: Area, b: Area) -> bool {
    a.contains(b.middle()) && b.contains(a.middle())
}

/// The tile at a place. The ground is none, and neither is a line. A tile has smaller parts
/// of its own, so the largest counts.
fn tile(page: &Page, at: [f32; 2]) -> Option<Area> {
    let size = |a: &Area| a.width() * a.height();
    let is_tile = |a: &&Area| (0.002..0.45).contains(&size(a)) && a.height() > 0.01 && a.contains(at);
    page.tiles.iter().filter(is_tile).max_by(|a, b| size(a).total_cmp(&size(b))).copied()
}

/// Which tab or blade is open. The Guide shows how many are left of it.
fn open(page: &Page) -> Option<usize> {
    page.blades.as_ref().map(|b| b[0].len()).or(page.tab)
}

/// The number of the tab or blade at a place, as [`open`] has it.
fn tab(page: &Page, at: [f32; 2]) -> Option<usize> {
    if let Some([left, right]) = &page.blades {
        let find = |side: &[Area]| side.iter().position(|a| a.contains(at));
        return find(left).map(|n| left.len() - 1 - n).or_else(|| find(right).map(|n| left.len() + 1 + n));
    }
    // With some room around the letters.
    page.tabs.iter().position(|a| Area::new(a.left - 0.015, a.top - 0.02, a.right + 0.015, a.bottom + 0.015).contains(at))
}

/// The arrow of a list at a place: the row next to it, and what leads on from there.
fn arrow(page: &Page, at: [f32; 2]) -> Option<Click> {
    let up = page.arrows.iter().position(|a| a.is_some_and(|a| a.contains(at)))? == 0;
    let chosen = page.selected?;
    let rows = page.tiles.iter().filter(|t| (t.left - chosen.left).abs() < 0.01);
    let on = if up { rows.min_by(|a, b| a.top.total_cmp(&b.top)) } else { rows.max_by(|a, b| a.top.total_cmp(&b.top)) };
    Some(Click { on: *on?, button: if up { pad::UP } else { pad::DOWN } })
}

impl Pointer {
    /// Leave the selection where it is: the user has pressed something, and it may lead to
    /// another page.
    pub fn forget(&mut self) {
        (self.seeking, self.click, self.turn, self.lead) = (false, None, None, None);
    }

    /// What to press now, if anything. `at` is the pointer in the picture, from 0 to 1.
    pub fn follow(&mut self, page: &Page, at: Option<[f32; 2]>, moved: bool, clicked: bool, now: f64) -> Option<u16> {
        if page.blades.is_some() != self.last.blades.is_some() {
            // The Guide came or went, and with it everything that was under the pointer.
            *self = Pointer { last: page.clone(), seen: now, ..Pointer::default() };
        }
        if page.number != self.last.number {
            let unmoved =
                page.tiles.len() == self.last.tiles.len() && page.tiles.iter().zip(&self.last.tiles).all(|(a, b)| a.near(*b, 0.003));
            self.still = if unmoved { self.still + 1 } else { 0 };
            self.last = page.clone();
        }
        if clicked {
            (self.turn, self.click, self.lead) = (None, None, None);
        }
        let tab = at.and_then(|p| tab(page, p));
        if let Some((to, from)) = tab.zip(open(page)).filter(|_| clicked) {
            self.turn = Some(Turn { to, at: from, pressed: f64::NEG_INFINITY, tries: 0 });
        }
        if tab.is_some() || self.turn.is_some() {
            self.over = tab.is_some();
            (self.seeking, self.click) = (false, None);
            return self.turn(page, now);
        }
        // These come to the selection. If pointing at one was enough, the next would be under
        // the pointer then, and they would never stop.
        let lead = at.and_then(|p| page.leads.iter().find(|l| l.0.contains(p)));
        if let Some((_, button, times)) = lead.filter(|_| clicked) {
            self.lead = Some((*button, *times, f64::NEG_INFINITY));
        }
        if lead.is_some() || self.lead.is_some() {
            self.over = lead.is_some();
            (self.seeking, self.click) = (false, None);
            let (button, times, last) = self.lead.as_mut()?;
            if now - *last < CARD {
                return None;
            }
            let button = *button;
            (*times, *last) = (*times - 1, now);
            if *times == 0 {
                self.lead = None;
            }
            return Some(button);
        }

        let arrow = at.and_then(|p| arrow(page, p));
        let under = at.and_then(|p| tile(page, p));
        self.over = arrow.is_some() || under.is_some();
        let Some(selected) = page.selected else {
            if now - self.seen < NONE {
                if clicked {
                    self.click = under.map(|on| Click { on, button: pad::A });
                    (self.seeking, self.failed, self.presses) = (true, 0, 0);
                }
                return None;
            }
            // A page that shows none, or none that can be seen: a click is for whatever it
            // is about. In the Guide it only means that the rows are not there yet.
            (self.seeking, self.click) = (false, None);
            return (clicked && at.is_some() && page.blades.is_none()).then_some(pad::A);
        };
        self.seen = now;
        if clicked {
            self.click = arrow.or(under.map(|on| Click { on, button: pad::A }));
        }
        if clicked || moved {
            (self.seeking, self.failed, self.presses) = (true, 0, 0);
        }
        if !self.seeking || self.still < 2 {
            // While a page slides, nothing is where it will be.
            return None;
        }
        let Some(target) = self.click.as_ref().map(|c| c.on).or(under) else {
            self.seeking = false;
            return None;
        };
        if target.right > 1.0 || target.left < 0.0 {
            // The edge of the next page. Without a click this would go on and on.
            self.seeking = false;
            return self.click.take().map(|_| if target.right > 1.0 { pad::RIGHT_BUMPER } else { pad::LEFT_BUMPER });
        }
        // A glow reaches over the tiles beside its own.
        let from = tile(page, selected.middle()).unwrap_or(selected);
        if same(from, target) {
            (self.seeking, self.pressed) = (false, None);
            return self.click.take().map(|c| c.button);
        }
        let place = from.middle();
        if let Some((when, was)) = self.pressed {
            let answered = (place[0] - was[0]).abs() + (place[1] - was[1]).abs() > 0.02;
            if !answered && now - when < ANSWER {
                return None;
            }
            self.failed = if answered { 0 } else { self.failed + 1 };
        }
        if self.failed >= FAILURES || self.presses >= PRESSES {
            (self.seeking, self.click, self.pressed) = (false, None, None);
            return None;
        }
        self.presses += 1;
        self.pressed = Some((now, place));
        // Along the row or column they share. A press that did nothing was missed, so it is
        // made again: another way could leave the page.
        let in_row = shared((from.top, from.bottom), (target.top, target.bottom)) > 0.3;
        let in_column = shared((from.left, from.right), (target.left, target.right)) > 0.3;
        let to = target.middle();
        Some(match (in_row || !in_column, to[0] > place[0], to[1] > place[1]) {
            (true, true, _) => pad::RIGHT,
            (true, false, _) => pad::LEFT,
            (false, _, true) => pad::DOWN,
            (false, _, false) => pad::UP,
        })
    }

    fn turn(&mut self, page: &Page, now: f64) -> Option<u16> {
        let turn = self.turn.as_mut()?;
        if turn.at == turn.to {
            if now - turn.pressed < TURNED {
                return None;
            }
            turn.at = open(page).unwrap_or(turn.to);
            turn.tries += 1;
            if turn.at == turn.to || turn.tries > TURNS {
                self.turn = None;
                return None;
            }
        }
        if now - turn.pressed < NEXT {
            return None;
        }
        turn.pressed = now;
        if turn.to > turn.at {
            turn.at += 1;
            Some(pad::RIGHT_BUMPER)
        } else {
            turn.at -= 1;
            Some(pad::LEFT_BUMPER)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTHING: [u16; 0] = [];

    /// A console that does what is pressed.
    struct Console {
        page: Page,
        /// The d-pad does nothing.
        stuck: bool,
        pressed: Vec<u16>,
        pointer: Pointer,
        now: f64,
    }

    impl Console {
        fn new(tiles: Vec<Area>) -> Console {
            let page = Page { menu: true, selected: Some(tiles[0]), tiles, ..Page::default() };
            Console { page, stuck: false, pressed: Vec::new(), pointer: Pointer::default(), now: 100.0 }
        }

        /// Three by three.
        fn tiles() -> Console {
            Console::new((0..9).map(|n| cell(0.1 + 0.25 * (n % 3) as f32, 0.2 + 0.25 * (n / 3) as f32)).collect())
        }

        fn list() -> Console {
            let row = |n| Area::new(0.1, 0.2 + 0.06 * n as f32, 0.5, 0.26 + 0.06 * n as f32);
            Console::new((0..5).map(row).collect())
        }

        /// Move there or click, and go on for some seconds.
        fn go(&mut self, at: [f32; 2], click: bool) -> Vec<u16> {
            for n in 0..240 {
                self.page.number += 1;
                self.now += 1.0 / 60.0;
                if let Some(b) = self.pointer.follow(&self.page, Some(at), n == 0, click && n == 0, self.now) {
                    self.press(b);
                }
            }
            std::mem::take(&mut self.pressed)
        }

        fn press(&mut self, button: u16) {
            self.pressed.push(button);
            let by = match button {
                pad::LEFT => [-0.25, 0.0],
                pad::RIGHT => [0.25, 0.0],
                pad::UP => [0.0, -0.25],
                pad::DOWN => [0.0, 0.25],
                _ => {
                    let last = self.page.tabs.len().max(1) - 1;
                    self.page.tab = self.page.tab.map(|t| match button {
                        pad::LEFT_BUMPER => t.saturating_sub(1),
                        pad::RIGHT_BUMPER => (t + 1).min(last),
                        _ => t,
                    });
                    return;
                }
            };
            let from = self.page.selected.unwrap().middle();
            let ahead = |t: &&Area| {
                let d = [t.middle()[0] - from[0], t.middle()[1] - from[1]];
                if by[0] == 0.0 { d[0].abs() < 0.01 && d[1] * by[1] > 0.0 } else { d[1].abs() < 0.01 && d[0] * by[0] > 0.0 }
            };
            let far = |t: &Area| (t.middle()[0] - from[0]).abs() + (t.middle()[1] - from[1]).abs();
            let next = self.page.tiles.iter().filter(ahead).min_by(|a, b| far(a).total_cmp(&far(b))).copied();
            if let Some(next) = next.filter(|_| !self.stuck) {
                self.page.selected = Some(next);
            }
        }
    }

    fn cell(left: f32, top: f32) -> Area {
        Area::new(left, top, left + 0.24, top + 0.24)
    }

    #[test]
    fn the_selection_comes_to_the_pointer_and_a_click_opens_it() {
        let mut c = Console::tiles();
        assert!(!c.go([0.7, 0.8], false).contains(&pad::A));
        assert_eq!(c.page.selected, Some(c.page.tiles[8]));
        assert_eq!(c.go([0.7, 0.8], true), [pad::A]);
    }

    #[test]
    fn a_click_opens_what_was_clicked_and_not_what_was_selected() {
        let mut c = Console::list();
        assert_eq!(c.go([0.3, 0.35], true), [pad::DOWN, pad::DOWN, pad::A]);
    }

    #[test]
    fn a_click_waits_for_a_selection_that_is_gone_for_a_moment() {
        let mut c = Console::list();
        c.go([0.3, 0.22], false);
        let selected = c.page.selected.take();
        assert_eq!(c.pointer.follow(&c.page, Some([0.3, 0.29]), false, true, c.now), None);
        c.page.selected = selected;
        assert_eq!(c.go([0.3, 0.29], false), [pad::DOWN, pad::A]);
    }

    #[test]
    fn a_click_reaches_the_far_end() {
        let row = |n| Area::new(0.1, 0.2 + 0.05 * n as f32, 0.5, 0.25 + 0.05 * n as f32);
        let mut c = Console::new((0..14).map(row).collect());
        assert_eq!(c.go([0.3, 0.875], true).last(), Some(&pad::A));
    }

    #[test]
    fn a_click_is_forgotten_once_the_pointer_goes_to_a_tab_or_a_card() {
        for page in [
            Page { tabs: vec![Area::new(0.1, 0.05, 0.3, 0.1)], tab: Some(0), ..Page::default() },
            Page { leads: vec![(Area::new(0.0, 0.0, 0.3, 0.15), pad::UP, 1)], ..Page::default() },
        ] {
            let mut c = Console::tiles();
            (c.page.tabs, c.page.tab, c.page.leads) = (page.tabs, page.tab, page.leads);
            c.pointer.follow(&c.page, Some([0.7, 0.8]), true, true, c.now);
            c.go([0.2, 0.08], false);
            assert!(!c.go([0.45, 0.3], false).contains(&pad::A));
        }
    }

    #[test]
    fn a_click_opens_nothing_if_the_selection_does_not_come() {
        let mut c = Console::tiles();
        c.stuck = true;
        let pressed = c.go([0.7, 0.3], true);
        assert!(!pressed.is_empty() && pressed.iter().all(|b| *b == pad::RIGHT), "{pressed:x?}");
        assert_eq!(c.go([0.7, 0.95], true), NOTHING);
    }

    #[test]
    fn a_click_on_a_tab_goes_there() {
        let mut c = Console::tiles();
        c.page.tabs = (0..5).map(|n| Area::new(0.1 + 0.15 * n as f32, 0.08, 0.2 + 0.15 * n as f32, 0.12)).collect();
        c.page.tab = Some(3);
        assert_eq!(c.go([0.3, 0.1], false), NOTHING);
        assert_eq!(c.go([0.3, 0.1], true), [pad::LEFT_BUMPER; 2]);
        assert_eq!(c.page.tab, Some(1));
    }

    #[test]
    fn a_click_on_a_blade_of_the_guide_goes_there() {
        let mut c = Console::list();
        let blade = |left: f32| Area::new(left, 0.1, left + 0.05, 0.9);
        c.page.blades = Some([vec![blade(0.05)], vec![blade(0.8), blade(0.85)]]);
        // The Guide has come. A page that was there before is no longer meant.
        c.go([0.3, 0.05], false);
        c.pointer.follow(&c.page, Some([0.87, 0.5]), false, true, c.now + 1.0);
        assert_eq!(c.pointer.turn.as_ref().map(|t| t.to), Some(3));
    }

    #[test]
    fn an_arrow_of_a_list_leads_on_from_its_last_row() {
        let mut c = Console::list();
        c.page.arrows = [None, Some(Area::new(0.45, 0.5, 0.49, 0.58))];
        assert_eq!(c.go([0.47, 0.54], true), [pad::DOWN; 5]);
    }

    #[test]
    fn cards_come_on_a_click_and_only_the_first_opens() {
        let mut c = Console::new(vec![Area::new(0.1, 0.3, 0.5, 0.7)]);
        c.page.leads = vec![(Area::new(0.8, 0.35, 1.0, 0.65), pad::RIGHT, 2)];
        assert_eq!(c.go([0.9, 0.5], false), NOTHING);
        assert_eq!(c.go([0.9, 0.5], true), [pad::RIGHT; 2]);
        assert_eq!(c.go([0.3, 0.5], true), [pad::A]);
    }

    #[test]
    fn the_edge_of_the_next_page_takes_a_click() {
        let mut c = Console::tiles();
        c.page.tiles.push(cell(0.92, 0.2));
        assert_eq!(c.go([0.95, 0.3], false), NOTHING);
        assert_eq!(c.go([0.95, 0.3], true), [pad::RIGHT_BUMPER]);
    }

    #[test]
    fn a_click_is_for_the_page_if_that_selects_nothing_but_not_in_the_guide() {
        let mut c = Console::tiles();
        c.page.selected = None;
        c.go([0.5, 0.5], false);
        assert_eq!(c.go([0.5, 0.5], true), [pad::A]);
        c.page.blades = Some([Vec::new(), Vec::new()]);
        c.go([0.5, 0.5], false);
        assert_eq!(c.go([0.5, 0.5], true), NOTHING);
    }
}
