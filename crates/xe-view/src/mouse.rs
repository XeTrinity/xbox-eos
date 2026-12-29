//! A mouse for the dashboard and the Guide, which only know a controller. Either the
//! selection comes to the pointer (`pointer.rs`), or the mouse pushes the left stick.
//!
//! In a game the mouse does nothing but open the Guide with its middle button.

use std::collections::VecDeque;

use eframe::egui::{Context, CursorGrab, CursorIcon, Event, Order, PointerButton, Pos2, Rect, Vec2, ViewportCommand, vec2};
use xe_boot::settings;
use xe_machine::menu::Page;
use xe_machine::pad;

use crate::bar;
use crate::input::Controls;
use crate::pointer::Pointer;

/// Seconds a press lasts, and the pause after it. The dashboard (17559) took every press at
/// 50 ms down and 33 ms up, and missed some at 33 and 33. It repeats a button that is down
/// for somewhere between 350 and 460 ms.
const DOWN: f64 = 0.06;
const UP: f64 = 0.06;
/// Seconds without a menu until there really is none. Between two pages can be a few
/// pictures that are not known.
const NONE: f64 = 1.0;
/// Counts of the mouse in a second that push the stick all the way, and how quickly it
/// follows.
const FULL: f32 = 600.0;
const QUICK: f32 = 20.0;

const BUTTONS: [(PointerButton, u16); 5] = [
    (PointerButton::Primary, pad::A),
    (PointerButton::Secondary, pad::B),
    (PointerButton::Middle, pad::GUIDE),
    (PointerButton::Extra1, pad::LEFT_BUMPER),
    (PointerButton::Extra2, pad::RIGHT_BUMPER),
];

pub struct Mouse {
    way: settings::Mouse,
    /// When there was a menu last.
    seen: f64,
    /// Whether the mouse works the menus now, and not the window.
    works: bool,
    /// The stick only: the user has clicked the picture, and the mouse stays in it.
    taken: bool,
    locked: bool,
    stick: Vec2,
    pointer: Pointer,
    presses: Presses,
    /// When each of the buttons went down for the console.
    since: [f64; BUTTONS.len()],
}

/// Presses that wait for their turn.
#[derive(Default)]
struct Presses {
    next: VecDeque<u16>,
    now: Option<(u16, f64)>,
    free: f64,
}

impl Presses {
    fn held(&mut self, now: f64) -> u16 {
        if self.now.is_some_and(|(_, since)| now - since >= DOWN) {
            (self.now, self.free) = (None, now + UP);
        }
        if self.now.is_none() && now >= self.free {
            self.now = self.next.pop_front().map(|b| (b, now));
        }
        self.now.map_or(0, |(b, _)| b)
    }
}

impl Mouse {
    pub fn new(way: settings::Mouse) -> Mouse {
        Mouse {
            way,
            seen: f64::NEG_INFINITY,
            works: false,
            taken: false,
            locked: false,
            stick: Vec2::ZERO,
            pointer: Pointer::default(),
            presses: Presses::default(),
            since: [f64::NEG_INFINITY; BUTTONS.len()],
        }
    }

    /// Whether the mouse is the console's here, and does not bring up the bar.
    pub fn works(&self, ctx: &Context) -> bool {
        self.works && (self.locked || ctx.pointer_latest_pos().is_none_or(below_bar))
    }

    /// Whether the pointer is to be seen even without the bar.
    pub fn points(&self) -> bool {
        self.works && self.way == settings::Mouse::Pointer
    }

    /// Add to the controls what the mouse does. `shown` is where the picture is, if it has
    /// the user's attention. True when the picture has just taken the mouse.
    pub fn read(&mut self, ctx: &Context, page: &Page, shown: Option<Rect>, c: &mut Controls) -> bool {
        if self.way == settings::Mouse::Off {
            return false;
        }
        let now = ctx.input(|i| i.time);
        let shown = shown.filter(|_| ctx.input(|i| i.focused));
        if page.menu {
            self.seen = now;
        }
        let menu = now - self.seen < NONE;
        // Not where something of the window lies over the picture.
        let free = |p: &Pos2| below_bar(*p) && ctx.layer_id_at(*p).is_none_or(|l| l.order == Order::Background);
        let click = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, .. } => Some(*pos),
                _ => None,
            })
        });
        let clicked = click.is_some();
        // The pointer can have gone on since the click.
        let at = click.or_else(|| ctx.pointer_latest_pos()).filter(free);
        let takes =
            self.way == settings::Mouse::Stick && !self.taken && clicked && menu && at.zip(shown).is_some_and(|(p, r)| r.contains(p));
        // Esc and the like only borrow it.
        self.taken = (self.taken || takes) && menu && ctx.input(|i| i.focused);
        let works = shown.is_some() && menu && (self.taken || self.way == settings::Mouse::Pointer);
        if works != self.works {
            self.works = works;
            (self.pointer, self.presses, self.stick) = Default::default();
        }
        self.lock(ctx, works && self.taken);
        self.buttons(ctx, shown.is_some() && (self.locked || at.is_some()), page.menu && !takes, now, c);
        if !works {
            return false;
        }
        if self.locked {
            ctx.set_cursor_icon(CursorIcon::None);
        }
        if !page.menu {
            // Either between two pages, or a game that has just begun or gone on.
            return takes;
        }
        if self.locked {
            self.push(ctx, c);
        } else {
            if c.buttons != 0 {
                self.pointer.forget();
                self.presses.next.clear();
            }
            let at = at.zip(shown).filter(|(p, r)| r.contains(*p)).map(|(p, r)| ((p - r.min) / r.size()).into());
            let moved = ctx.input(|i| i.pointer.delta() != Vec2::ZERO);
            self.presses.next.extend(self.pointer.follow(page, at, moved, clicked, now));
            if self.pointer.over && at.is_some() {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
        }
        c.buttons |= self.presses.held(now);
        // The console may draw nothing while it stands still.
        ctx.request_repaint_after(std::time::Duration::from_millis(8));
        takes
    }

    fn lock(&mut self, ctx: &Context, lock: bool) {
        if lock == self.locked {
            return;
        }
        self.locked = lock;
        let grab = |g| ctx.send_viewport_cmd(ViewportCommand::CursorGrab(g));
        if lock {
            // X11 cannot hold the pointer in place, only in the window. That will do, since
            // it is not to be seen.
            if cfg!(target_os = "linux") {
                grab(CursorGrab::Confined);
            }
            grab(CursorGrab::Locked);
        } else {
            grab(CursorGrab::None);
        }
    }

    /// Without `all` only the one for the Guide.
    fn buttons(&mut self, ctx: &Context, here: bool, all: bool, now: f64, c: &mut Controls) {
        for ((from, to), since) in BUTTONS.into_iter().zip(&mut self.since) {
            let ours = match from {
                PointerButton::Middle => true,
                // The pointer has its own idea of a left click.
                PointerButton::Primary => self.locked && all,
                _ => all,
            };
            let (pressed, down) = ctx.input(|i| (i.pointer.button_pressed(from), i.pointer.button_down(from)));
            if !(here && ours) {
                *since = f64::NEG_INFINITY;
            } else if pressed {
                *since = now;
            }
            // For as long as the user holds it, and long enough if that was short.
            if since.is_finite() && (down || now - *since < DOWN) {
                c.buttons |= to;
                ctx.request_repaint_after(std::time::Duration::from_millis(8));
            }
        }
    }

    fn push(&mut self, ctx: &Context, c: &mut Controls) {
        let (by, dt) = ctx.input(|i| (i.pointer.motion().unwrap_or_default(), i.stable_dt.clamp(0.001, 0.1)));
        let push = (by / dt / FULL).clamp(vec2(-1.0, -1.0), vec2(1.0, 1.0));
        self.stick += (push - self.stick) * (dt * QUICK).min(1.0);
        if self.stick.length() > 0.05 {
            c.sticks[0] = (self.stick.x * 32767.0) as i16;
            c.sticks[1] = (-self.stick.y * 32767.0) as i16;
        }
    }
}

/// The bar comes for a pointer that is where it will be.
fn below_bar(p: Pos2) -> bool {
    p.y > bar::HEIGHT
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Area, Id, RawInput, pos2};
    use xe_machine::menu;

    use super::*;

    struct Desk {
        ctx: Context,
        mouse: Mouse,
        page: Page,
        /// Something of the window lies over the middle of the picture.
        message: bool,
        now: f64,
    }

    impl Desk {
        fn new(way: settings::Mouse, menu: bool) -> Desk {
            let page = Page { menu, ..Page::default() };
            Desk { ctx: Context::default(), mouse: Mouse::new(way), page, message: false, now: 10.0 }
        }

        fn read(&mut self, events: Vec<Event>) -> Controls {
            self.now += 0.02;
            self.page.number += 1;
            let raw = RawInput { time: Some(self.now), events, focused: true, ..Default::default() };
            let mut c = Controls::default();
            let picture = Rect::from_min_max(pos2(0.0, 0.0), pos2(1000.0, 600.0));
            let _ = self.ctx.run_ui(raw, |ui| {
                self.mouse.read(ui.ctx(), &self.page, Some(picture), &mut c);
                if self.message {
                    Area::new(Id::unique("message"))
                        .fixed_pos(pos2(400.0, 200.0))
                        .show(ui.ctx(), |ui| ui.allocate_space(vec2(200.0, 200.0)));
                }
            });
            c
        }

        /// Everything that was pressed in the second after a click.
        fn click(&mut self, button: PointerButton) -> u16 {
            let pos = pos2(500.0, 300.0);
            let mut pressed = self.read(vec![Event::PointerMoved(pos), self::button(pos, button, true)]).buttons;
            pressed |= self.read(vec![self::button(pos, button, false)]).buttons;
            (0..50).fold(pressed, |all, _| all | self.read(Vec::new()).buttons)
        }
    }

    fn push() -> Vec<Event> {
        vec![Event::MouseMoved(vec2(50.0, 0.0))]
    }

    /// Two tiles, the left one selected, and the middles of both in the window.
    fn tiles() -> (Desk, [Pos2; 2]) {
        let mut d = Desk::new(settings::Mouse::Pointer, true);
        d.page.tiles = [0.1, 0.6].map(|x| menu::Area::new(x, 0.2, x + 0.3, 0.6)).to_vec();
        d.page.selected = Some(d.page.tiles[0]);
        d.read(Vec::new());
        (d, [pos2(250.0, 240.0), pos2(750.0, 240.0)])
    }

    fn button(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
        Event::PointerButton { pos, button, pressed, modifiers: Default::default() }
    }

    #[test]
    fn a_click_counts_where_it_was_made() {
        let (mut d, [here, there]) = tiles();
        d.read(vec![Event::PointerMoved(here), button(here, PointerButton::Primary, true), Event::PointerMoved(there)]);
        d.read(vec![button(there, PointerButton::Primary, false)]);
        assert_eq!((0..50).map(|_| d.read(Vec::new()).buttons).find(|b| *b != 0), Some(pad::A));
    }

    #[test]
    fn a_click_is_forgotten_once_another_button_is_pressed() {
        let (mut d, [_, there]) = tiles();
        d.read(vec![Event::PointerMoved(there), button(there, PointerButton::Primary, true)]);
        d.read(vec![button(there, PointerButton::Primary, false)]);
        assert_eq!((0..3).fold(0, |all, _| all | d.read(Vec::new()).buttons), pad::RIGHT);
        d.read(vec![button(there, PointerButton::Extra2, true)]);
        d.read(vec![button(there, PointerButton::Extra2, false)]);
        d.page.selected = Some(d.page.tiles[1]);
        assert_eq!((0..50).fold(0, |all, _| all | d.read(Vec::new()).buttons) & pad::A, 0);
    }

    #[test]
    fn a_mouse_that_is_off_presses_nothing() {
        let mut d = Desk::new(settings::Mouse::Off, true);
        assert_eq!([PointerButton::Primary, PointerButton::Secondary, PointerButton::Middle].map(|b| d.click(b)), [0; 3]);
        assert!(!d.mouse.works(&d.ctx));
    }

    #[test]
    fn in_a_game_the_mouse_only_opens_the_guide() {
        for way in [settings::Mouse::Pointer, settings::Mouse::Stick] {
            let mut d = Desk::new(way, false);
            let buttons = [PointerButton::Primary, PointerButton::Secondary, PointerButton::Middle].map(|b| d.click(b));
            assert_eq!(buttons, [0, 0, pad::GUIDE]);
            assert_eq!(d.read(push()), Controls::default());
            assert!(!d.mouse.works(&d.ctx));
        }
    }

    #[test]
    fn a_game_gets_nothing_right_after_the_guide_either() {
        for way in [settings::Mouse::Pointer, settings::Mouse::Stick] {
            let mut d = Desk::new(way, true);
            d.click(PointerButton::Primary);
            d.page.menu = false;
            assert_eq!([PointerButton::Secondary, PointerButton::Primary].map(|b| d.click(b)), [0; 2]);
            d.page.menu = true;
            d.click(PointerButton::Primary);
            d.page.menu = false;
            assert_eq!(d.read(push()), Controls::default());
        }
    }

    #[test]
    fn a_click_on_a_message_is_not_for_the_console() {
        let mut d = Desk::new(settings::Mouse::Pointer, true);
        d.message = true;
        // It is only measured at first, and then shown.
        d.read(Vec::new());
        d.read(Vec::new());
        assert_eq!([PointerButton::Primary, PointerButton::Secondary].map(|b| d.click(b)), [0; 2]);
    }

    #[test]
    fn right_goes_back_with_the_pointer() {
        let mut d = Desk::new(settings::Mouse::Pointer, true);
        d.read(Vec::new());
        assert_eq!(d.click(PointerButton::Secondary), pad::B);
        assert!(d.mouse.points());
    }

    #[test]
    fn the_stick_moves_after_a_click_which_is_not_for_the_console() {
        let mut d = Desk::new(settings::Mouse::Stick, true);
        assert_eq!(d.read(push()), Controls::default());
        assert_eq!(d.click(PointerButton::Secondary), pad::B);
        assert_eq!(d.click(PointerButton::Primary), 0);
        assert!(d.read(push()).sticks[0] > 0);
        assert_eq!(d.click(PointerButton::Primary), pad::A);
        d.page.menu = false;
        d.click(PointerButton::Primary);
        assert_eq!(d.read(push()), Controls::default());
    }
}
