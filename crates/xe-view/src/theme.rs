//! How the app looks: black, white and greys, square corners and thin lines.
//! A colour always means something. The launcher has the same values in
//! `launcher/src/app.css`.

use eframe::egui::{
    self, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Painter, Pos2, Rect, Response, RichText, Sense, Stroke, TextStyle, Ui,
    epaint, vec2,
};
pub use lucide_icons::Icon;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use xe_boot::settings::Accent;

pub const GROUND: Color32 = Color32::from_rgb(0x0A, 0x0A, 0x0A);
pub const PANEL: Color32 = Color32::from_rgb(0x11, 0x11, 0x11);
pub const RAISED: Color32 = Color32::from_rgb(0x1C, 0x1C, 0x1C);
pub const LINE: Color32 = Color32::from_rgb(0x2A, 0x2A, 0x2A);
pub const INK: Color32 = Color32::from_rgb(0xED, 0xED, 0xED);
pub const MUTED: Color32 = Color32::from_rgb(0x9A, 0x9A, 0x9A);
pub const BLUE: Color32 = Color32::from_rgb(0x52, 0xA8, 0xFF);
pub const GOOD: Color32 = Color32::from_rgb(0x62, 0xC0, 0x73);
pub const WARN: Color32 = Color32::from_rgb(0xFF, 0xB2, 0x24);
pub const BAD: Color32 = Color32::from_rgb(0xFF, 0x61, 0x66);
pub const CORNER: u8 = 2;

static ACCENT: AtomicU32 = AtomicU32::new(0);

/// The colour the user has chosen for what can be pressed or is chosen.
pub fn accent() -> Color32 {
    let [_, r, g, b] = ACCENT.load(Relaxed).to_be_bytes();
    Color32::from_rgb(r, g, b)
}

fn on_accent() -> Color32 {
    let [_, r, g, b] = ACCENT.load(Relaxed).to_be_bytes();
    let [r, g, b] = Accent([r, g, b]).text().0;
    Color32::from_rgb(r, g, b)
}

pub fn set_accent(ctx: &egui::Context, Accent([r, g, b]): Accent) {
    ACCENT.store(u32::from_be_bytes([0, r, g, b]), Relaxed);
    ctx.all_styles_mut(|s| {
        s.visuals.hyperlink_color = accent();
        s.visuals.widgets.active.bg_stroke.color = accent();
    });
}

pub fn title(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("title".into()))
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let bundled: [(&str, &[u8]); 3] = [
        ("geist", include_bytes!("../fonts/Geist-Regular.ttf")),
        ("geist-medium", include_bytes!("../fonts/Geist-Medium.ttf")),
        ("geist-semibold", include_bytes!("../fonts/Geist-SemiBold.ttf")),
    ];
    let usual = fonts.families[&FontFamily::Proportional].clone();
    for ((name, data), family) in
        bundled.into_iter().zip([FontFamily::Proportional, FontFamily::Name("bold".into()), FontFamily::Name("title".into())])
    {
        fonts.font_data.insert(name.into(), FontData::from_static(data).into());
        fonts.families.insert(family, [vec![name.to_string()], usual.clone()].concat());
    }
    fonts.font_data.insert("lucide".into(), FontData::from_static(lucide_icons::LUCIDE_FONT_BYTES).into());
    fonts.families.insert(FontFamily::Name("icons".into()), vec!["lucide".into()]);
    ctx.set_fonts(fonts);

    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, FontId::proportional(14.0)),
            (TextStyle::Small, FontId::proportional(13.0)),
            (TextStyle::Heading, title(22.0)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        s.spacing.item_spacing = vec2(10.0, 8.0);
        s.spacing.button_padding = vec2(12.0, 6.0);
        s.spacing.interact_size.y = 32.0;
        s.spacing.menu_margin = egui::Margin::same(4);
        s.spacing.scroll = egui::style::ScrollStyle::solid();
        s.interaction.selectable_labels = false;
        let v = &mut s.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = GROUND;
        v.window_fill = PANEL;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.window_corner_radius = CORNER.into();
        v.menu_corner_radius = CORNER.into();
        v.extreme_bg_color = GROUND;
        v.faint_bg_color = PANEL;
        v.override_text_color = None;
        v.selection.bg_fill = Color32::from_rgb(0x3A, 0x3A, 0x3A);
        v.selection.stroke = Stroke::new(1.0, INK);
        v.warn_fg_color = WARN;
        v.error_fg_color = BAD;
        let w = &mut v.widgets;
        for (w, fill, line, ink) in [
            (&mut w.noninteractive, PANEL, LINE, INK),
            (&mut w.inactive, RAISED, Color32::TRANSPARENT, INK),
            (&mut w.hovered, LINE, Color32::TRANSPARENT, INK),
            (&mut w.active, LINE, Color32::TRANSPARENT, INK),
            (&mut w.open, LINE, Color32::TRANSPARENT, INK),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, line);
            w.fg_stroke = Stroke::new(1.0, ink);
            w.corner_radius = CORNER.into();
            w.expansion = 0.0;
        }
        // Tracks, boxes and dots, which lie on the ground of a button.
        w.inactive.bg_fill = Color32::from_rgb(0x3A, 0x3A, 0x3A);
        w.hovered.bg_fill = Color32::from_rgb(0x4A, 0x4A, 0x4A);
        w.noninteractive.fg_stroke.color = INK;
    });
}

pub fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text).color(MUTED)
}

pub fn small(text: impl Into<String>) -> RichText {
    RichText::new(text).size(13.0).color(MUTED)
}

/// The one button on a page that does what the page is for.
pub fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).font(bold(14.0)).color(on_accent())).fill(accent()).min_size(vec2(0.0, 32.0))
}

/// A part of a page that stands out from its ground.
pub fn sheet<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CORNER)
        .inner_margin(egui::Margin::symmetric(18, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// The icon in the middle of `at`, as wide as that is.
pub fn icon(p: &Painter, at: Rect, icon: Icon, color: Color32) {
    let font = FontId::new(at.width().min(at.height()), FontFamily::Name("icons".into()));
    p.text(at.center(), Align2::CENTER_CENTER, icon.unicode(), font, color);
}

/// An icon among text.
pub fn glyph(ui: &mut Ui, which: Icon, size: f32, color: Color32) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    icon(ui.painter(), rect, which, color);
    r
}

/// A square button with an icon; `name` is told on hover and to screen
/// readers.
pub fn tool(ui: &mut Ui, which: Icon, name: &str, enabled: bool) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, r) = ui.allocate_exact_size(vec2(32.0, 32.0), sense);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    let lit = enabled && (r.hovered() || r.has_focus());
    if lit {
        ui.painter().rect_filled(rect, CORNER, if r.is_pointer_button_down_on() { LINE } else { RAISED });
    }
    let color = match (enabled, lit) {
        (false, _) => Color32::from_rgb(0x4A, 0x4A, 0x4A),
        (_, true) => INK,
        _ => Color32::from_rgb(0xC4, 0xC4, 0xC4),
    };
    icon(ui.painter(), rect.shrink(8.0), which, color);
    r.on_hover_text(name)
}

pub fn dialog(style: &egui::Style, id: &str) -> egui::Modal {
    egui::Modal::new(egui::Id::unique(id)).frame(egui::Frame::popup(style).inner_margin(20))
}

/// Room for the rows of a menu.
pub fn menu_rows(ui: &mut Ui, width: f32) {
    ui.set_min_width(width);
    let s = ui.spacing_mut();
    s.button_padding = vec2(8.0, 0.0);
    s.interact_size.y = 30.0;
    s.item_spacing.y = 0.0;
}

/// A row of a menu that only tells something.
pub fn menu_note(ui: &mut Ui, which: Icon, text: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.add_space(8.0);
        glyph(ui, which, 14.0, MUTED);
        clipped(ui, small(text));
    });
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

/// The app's own mark, for the window and the task bar: a disc half in its
/// slot. `launcher/src-tauri/icon.svg` is the same.
pub fn mark() -> egui::IconData {
    const N: usize = 64;
    let mut rgba = Vec::with_capacity(4 * N * N);
    for i in 0..N * N {
        let (x, y) = ((i % N) as f32 + 0.5, (i / N) as f32 + 0.5);
        let from_middle = ((x - 32.0).powi(2) + (y - 36.0).powi(2)).sqrt();
        let disc = if y < 36.0 { (16.5 - from_middle).clamp(0.0, 1.0) } else { 0.0 };
        let slot = f32::from(u8::from((40.0..45.0).contains(&y) && (12.0..52.0).contains(&x)));
        let shade = 237.0 - 227.0 * disc.max(slot);
        rgba.extend([shade as u8, shade as u8, shade as u8, 255]);
    }
    egui::IconData { rgba, width: N as u32, height: N as u32 }
}
