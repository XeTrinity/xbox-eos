//! The page that turns the user's files into a console.

use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText, Ui, vec2};
use xe_boot::BootConfig;
use xe_boot::setup::{Collection, State, Verdict};

use crate::job::{self, Job, Picked};
use crate::theme::{self, BAD, GOOD, INK, Icon, LINE, MUTED, SUN, muted, small};

pub struct Setup {
    collection: Collection,
    verdict: Verdict,
    looking: Option<Job<Collection>>,
    picking: Option<Picked>,
    typed: String,
    /// What came of the last thing the user typed or saved.
    note: Option<Result<String, String>>,
    /// Which need's explanation is open.
    explained: Option<usize>,
    /// A console is set up already.
    again: bool,
    /// How far the sun is up, on its way to what is known.
    light: f32,
}

struct Need {
    name: &'static str,
    what: &'static str,
    how: &'static str,
}

const NEEDS: [Need; 4] = [
    Need {
        name: "NAND backup",
        what: "The console's built-in memory, with its system software.",
        how: "Tools call it nanddump1.bin or flashdmp.bin; it has 16 MB or more. On a console that starts XeLL, connect a network \
              cable and open the address XeLL shows in a browser: it offers the flash as a download. J-Runner reads it through a \
              NAND programmer.",
    },
    Need {
        name: "Fuses",
        what: "Twelve rows of digits burned into the processor. The CPU key is worked out from them.",
        how: "XeLL shows them on the television as fuseset 00 to 11, and on the page it serves to a browser. J-Runner saves them as \
              Fuses.txt when it fetches the CPU key. Copied into a text file, or pasted below, they work as well.",
    },
    Need {
        name: "1BL key",
        what: "The key in the processor's boot ROM, which opens the first bootloader.",
        how: "It is not in the NAND, and xbox-eos does not have it. A program running on the console through XeLL can copy the \
              boot ROM: 32 KB from address 0x200_0000_0000. xbox-eos has no such program yet. Drop the copy here and the key is \
              found in it, or type in its 32 digits below.",
    },
    Need {
        name: "Security value",
        what: "Only for games: a number the processor works out about itself. The dashboard runs without it.",
        how: "No backup has it. The folder tools/security-value of xbox-eos has a small program that you start on the console from \
              a USB stick, through XeLL. It shows 16 digits; type them in below.",
    },
];

impl Setup {
    /// With what is in the user's folder already.
    pub fn new(home: &Path) -> Self {
        let has = BootConfig::in_folder(home);
        let mut collection = Collection::default();
        for p in [&has.nand, &has.keys, &has.fuses].into_iter().filter(|p| p.exists()) {
            collection.add(p);
        }
        collection.found.clear();
        let verdict = collection.verdict();
        let again = verdict.ready();
        Setup { collection, verdict, looking: None, picking: None, typed: String::new(), note: None, explained: None, again, light: 0.0 }
    }

    pub fn take(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        if paths.is_empty() || self.looking.is_some() {
            return;
        }
        self.note = None;
        let mut c = std::mem::take(&mut self.collection);
        c.refused.clear();
        self.looking = Some(Job::new(ctx, move || {
            paths.iter().for_each(|p| c.add(p));
            c
        }));
    }

    fn states(&self) -> [&State; 4] {
        let v = &self.verdict;
        [&v.nand, &v.fuses, &v.onebl, &v.security_value]
    }

    /// Returns whether the console's files are now in place.
    pub fn show(&mut self, ui: &mut Ui, frame: &eframe::Frame, home: &Path) -> bool {
        let ctx = ui.ctx().clone();
        if let Some(p) = job::take(&mut self.picking) {
            self.take(&ctx, p);
        }
        if self.looking.is_some()
            && let Some(done) = self.looking.as_ref().and_then(Job::poll)
        {
            self.looking = None;
            match done {
                Some(c) => self.collection = c,
                None => self.note = Some(Err("Something went wrong while looking at the files. Please try them one by one.".into())),
            }
            self.verdict = self.collection.verdict();
        }
        let up = self.states()[..3].iter().filter(|s| s.good()).count() as f32 / 3.0;
        self.light = ctx.animate_value_with_time(egui::Id::unique("setup light"), up, 0.9);

        let page = ui.max_rect();
        theme::sky(ui.painter(), page, 0.15 + 0.5 * self.light);
        let mut done = false;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let width = (ui.available_width() - 48.0).min(780.0);
            ui.vertical_centered(|ui| {
                ui.set_max_width(width);
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| done = self.page(ui, frame, home));
            });
        });
        done
    }

    fn page(&mut self, ui: &mut Ui, frame: &eframe::Frame, home: &Path) -> bool {
        ui.add_space(26.0);
        let (title, text) = if self.again {
            ("Your console", "These are the files your console runs from. Add what is missing, or drop those of another console to use it instead.")
        } else {
            (
                "Bring your console",
                "xbox-eos runs the real system software of an Xbox 360, and that has to come from yours. Drop the folder with your \
                 backups here. It is looked through, and every file is checked at once. Nothing leaves this computer.",
            )
        };
        ui.label(RichText::new(title).font(theme::title(40.0)));
        ui.label(muted(text));
        ui.add_space(12.0);
        self.drop_zone(ui, frame);
        ui.add_space(10.0);

        theme::sheet(ui, |ui| {
            let states = self.states().map(State::clone);
            for (i, state) in states.iter().enumerate() {
                if i > 0 {
                    ui.add_space(4.0);
                    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), egui::Sense::hover());
                    ui.painter().rect_filled(line, 0.0, LINE);
                    ui.add_space(4.0);
                }
                self.need(ui, i, state);
            }
        });
        for w in &self.verdict.warnings {
            ui.add_space(4.0);
            said(ui, Icon::Warning, SUN, w);
        }
        ui.add_space(10.0);
        self.key_field(ui);
        self.files(ui);
        ui.add_space(16.0);
        let done = self.finish(ui, home);
        ui.add_space(40.0);
        done
    }

    fn drop_zone(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let over = ui.input(|i| !i.raw.hovered_files.is_empty());
        let (edge, fill) = if over { (SUN, theme::RAISED) } else { (LINE, theme::PANEL.gamma_multiply(0.7)) };
        egui::Frame::new().fill(fill).stroke(egui::Stroke::new(1.5, edge)).corner_radius(10).inner_margin(egui::Margin::symmetric(18, 18)).show(
            ui,
            |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    if self.looking.is_some() {
                        ui.add(egui::Spinner::new().color(SUN));
                        ui.label("Looking through the files…");
                        return;
                    }
                    theme::glyph(ui, Icon::Folder, 30.0, if over { SUN } else { MUTED });
                    ui.label(if over { "Let go to have it checked" } else { "Drop a folder or files here, or" });
                    let ctx = ui.ctx().clone();
                    if ui.button("Choose a folder…").clicked() {
                        self.picking = Some(job::pick_folder(&ctx, frame, "Folder with your console's files"));
                    }
                    if ui.button("Choose files…").clicked() {
                        self.picking = Some(job::pick_files(&ctx, frame, "Your console's files", &[]));
                    }
                });
            },
        );
    }

    fn need(&mut self, ui: &mut Ui, n: usize, state: &State) {
        let (need, optional) = (&NEEDS[n], n == 3);
        let (icon, color, word) = match state {
            State::Good(_) => (Icon::Check, GOOD, ""),
            State::Bad(_) => (Icon::Cross, BAD, "cannot be used"),
            State::Missing if optional => (Icon::Dash, MUTED, "not here"),
            State::Missing => (Icon::Dash, SUN, "still missing"),
        };
        ui.spacing_mut().interact_size.y = 24.0;
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.horizontal_top(|ui| {
            theme::glyph(ui, icon, 24.0, color);
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(need.name).font(theme::bold(17.0)));
                    ui.label(RichText::new(word).size(14.0).color(color));
                    if !state.good() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let open = self.explained == Some(n);
                            if ui.link(RichText::new(if open { "Close" } else { "How to get it" }).size(14.0)).clicked() {
                                self.explained = (!open).then_some(n);
                            }
                        });
                    }
                });
                match state {
                    State::Good(what) => ui.label(small(what.as_str())),
                    State::Bad(why) => ui.label(RichText::new(why).size(14.0).color(BAD)),
                    State::Missing => ui.label(small(need.what)),
                };
                if self.explained == Some(n) && !state.good() {
                    ui.add_space(4.0);
                    ui.label(RichText::new(need.how).size(15.0));
                }
            });
        });
    }

    fn key_field(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            let label = ui.label(muted("Or type or paste a key:"));
            let field = egui::TextEdit::singleline(&mut self.typed).password(true).hint_text("digits only, it is recognised").desired_width(300.0);
            let r = ui.add(field.margin(egui::Margin::symmetric(10, 7))).labelled_by(label.id);
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let add = ui.add_enabled(!self.typed.trim().is_empty() && self.looking.is_none(), egui::Button::new("Add")).clicked();
            if (add || enter) && !self.typed.trim().is_empty() {
                self.note = Some(self.collection.typed(&self.typed).map(|what| format!("Added: {what}.")));
                if matches!(self.note, Some(Ok(_))) {
                    self.typed.clear();
                }
                self.verdict = self.collection.verdict();
            }
        });
        match &self.note {
            Some(Ok(what)) => said(ui, Icon::Check, GOOD, what),
            Some(Err(why)) => said(ui, Icon::Cross, BAD, why),
            None => {}
        }
    }

    fn files(&self, ui: &mut Ui) {
        let (found, refused) = (&self.collection.found, &self.collection.refused);
        if !self.verdict.ready() {
            for (path, why) in refused.iter().take(6) {
                said(ui, Icon::Cross, BAD, &format!("{}: {why}", name(path)));
            }
        }
        if found.is_empty() {
            return;
        }
        let title = if found.len() == 1 { "1 useful file".into() } else { format!("{} useful files", found.len()) };
        egui::CollapsingHeader::new(small(title)).id_salt("found").show(ui, |ui| {
            for (path, what) in found {
                ui.horizontal(|ui| {
                    ui.label(small(what.as_str()).color(INK));
                    theme::clipped(ui, small(path.display().to_string()));
                });
            }
        });
    }

    fn finish(&mut self, ui: &mut Ui, home: &Path) -> bool {
        let mut done = false;
        ui.horizontal_wrapped(|ui| {
            let ready = self.verdict.ready() && self.looking.is_none();
            let word = if self.again { "Save" } else { "Use this console" };
            if ui.add_enabled(ready, theme::primary(word)).clicked() {
                match self.collection.store(&self.verdict, home) {
                    Ok(()) => done = true,
                    Err(e) => self.note = Some(Err(e)),
                }
            }
            let text = if ready { format!("Copies are kept in {}", home.display()) } else { "Everything but the security value is needed to start.".into() };
            theme::clipped(ui, small(text));
        });
        done
    }
}

fn name(p: &Path) -> String {
    p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()
}

fn said(ui: &mut Ui, icon: Icon, color: egui::Color32, text: &str) {
    ui.horizontal_top(|ui| {
        theme::glyph(ui, icon, 20.0, color);
        ui.vertical(|ui| ui.label(RichText::new(text).size(15.0).color(color)));
    });
}
