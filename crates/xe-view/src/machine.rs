//! The developer's view: what goes on inside the machine.

use eframe::egui::{self, Color32, FontId, RichText, Sense, Stroke, Ui, vec2};
use xe_machine::Stage;

use crate::theme::{BAD as RED, GROUND as BG, INK as TEXT, LINE, MUTED as DIM, PANEL as CARD, WARN as AMBER};
use crate::worker::{Cmd, RunState, Snapshot};

const TEAL: Color32 = Color32::from_rgb(0x57, 0xc7, 0xb3);
const BLUE: Color32 = Color32::from_rgb(0x7f, 0xa8, 0xd9);

/// The boot path in order, as drawn on the journey track.
pub const JOURNEY: [(Option<Stage>, &str, &str); 8] = [
    (None, "1BL", "boot ROM (stand-in)"),
    (Some(Stage::CbA), "CB_A", "2nd stage loader"),
    (Some(Stage::CbBSram), "CB_B", "3rd stage loader"),
    (Some(Stage::CbBCacheRam), "HW init", "CB_B trains the hardware"),
    (Some(Stage::Cd), "CD", "4th stage: kernel loader"),
    (Some(Stage::Hypervisor), "Hypervisor", "privileged core"),
    (Some(Stage::Kernel), "Kernel", "OS kernel"),
    (Some(Stage::Title), "Programs", "animation, dashboard"),
];

/// The bar above everything: controls that only make sense here, and where
/// the machine is.
pub fn top(ui: &mut Ui, s: &Snapshot, time: f32, mut send: impl FnMut(Cmd)) {
    ui.horizontal(|ui| {
        let can = s.state != RunState::Halted;
        for (word, n) in [("Step", 1), ("+1000", 1000)] {
            if ui.add_enabled(can, egui::Button::new(word)).clicked() {
                send(Cmd::Step(n));
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (txt, col) = match s.state {
                RunState::Starting => ("STARTING", DIM),
                RunState::Running => ("RUNNING", TEAL),
                RunState::Paused => ("PAUSED", AMBER),
                RunState::Halted => ("STOPPED", RED),
            };
            pill(ui, txt, col);
            stat(ui, "instructions", &human(s.icount));
            stat(ui, "MIPS", &format!("{:.1}", s.mips));
            sparkline(ui, &s.mips_history);
            ui.add(egui::Label::new(RichText::new(&s.chain).size(12.0).color(DIM)).truncate());
        });
    });
    journey(ui, s, time);
}

pub fn left(ui: &mut Ui, s: &Snapshot) {
    egui::ScrollArea::vertical().id_salt("left").show(ui, |ui| signals(ui, s));
}

pub fn right(ui: &mut Ui, s: &Snapshot) {
    egui::ScrollArea::vertical().id_salt("right").show(ui, |ui| devices(ui, s));
}

pub fn center(ui: &mut Ui, s: &Snapshot) {
    egui::ScrollArea::vertical().id_salt("center").show(ui, |ui| {
        threads(ui, s);
        cpu_view(ui, s);
        if !s.uart.is_empty() {
            section(ui, "Serial port", "what the console prints");
            card(ui, |ui| ui.label(mono(&s.uart, TEXT)));
        }
    });
}

fn pill(ui: &mut Ui, text: &str, col: Color32) {
    egui::Frame::new()
        .fill(col.gamma_multiply(0.18))
        .stroke(Stroke::new(1.0, col))
        .corner_radius(crate::theme::CORNER)
        .inner_margin(egui::Margin::symmetric(10, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).color(col).strong().size(12.0));
        });
}

fn stat(ui: &mut Ui, label: &str, value: &str) {
    // Right-to-left layout: the label goes first so it lands on the right.
    ui.label(RichText::new(label).size(11.0).color(DIM));
    ui.label(RichText::new(value).size(16.0).monospace().color(TEXT));
}

fn sparkline(ui: &mut Ui, hist: &[f32]) {
    let (rect, _) = ui.allocate_exact_size(vec2(120.0, 28.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 3.0, CARD);
    if hist.len() < 2 {
        return;
    }
    let max = hist.iter().cloned().fold(1.0f32, f32::max);
    let pts: Vec<egui::Pos2> = hist
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = rect.left() + 3.0 + (rect.width() - 6.0) * i as f32 / (hist.len() - 1) as f32;
            let y = rect.bottom() - 3.0 - (rect.height() - 6.0) * v / max;
            egui::pos2(x, y)
        })
        .collect();
    p.add(egui::Shape::line(pts, Stroke::new(1.5, TEAL)));
}

/// The boot path as a track of stations; reached ones glow amber, the
/// live one pulses teal.
fn journey(ui: &mut Ui, s: &Snapshot, t: f32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 74.0), Sense::hover());
    let p = ui.painter();
    let n = JOURNEY.len();
    let step = (rect.width() - 80.0) / (n - 1) as f32;
    let y = rect.top() + 22.0;
    let reached_at = |st: Option<Stage>| -> Option<u64> {
        match st {
            None => Some(0),
            Some(st) => s.stages.iter().find(|x| x.1 == st).map(|x| x.0),
        }
    };
    let furthest = (0..n).rev().find(|&i| reached_at(JOURNEY[i].0).is_some()).unwrap_or(0);
    let x_of = |i: usize| rect.left() + 40.0 + step * i as f32;
    // Track.
    p.line_segment([egui::pos2(x_of(0), y), egui::pos2(x_of(n - 1), y)], Stroke::new(2.0, LINE));
    p.line_segment([egui::pos2(x_of(0), y), egui::pos2(x_of(furthest), y)], Stroke::new(3.0, AMBER));
    for (i, (st, name, desc)) in JOURNEY.iter().enumerate() {
        let x = x_of(i);
        let at = reached_at(*st);
        let live = st.is_some_and(|st| st == s.stage) && s.state != RunState::Starting;
        let c = egui::pos2(x, y);
        if live {
            let pulse = 0.5 + 0.5 * (t * 4.0).sin();
            p.circle_stroke(c, 11.0 + 3.0 * pulse, Stroke::new(1.5, TEAL.gamma_multiply(0.4 + 0.6 * pulse)));
            p.circle_filled(c, 8.0, TEAL);
            ui.ctx().request_repaint();
        } else if at.is_some() {
            p.circle_filled(c, 7.0, AMBER);
        } else {
            p.circle_filled(c, 7.0, CARD);
            p.circle_stroke(c, 7.0, Stroke::new(1.5, LINE));
        }
        let col = if live {
            TEAL
        } else if at.is_some() {
            TEXT
        } else {
            DIM
        };
        p.text(egui::pos2(x, y + 16.0), egui::Align2::CENTER_TOP, *name, FontId::proportional(13.0), col);
        let sub = match at {
            Some(0) if st.is_none() => "emulated".to_string(),
            Some(a) => format!("@ {}", human(a)),
            None => desc.to_string(),
        };
        p.text(egui::pos2(x, y + 33.0), egui::Align2::CENTER_TOP, sub, FontId::monospace(10.5), DIM);
    }
}

fn section(ui: &mut Ui, title: &str, extra: &str) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(title.to_uppercase()).size(11.0).strong().color(AMBER));
        if !extra.is_empty() {
            ui.label(RichText::new(extra).size(10.5).color(DIM));
        }
    });
    ui.add_space(2.0);
}

fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(CARD)
        .corner_radius(crate::theme::CORNER)
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn mono(text: impl Into<String>, col: Color32) -> RichText {
    RichText::new(text).monospace().size(12.0).color(col)
}

fn signals(ui: &mut Ui, s: &Snapshot) {
    section(ui, "Now", "");
    card(ui, |ui| {
        ui.label(RichText::new(s.stage.name()).size(13.0).color(TEAL));
        let mode = if s.msr & (1 << 60) != 0 {
            "hypervisor mode"
        } else if s.msr & (1 << 14) != 0 {
            "user mode"
        } else {
            "supervisor mode"
        };
        let tr = if s.msr & 0x30 != 0 { "translation on" } else { "real addressing" };
        let bits = if s.msr >> 63 != 0 { "64-bit" } else { "32-bit" };
        ui.label(RichText::new(format!("{mode} · {tr} · {bits}")).color(DIM));
        if let Some(stop) = &s.stop {
            ui.add_space(6.0);
            ui.label(RichText::new("Stopped").color(RED).strong());
            ui.label(mono(stop, TEXT));
        }
    });

    section(ui, "POST codes", "newest first");
    card(ui, |ui| {
        if s.post.is_empty() {
            ui.label(RichText::new("none yet").color(DIM));
        }
        for (i, (code, at, stage)) in s.post.iter().rev().enumerate() {
            let last = i == 0;
            ui.horizontal(|ui| {
                ui.label(mono(format!("{code:02X}"), if last { TEAL } else { AMBER }));
                let name = xe_machine::post_name(*code);
                let name = match (name, stage) {
                    ("", Stage::Other) => String::new(),
                    ("", _) => format!("from {}", stage.short()),
                    _ => name.to_string(),
                };
                ui.label(RichText::new(name).color(if last { TEXT } else { DIM }));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if *at != 0 {
                        ui.label(mono(human(*at), DIM));
                    }
                });
            });
        }
    });

    section(ui, "Boot stages", "first arrival");
    card(ui, |ui| {
        for (at, st) in &s.stages {
            ui.horizontal(|ui| {
                ui.label(RichText::new(st.name()).color(if *st == s.stage { TEAL } else { TEXT }));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(mono(human(*at), DIM));
                });
            });
        }
    });

    section(ui, "Emulator stand-ins", "where the emulator acts for missing hardware");
    card(ui, |ui| {
        for n in &s.notes {
            ui.label(RichText::new(n).size(11.5).color(DIM));
        }
        for (at, what) in &s.hle {
            ui.label(RichText::new(format!("@{}  {what}", human(*at))).size(11.5));
        }
    });
}

fn devices(ui: &mut Ui, s: &Snapshot) {
    section(ui, "System controller", &format!("{} messages", s.smc_total));
    card(ui, |ui| {
        if s.smc.is_empty() {
            ui.label(RichText::new("quiet").color(DIM));
        }
        for m in s.smc.iter().take(12) {
            let col = if m.starts_with("CPU") { BLUE } else { TEAL };
            ui.add(egui::Label::new(mono(m, col).size(11.0)).truncate());
        }
    });

    let d = &s.drives;
    section(ui, "Drives", "");
    card(ui, |ui| {
        let hdd = d.hdd.map_or("no hard drive".into(), |[r, w]| format!("hard drive: {}B read, {}B written", human(r), human(w)));
        ui.label(mono(hdd, if d.hdd.is_some() { TEXT } else { DIM }));
        for [r, w] in &d.usb {
            ui.label(mono(format!("USB drive: {}B read, {}B written", human(*r), human(*w)), TEXT));
        }
        ui.label(mono(format!("DVD drive: {}B read", human(d.disc_read)), TEXT));
        for t in &d.trouble {
            ui.label(mono(t, RED));
        }
    });

    section(ui, "Busiest device pages", "reads / writes");
    card(ui, |ui| {
        let max = s.hot_pages.iter().map(|h| h.1 + h.2).max().unwrap_or(1).max(1);
        for &(page, r, w) in &s.hot_pages {
            ui.horizontal(|ui| {
                ui.label(mono(format!("{page:011x}"), TEXT));
                let (rect, _) = ui.allocate_exact_size(vec2(140.0, 10.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(rect, 2.0, BG);
                let rw = rect.width() * r as f32 / max as f32;
                let ww = rect.width() * w as f32 / max as f32;
                p.rect_filled(egui::Rect::from_min_size(rect.min, vec2(rw, rect.height())), 2.0, TEAL.gamma_multiply(0.8));
                p.rect_filled(
                    egui::Rect::from_min_size(egui::pos2(rect.left() + rw, rect.top()), vec2(ww, rect.height())),
                    2.0,
                    AMBER.gamma_multiply(0.8),
                );
                ui.label(mono(format!("{} / {}", human(r), human(w)), DIM).size(11.0));
            });
        }
    });

    section(ui, "Device traffic", "newest first");
    card(ui, |ui| {
        for a in s.accesses.iter().take(40) {
            ui.horizontal(|ui| {
                ui.label(mono(if a.write { "W" } else { "R" }, if a.write { AMBER } else { TEAL }));
                ui.label(mono(format!("{:011x}", a.addr), TEXT));
                ui.label(mono(format!("{}B", a.size), DIM));
                ui.label(mono(format!("{:#x}", a.value), DIM));
            });
        }
    });
}

fn threads(ui: &mut Ui, s: &Snapshot) {
    section(ui, "Hardware threads", "three cores, two each");
    card(ui, |ui| {
        egui::Grid::new("threads").num_columns(4).spacing(vec2(18.0, 3.0)).show(ui, |ui| {
            for (n, t) in s.threads.iter().enumerate() {
                let (word, col) = if t.running { ("running", TEAL) } else { ("asleep", DIM) };
                ui.label(mono(format!("{n}"), AMBER));
                ui.label(RichText::new(word).color(col));
                ui.label(mono(format!("{:08x}", t.pc), if t.running { TEXT } else { DIM }));
                ui.label(RichText::new(t.stage.name()).color(DIM));
                ui.label(mono(human(t.icount), DIM));
                ui.end_row();
            }
        });
    });
}

fn cpu_view(ui: &mut Ui, s: &Snapshot) {
    ui.columns(2, |cols| {
        let ui = &mut cols[0];
        section(ui, "Code at PC", &format!("{:#x}", s.pc));
        card(ui, |ui| {
            for (ea, w, text) in &s.code {
                let here = *ea == s.pc;
                ui.horizontal(|ui| {
                    ui.label(mono(if here { "▶" } else { " " }, TEAL));
                    ui.label(mono(format!("{:08x}", ea), if here { TEAL } else { DIM }));
                    ui.label(mono(format!("{w:08x}"), DIM).size(11.0));
                    ui.label(mono(text, if here { TEXT } else { TEXT.gamma_multiply(0.75) }));
                });
            }
        });

        let ui = &mut cols[1];
        section(ui, "Registers", &format!("TLB {} · SLB {}", s.tlb_len, s.slb_len));
        card(ui, |ui| {
            egui::Grid::new("gpr").num_columns(4).spacing(vec2(6.0, 1.0)).show(ui, |ui| {
                for row in 0..16 {
                    for col in 0..2 {
                        let r = row + col * 16;
                        let v = s.gpr[r];
                        ui.label(mono(format!("r{r}"), DIM).size(11.0));
                        ui.label(mono(format!("{v:016x}"), if v == 0 { DIM } else { TEXT }).size(11.0));
                    }
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            egui::Grid::new("spr").num_columns(4).spacing(vec2(6.0, 1.0)).show(ui, |ui| {
                let sprs = [
                    ("pc", s.pc),
                    ("msr", s.msr),
                    ("lr", s.lr),
                    ("ctr", s.ctr),
                    ("srr0", s.srr0),
                    ("srr1", s.srr1),
                    ("hrmor", s.hrmor),
                    ("cr", s.cr as u64),
                ];
                for pair in sprs.chunks(2) {
                    for (n, v) in pair {
                        ui.label(mono(*n, AMBER).size(11.0));
                        ui.label(mono(format!("{v:016x}"), TEXT).size(11.0));
                    }
                    ui.end_row();
                }
            });
        });

        section(ui, "Recent flow", "last instructions executed");
        card(ui, |ui| {
            for (pc, _, text) in &s.flow {
                ui.horizontal(|ui| {
                    ui.label(mono(format!("{pc:08x}"), DIM));
                    ui.label(mono(text, TEXT.gamma_multiply(0.8)));
                });
            }
        });
    });
}

/// 1234 -> "1.2K", 305_860_465 -> "305.9M".
fn human(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}K", n as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1}M", n as f64 / 1e6),
        _ => format!("{:.2}B", n as f64 / 1e9),
    }
}
