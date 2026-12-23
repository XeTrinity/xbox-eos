//! A drawing of the controller that moves with the real one, and on which
//! each control can be picked.

use eframe::egui::{self, Align2, Color32, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};

use crate::input::{CONTROLS, Control, Controls, Does};
use crate::theme::{self, EMBER, INK, LINE, MUTED, NIGHT, RAISED, SUN};

const SIZE: egui::Vec2 = vec2(300.0, 182.0);
const LEFT_STICK: Pos2 = pos2(78.0, 72.0);
const RIGHT_STICK: Pos2 = pos2(186.0, 112.0);
const CROSS: Pos2 = pos2(114.0, 112.0);
const FACES: Pos2 = pos2(222.0, 72.0);
const TILT: f32 = 7.0;

/// Where a control is on the drawing.
fn place(c: &Control) -> Rect {
    let around = |at: Pos2, far: f32, size: f32, dx: f32, dy: f32| Rect::from_center_size(at + vec2(dx, dy) * far, vec2(size, size));
    let (dx, dy) = match c.id.rsplit('-').next().unwrap_or_default() {
        "up" => (0.0, -1.0),
        "down" => (0.0, 1.0),
        "left" => (-1.0, 0.0),
        "right" => (1.0, 0.0),
        _ => (0.0, 0.0),
    };
    match c.id {
        "a" => around(FACES, 18.0, 17.0, 0.0, 1.0),
        "b" => around(FACES, 18.0, 17.0, 1.0, 0.0),
        "x" => around(FACES, 18.0, 17.0, -1.0, 0.0),
        "y" => around(FACES, 18.0, 17.0, 0.0, -1.0),
        "up" | "down" | "left" | "right" => around(CROSS, 11.5, 11.0, dx, dy),
        "lt" => Rect::from_min_max(pos2(60.0, 2.0), pos2(98.0, 17.0)),
        "rt" => Rect::from_min_max(pos2(202.0, 2.0), pos2(240.0, 17.0)),
        "lb" => Rect::from_min_max(pos2(52.0, 21.0), pos2(108.0, 30.0)),
        "rb" => Rect::from_min_max(pos2(192.0, 21.0), pos2(248.0, 30.0)),
        "back" => around(pos2(130.0, 72.0), 0.0, 13.0, 0.0, 0.0),
        "start" => around(pos2(170.0, 72.0), 0.0, 13.0, 0.0, 0.0),
        "guide" => around(pos2(150.0, 64.0), 0.0, 22.0, 0.0, 0.0),
        "ls" => around(LEFT_STICK, 0.0, 18.0, 0.0, 0.0),
        "rs" => around(RIGHT_STICK, 0.0, 18.0, 0.0, 0.0),
        id if id.starts_with("left-") => around(LEFT_STICK, 16.5, 12.0, dx, dy),
        _ => around(RIGHT_STICK, 16.5, 12.0, dx, dy),
    }
}

/// Returns the control that was picked. `tell` says what stands for one.
pub fn show(ui: &mut Ui, now: &Controls, asking: Option<usize>, tell: impl Fn(&Control) -> String) -> Option<usize> {
    let k = (ui.available_width() / SIZE.x).min(1.7);
    let (all, _) = ui.allocate_exact_size(SIZE * k, Sense::hover());
    let pt = |p: Pos2| all.min + p.to_vec2() * k;
    let rc = |r: Rect| Rect::from_min_max(pt(r.min), pt(r.max));
    let p = ui.painter().clone();
    let held = |id: &str| CONTROLS.iter().find(|c| c.id == id).is_some_and(|c| c.held(now));
    let lit = |id: &str, off: Color32| if held(id) { SUN } else { off };

    for (id, value) in [("lt", now.triggers[0]), ("rt", now.triggers[1])] {
        let r = rc(CONTROLS.iter().find(|c| c.id == id).map(place).unwrap());
        p.rect_filled(r, 5.0 * k, RAISED);
        let filled = Rect::from_min_max(pos2(r.left(), r.bottom() - r.height() * value as f32 / 255.0), r.max);
        p.with_clip_rect(filled).rect_filled(r, 5.0 * k, SUN);
    }
    for id in ["lb", "rb"] {
        let r = CONTROLS.iter().find(|c| c.id == id).map(place).unwrap();
        p.rect_filled(rc(r), 4.0 * k, lit(id, LINE));
    }
    for side in [-1.0, 1.0] {
        // A shoulder and the end of a grip, with a band around both.
        let round = [(pos2(150.0 + side * 73.0, 78.0), 46.0), (pos2(150.0 + side * 104.0, 150.0), 26.0)];
        let outline = (0..72).map(|i| egui::Vec2::angled(i as f32 / 72.0 * std::f32::consts::TAU)).map(|n| {
            let far = |c: &(Pos2, f32)| c.0.to_vec2().dot(n) + c.1;
            let (c, r) = if far(&round[0]) > far(&round[1]) { round[0] } else { round[1] };
            pt(c + n * r)
        });
        p.add(Shape::convex_polygon(outline.collect(), RAISED, Stroke::NONE));
    }
    p.rect_filled(rc(Rect::from_min_max(pos2(74.0, 32.0), pos2(226.0, 134.0))), 14.0 * k, RAISED);

    for (at, x, y, click) in [(LEFT_STICK, 0, 1, "ls"), (RIGHT_STICK, 2, 3, "rs")] {
        p.circle_filled(pt(at), 21.0 * k, NIGHT);
        let push = vec2(now.sticks[x] as f32, -(now.sticks[y] as f32)) / 32767.0;
        let knob = pt(at + push * TILT);
        p.circle_filled(knob, 14.0 * k, if held(click) { SUN } else { LINE });
        p.circle_stroke(knob, 10.0 * k, Stroke::new(1.2 * k, if push.length() > 0.15 { SUN } else { MUTED.gamma_multiply(0.6) }));
    }
    p.circle_filled(pt(CROSS), 20.0 * k, NIGHT);
    for size in [vec2(11.0, 34.0), vec2(34.0, 11.0)] {
        p.rect_filled(rc(Rect::from_center_size(CROSS, size)), 2.5 * k, LINE);
    }
    for id in ["up", "down", "left", "right"] {
        if held(id) {
            p.rect_filled(rc(CONTROLS.iter().find(|c| c.id == id).map(place).unwrap()), 2.5 * k, SUN);
        }
    }
    for id in ["a", "b", "x", "y"] {
        let c = rc(CONTROLS.iter().find(|c| c.id == id).map(place).unwrap()).center();
        p.circle_filled(c, 8.5 * k, lit(id, NIGHT));
        p.text(c, Align2::CENTER_CENTER, id.to_uppercase(), theme::bold(10.0 * k), if held(id) { NIGHT } else { INK });
    }
    for (id, side) in [("back", -1.0), ("start", 1.0)] {
        let c = rc(CONTROLS.iter().find(|c| c.id == id).map(place).unwrap()).center();
        p.circle_filled(c, 6.0 * k, lit(id, NIGHT));
        let t = [vec2(2.6 * side, 0.0), vec2(-1.7 * side, -2.4), vec2(-1.7 * side, 2.4)].map(|v| c + v * k);
        p.add(Shape::convex_polygon(t.to_vec(), if held(id) { NIGHT } else { MUTED }, Stroke::NONE));
    }
    let c = pt(pos2(150.0, 64.0));
    p.circle_filled(c, 11.0 * k, lit("guide", NIGHT));
    let day = p.with_clip_rect(Rect::from_min_max(c - vec2(11.0, 11.0) * k, c + vec2(11.0, 2.5) * k));
    day.circle_filled(c + vec2(0.0, 2.5) * k, 5.0 * k, if held("guide") { NIGHT } else { SUN });
    p.line_segment([c + vec2(-7.5, 3.5) * k, c + vec2(7.5, 3.5) * k], Stroke::new(1.3 * k, if held("guide") { NIGHT } else { EMBER }));

    let mut picked = None;
    for (i, control) in CONTROLS.iter().enumerate() {
        let r = rc(place(control));
        let answer = ui.interact(r, ui.scope_id().with(control.id), Sense::click());
        let round = if matches!(control.does, Does::Trigger(_)) || matches!(control.id, "lb" | "rb") { 5.0 * k } else { r.width() / 2.0 };
        if asking == Some(i) {
            let beat = 0.6 + 0.4 * (ui.input(|i| i.time) * 5.0).sin() as f32;
            p.rect_stroke(r.expand(3.0), round + 3.0, Stroke::new(2.5, SUN.gamma_multiply(beat)), StrokeKind::Outside);
            ui.ctx().request_repaint();
        } else if answer.hovered() {
            p.rect_stroke(r.expand(1.0), round + 1.0, Stroke::new(1.5, INK), StrokeKind::Outside);
        }
        if answer.on_hover_text(tell(control)).clicked() {
            picked = Some(i);
        }
    }
    picked
}
