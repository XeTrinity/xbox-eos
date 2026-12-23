//! How the app looks: the hour before sunrise. The window is night, the
//! horizon at its foot is the console, and light there means it is on.

use eframe::egui::{
    self, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Mesh, Painter, Pos2, Rect, Response, RichText, Sense, Shape, Stroke,
    StrokeKind, TextStyle, Ui, epaint, pos2, vec2,
};

pub const NIGHT: Color32 = Color32::from_rgb(0x0F, 0x12, 0x18);
pub const PANEL: Color32 = Color32::from_rgb(0x17, 0x1C, 0x25);
pub const RAISED: Color32 = Color32::from_rgb(0x20, 0x27, 0x33);
pub const LINE: Color32 = Color32::from_rgb(0x30, 0x39, 0x48);
pub const INK: Color32 = Color32::from_rgb(0xF0, 0xE9, 0xDE);
pub const MUTED: Color32 = Color32::from_rgb(0xA2, 0xAA, 0xB6);
pub const SUN: Color32 = Color32::from_rgb(0xFF, 0xB4, 0x5E);
pub const EMBER: Color32 = Color32::from_rgb(0xF0, 0x6A, 0x45);
pub const GOOD: Color32 = Color32::from_rgb(0x8F, 0xCB, 0xA8);
pub const BAD: Color32 = Color32::from_rgb(0xFF, 0x82, 0x6E);

pub fn title(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("title".into()))
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let bundled: [(&str, &[u8]); 3] = [
        ("barlow", include_bytes!("../fonts/Barlow-Regular.ttf")),
        ("barlow-bold", include_bytes!("../fonts/Barlow-SemiBold.ttf")),
        ("barlow-title", include_bytes!("../fonts/BarlowCondensed-SemiBold.ttf")),
    ];
    let usual = fonts.families[&FontFamily::Proportional].clone();
    for ((name, data), family) in
        bundled.into_iter().zip([FontFamily::Proportional, FontFamily::Name("bold".into()), FontFamily::Name("title".into())])
    {
        fonts.font_data.insert(name.into(), FontData::from_static(data).into());
        fonts.families.insert(family, [vec![name.to_string()], usual.clone()].concat());
    }
    ctx.set_fonts(fonts);

    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Body, FontId::proportional(16.0)),
            (TextStyle::Button, FontId::proportional(16.0)),
            (TextStyle::Small, FontId::proportional(14.0)),
            (TextStyle::Heading, title(32.0)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        s.spacing.item_spacing = vec2(10.0, 8.0);
        s.spacing.button_padding = vec2(14.0, 7.0);
        s.spacing.interact_size.y = 32.0;
        s.spacing.menu_margin = egui::Margin::same(8);
        s.spacing.scroll = egui::style::ScrollStyle::solid();
        s.interaction.selectable_labels = false;
        let v = &mut s.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = NIGHT;
        v.window_fill = PANEL;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.window_corner_radius = 12.into();
        v.menu_corner_radius = 10.into();
        v.extreme_bg_color = NIGHT;
        v.faint_bg_color = PANEL;
        v.override_text_color = None;
        v.selection.bg_fill = EMBER.gamma_multiply(0.45);
        v.selection.stroke = Stroke::new(1.0, SUN);
        v.hyperlink_color = SUN;
        v.warn_fg_color = SUN;
        v.error_fg_color = BAD;
        let w = &mut v.widgets;
        for (w, fill, line, ink) in [
            (&mut w.noninteractive, PANEL, LINE, INK),
            (&mut w.inactive, RAISED, Color32::TRANSPARENT, INK),
            (&mut w.hovered, LINE, Color32::TRANSPARENT, INK),
            (&mut w.active, LINE, SUN, INK),
            (&mut w.open, LINE, Color32::TRANSPARENT, INK),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, line);
            w.fg_stroke = Stroke::new(1.0, ink);
            w.corner_radius = 8.into();
            w.expansion = 0.0;
        }
        // Tracks, boxes and dots, which lie on the ground of a button.
        w.inactive.bg_fill = Color32::from_rgb(0x3A, 0x45, 0x57);
        w.hovered.bg_fill = Color32::from_rgb(0x4A, 0x57, 0x6C);
        w.noninteractive.fg_stroke.color = INK;
    });
}

pub fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text).color(MUTED)
}

pub fn small(text: impl Into<String>) -> RichText {
    RichText::new(text).size(14.0).color(MUTED)
}

/// The one button on a page that does what the page is for.
pub fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).font(bold(16.0)).color(NIGHT)).fill(SUN).min_size(vec2(0.0, 38.0))
}

/// A part of a page that stands out from its ground.
pub fn sheet<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(PANEL)
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(18, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let c = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
    Color32::from_rgba_premultiplied(c(a.r(), b.r()), c(a.g(), b.g()), c(a.b(), b.b()), c(a.a(), b.a()))
}

/// The sky over a horizon at the foot of `rect`. `light` goes from 0, night,
/// to 1, the moment the sun is up.
pub fn sky(p: &Painter, rect: Rect, light: f32) {
    let glow = |c: Color32, a: f32| c.gamma_multiply(a * light);
    let stops = [
        (0.0, Color32::TRANSPARENT),
        (0.45, glow(Color32::from_rgb(0x3A, 0x4A, 0x6B), 0.35)),
        (0.78, glow(Color32::from_rgb(0x9C, 0x4B, 0x55), 0.45)),
        (0.94, glow(EMBER, 0.55)),
        (1.0, glow(SUN, 0.75)),
    ];
    // Brighter in the middle, where the sun is.
    const COLUMNS: usize = 24;
    let mut mesh = Mesh::default();
    for &(y, c) in &stops {
        for i in 0..=COLUMNS {
            let x = i as f32 / COLUMNS as f32;
            let near = (-((x - 0.5) * 2.6).powi(2)).exp();
            let at = pos2(rect.left() + rect.width() * x, rect.top() + rect.height() * y);
            mesh.colored_vertex(at, c.gamma_multiply(0.25 + 0.75 * near));
        }
    }
    let row = COLUMNS as u32 + 1;
    for y in 0..stops.len() as u32 - 1 {
        for x in 0..COLUMNS as u32 {
            let a = y * row + x;
            mesh.add_triangle(a, a + 1, a + row);
            mesh.add_triangle(a + 1, a + row, a + row + 1);
        }
    }
    p.add(mesh);
}

/// The sun, `up` of it over the horizon at `y`.
pub fn sun(p: &Painter, x: f32, y: f32, radius: f32, up: f32) {
    let p = p.with_clip_rect(p.clip_rect().intersect(Rect::everything_above(y)));
    let c = pos2(x, y + radius * (1.0 - 2.0 * up.clamp(0.0, 1.0)));
    for i in 0..6 {
        let r = radius * (1.12 + 0.17 * i as f32);
        p.circle_filled(c, r, SUN.gamma_multiply(0.035 * (0.3 + up)));
    }
    p.circle_filled(c, radius, mix(EMBER, SUN, 0.35 + 0.65 * up));
}

/// The line between the page and the console. `light` as for [`sky`].
pub fn horizon(p: &Painter, rect: Rect, light: f32) {
    const COLUMNS: usize = 32;
    let mut mesh = Mesh::default();
    for i in 0..=COLUMNS {
        let x = i as f32 / COLUMNS as f32;
        let near = (-((x - 0.5) * 2.2).powi(2)).exp();
        let c = mix(LINE, mix(EMBER, SUN, near), light * (0.35 + 0.65 * near));
        for y in [rect.top(), rect.bottom()] {
            mesh.colored_vertex(pos2(rect.left() + rect.width() * x, y), c);
        }
        if i > 0 {
            let a = 2 * i as u32;
            mesh.add_triangle(a - 2, a - 1, a);
            mesh.add_triangle(a - 1, a, a + 1);
        }
    }
    p.add(mesh);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Power,
    Play,
    Pause,
    Restart,
    Eject,
    Disc,
    Drive,
    Pad,
    Sound,
    Silent,
    Save,
    Load,
    Full,
    Folder,
    File,
    Check,
    Cross,
    Dash,
    Back,
    More,
    Warning,
    Plus,
}

pub fn icon(p: &Painter, at: Rect, icon: Icon, color: Color32) {
    let k = at.width().min(at.height()) / 24.0;
    let o = at.center() - vec2(12.0, 12.0) * k;
    let pt = |x: f32, y: f32| o + vec2(x, y) * k;
    let pen = Stroke::new((1.8 * k).max(1.2), color);
    let line = |points: &[(f32, f32)]| {
        p.add(Shape::line(points.iter().map(|&(x, y)| pt(x, y)).collect(), pen));
    };
    let ring = |x: f32, y: f32, r: f32| {
        p.circle_stroke(pt(x, y), r * k, pen);
    };
    let area = |points: &[(f32, f32)]| {
        p.add(Shape::convex_polygon(points.iter().map(|&(x, y)| pt(x, y)).collect(), color, Stroke::NONE));
    };
    let arc = |x: f32, y: f32, r: f32, from: f32, to: f32| {
        let points = (0..=20).map(|i| (from + (to - from) * i as f32 / 20.0).to_radians()).map(|a| pt(x + r * a.cos(), y + r * a.sin()));
        p.add(Shape::line(points.collect(), pen));
    };
    let frame = |x0: f32, y0: f32, x1: f32, y1: f32, r: f32| {
        p.rect_stroke(Rect::from_min_max(pt(x0, y0), pt(x1, y1)), r * k, pen, StrokeKind::Middle);
    };
    match icon {
        Icon::Power => {
            arc(12.0, 13.0, 7.5, -55.0, 235.0);
            line(&[(12.0, 3.5), (12.0, 11.5)]);
        }
        Icon::Play => area(&[(7.0, 4.5), (19.5, 12.0), (7.0, 19.5)]),
        Icon::Pause => {
            area(&[(6.5, 5.0), (10.0, 5.0), (10.0, 19.0), (6.5, 19.0)]);
            area(&[(14.0, 5.0), (17.5, 5.0), (17.5, 19.0), (14.0, 19.0)]);
        }
        Icon::Restart => {
            arc(12.0, 12.5, 7.0, -40.0, 230.0);
            line(&[(17.8, 3.6), (17.6, 8.2), (13.0, 8.0)]);
        }
        Icon::Eject => {
            area(&[(12.0, 5.0), (19.0, 13.0), (5.0, 13.0)]);
            line(&[(5.0, 17.5), (19.0, 17.5)]);
        }
        Icon::Disc => {
            ring(12.0, 12.0, 8.5);
            ring(12.0, 12.0, 2.2);
        }
        Icon::Drive => {
            frame(4.0, 5.0, 20.0, 19.0, 2.5);
            line(&[(4.0, 14.0), (20.0, 14.0)]);
            p.circle_filled(pt(16.5, 16.5), 1.1 * k, color);
        }
        Icon::Pad => {
            line(&[(7.5, 7.0), (16.5, 7.0), (19.0, 9.0), (21.0, 16.0), (19.5, 18.5), (17.5, 18.0), (15.0, 15.0), (9.0, 15.0), (6.5, 18.0), (4.5, 18.5), (3.0, 16.0), (5.0, 9.0), (7.5, 7.0)]);
            line(&[(8.5, 9.5), (8.5, 12.5)]);
            line(&[(7.0, 11.0), (10.0, 11.0)]);
            p.circle_filled(pt(15.5, 11.0), 1.2 * k, color);
        }
        Icon::Sound | Icon::Silent => {
            line(&[(4.0, 9.5), (7.5, 9.5), (12.0, 5.5), (12.0, 18.5), (7.5, 14.5), (4.0, 14.5), (4.0, 9.5)]);
            if icon == Icon::Sound {
                arc(12.0, 12.0, 4.5, -45.0, 45.0);
                arc(12.0, 12.0, 8.0, -45.0, 45.0);
            } else {
                line(&[(15.5, 9.5), (20.5, 14.5)]);
                line(&[(20.5, 9.5), (15.5, 14.5)]);
            }
        }
        Icon::Save | Icon::Load => {
            line(&[(4.5, 14.5), (4.5, 19.0), (19.5, 19.0), (19.5, 14.5)]);
            line(&[(12.0, 4.0), (12.0, 14.5)]);
            let (tip, wing) = if icon == Icon::Save { (14.5, 10.0) } else { (4.0, 8.5) };
            line(&[(7.5, wing), (12.0, tip), (16.5, wing)]);
        }
        Icon::Full => {
            for (x, y, dx, dy) in [(4.5, 4.5, 1.0, 1.0), (19.5, 4.5, -1.0, 1.0), (4.5, 19.5, 1.0, -1.0), (19.5, 19.5, -1.0, -1.0)] {
                line(&[(x + 5.0 * dx, y), (x, y), (x, y + 5.0 * dy)]);
            }
        }
        Icon::Folder => line(&[(3.5, 18.5), (3.5, 5.5), (9.5, 5.5), (11.5, 8.0), (20.5, 8.0), (20.5, 18.5), (3.5, 18.5)]),
        Icon::File => {
            line(&[(6.0, 3.5), (14.0, 3.5), (18.5, 8.0), (18.5, 20.5), (6.0, 20.5), (6.0, 3.5)]);
            line(&[(14.0, 3.5), (14.0, 8.0), (18.5, 8.0)]);
        }
        Icon::Check => line(&[(5.0, 12.5), (10.0, 17.5), (19.5, 7.0)]),
        Icon::Cross => {
            line(&[(6.5, 6.5), (17.5, 17.5)]);
            line(&[(17.5, 6.5), (6.5, 17.5)]);
        }
        Icon::Dash => line(&[(8.0, 12.0), (16.0, 12.0)]),
        Icon::Back => line(&[(14.5, 5.0), (8.0, 12.0), (14.5, 19.0)]),
        Icon::More => {
            for x in [5.5, 12.0, 18.5] {
                p.circle_filled(pt(x, 12.0), 1.7 * k, color);
            }
        }
        Icon::Warning => {
            line(&[(12.0, 4.0), (21.0, 19.5), (3.0, 19.5), (12.0, 4.0)]);
            line(&[(12.0, 10.0), (12.0, 14.0)]);
            p.circle_filled(pt(12.0, 16.8), 1.1 * k, color);
        }
        Icon::Plus => {
            line(&[(12.0, 5.0), (12.0, 19.0)]);
            line(&[(5.0, 12.0), (19.0, 12.0)]);
        }
    }
}

/// An icon among text.
pub fn glyph(ui: &mut Ui, which: Icon, size: f32, color: Color32) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    icon(ui.painter(), rect, which, color);
    r
}

/// A round button with an icon; `name` is told on hover and to screen
/// readers.
pub fn tool(ui: &mut Ui, which: Icon, name: &str, enabled: bool) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, r) = ui.allocate_exact_size(vec2(36.0, 36.0), sense);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    if enabled && (r.hovered() || r.has_focus()) {
        ui.painter().circle_filled(rect.center(), 18.0, LINE);
    }
    let color = if !enabled { LINE } else if r.is_pointer_button_down_on() { SUN } else { INK };
    icon(ui.painter(), rect.shrink(8.0), which, color);
    r.on_hover_text(name)
}

/// Text in one line that ends in "…" when it does not fit; the whole is told
/// on hover then.
pub fn clipped(ui: &mut Ui, text: impl Into<egui::WidgetText>) -> Response {
    ui.add(egui::Label::new(text).truncate())
}

/// A size as drives and files have it on the box.
pub fn bytes(n: u64) -> String {
    match n as f64 {
        n if n >= 99.5e9 => format!("{:.0} GB", n / 1e9),
        n if n >= 1e9 => format!("{:.1} GB", n / 1e9),
        n if n >= 1e6 => format!("{:.0} MB", n / 1e6),
        n if n >= 1e3 => format!("{:.0} KB", n / 1e3),
        n => format!("{n} bytes"),
    }
}

/// Text painted into a place, cut to `width`. Returns where it ended up.
pub fn paint_text(p: &Painter, at: Pos2, anchor: Align2, text: &str, font: FontId, color: Color32, width: f32) -> Rect {
    let mut job = epaint::text::LayoutJob::simple_singleline(text.into(), font, color);
    job.wrap = epaint::text::TextWrapping::truncate_at_width(width.max(0.0));
    let galley = p.layout_job(job);
    let rect = anchor.anchor_size(at, galley.size());
    p.galley(rect.min, galley, color);
    rect
}

/// The app's own mark, a sun on the horizon, for the window and the task bar.
pub fn mark() -> egui::IconData {
    const N: usize = 64;
    let mut rgba = Vec::with_capacity(4 * N * N);
    for i in 0..N * N {
        let (x, y) = ((i % N) as f32 + 0.5 - 32.0, (i / N) as f32 + 0.5 - 32.0);
        let round = |r: f32, dx: f32, dy: f32| (r - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0);
        let ground = round(31.0, x, y);
        let mut c = mix(NIGHT, Color32::from_rgb(0x4A, 0x32, 0x4A), (y + 32.0) / 44.0);
        if y < 9.0 {
            c = mix(c, SUN, round(17.0, x, y - 9.0));
        } else if y < 12.0 {
            c = SUN;
        } else {
            c = NIGHT;
        }
        rgba.extend([c.r(), c.g(), c.b(), (255.0 * ground) as u8]);
    }
    egui::IconData { rgba, width: N as u32, height: N as u32 }
}
