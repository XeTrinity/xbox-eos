//! xe-view: the app. Without arguments it opens on the user's library; see
//! [`USAGE`] for the rest.

// A release build opened from the desktop has no terminal.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod bar;
mod console;
mod drives;
mod input;
mod job;
mod library;
mod bench;
mod machine;
mod options;
mod pad_view;
mod perf;
mod setup;
mod sound;
mod theme;
mod worker;

use std::path::PathBuf;

use eframe::egui;
use xe_gpu::host;

const USAGE: &str = "\
xe-view: the console in a window

Without options it opens on your library. These start the console at once:
  FILE.iso             with this disc in the drive (or: --disc FILE.iso)
  --hdd FILE           with this hard drive; --hdd-scratch leaves its file as it
                       is, and keeps what the console writes in saved states
  --load FILE.state    from a state saved with F5 or `xeos boot --save`
  --nand FILE  --keys FILE  --fuses FILE
                       from these files instead of the ones in the user's folder
  --boot               as it is
  --console            in a window of its own, without the other pages
  --paused             but do not let it run yet
  --one-thread         with the CPU threads taking turns, so that runs repeat
  --strict             and stop at the first access to missing hardware
  --dev                in the developer view
  --pad AT:NAME=TO,... and move controls at these seconds of the console's time
  --bench SECONDS [--warm SECONDS] [--out FILE]
                       and measure frame times after a while, leave a report at
                       FILE and every frame in FILE.csv, and exit

  --renderer software  draw without the graphics card (or: gpu)
  --mute               no sound this time
  --stats small|full   show frame times over the picture, as F3 does
  --look PATH          (again and again) give the console page these files
  --user DIR           keep settings and console files there
  --cache DIR          keep translated code and shaders there instead of in the user's folder
  --snap FILE.png [--after SECONDS]
                       save a picture of the window after a while and exit
  --page library|drives|console|settings  --size WIDTHxHEIGHT
                       open the window there and like that; with a page, the console
                       waits to be started";

/// What the command line asks for.
#[derive(Default)]
pub struct Options {
    pub home: PathBuf,
    pub cache: Option<PathBuf>,
    pub nand: Option<PathBuf>,
    pub keys: Option<PathBuf>,
    pub fuses: Option<PathBuf>,
    pub hdd: Option<PathBuf>,
    pub hdd_scratch: bool,
    pub disc: Option<PathBuf>,
    pub resume: Option<PathBuf>,
    /// Start the console at once.
    pub start: bool,
    /// Be nothing but the console; the launcher has the rest.
    pub alone: bool,
    pub paused: bool,
    pub mute: bool,
    pub software: bool,
    pub one_thread: bool,
    pub strict: bool,
    pub developer: bool,
    pub stats: perf::Panel,
    pub script: Vec<(f64, String, i32)>,
    pub bench: Option<bench::Bench>,
    /// Files to look at on the console page.
    pub look: Vec<PathBuf>,
    pub page: Option<app::Page>,
    pub size: Option<[f32; 2]>,
    pub snap: Option<(String, f32)>,
}

fn parse(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut o = Options { home: xe_boot::settings::home(), ..Default::default() };
    let mut args = args.peekable();
    let mut after = 20.0;
    let (mut length, mut warm, mut out) = (None, 0.0, String::from("user/out/bench.txt"));
    let seconds = |s: String| s.parse::<f32>().map_err(|_| format!("{s} is not a number of seconds"));
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{a} needs a value"));
        let mut starts = true;
        match a.as_str() {
            "--nand" => o.nand = Some(value()?.into()),
            "--keys" => o.keys = Some(value()?.into()),
            "--fuses" => o.fuses = Some(value()?.into()),
            "--hdd" => o.hdd = Some(value()?.into()),
            "--hdd-scratch" => o.hdd_scratch = true,
            "--disc" => o.disc = Some(value()?.into()),
            "--load" => o.resume = Some(value()?.into()),
            "--boot" => {}
            "--console" => o.alone = true,
            "--paused" => o.paused = true,
            "--one-thread" => o.one_thread = true,
            // What used to be asked for with --lax is the rule now.
            "--lax" => {}
            "--strict" => o.strict = true,
            "--dev" => o.developer = true,
            "--bench" => length = Some(seconds(value()?)?),
            "--warm" => warm = seconds(value()?)?,
            "--out" => out = value()?,
            "--pad" => {
                let event = |e: &str| {
                    let (at, what) = e.split_once(':')?;
                    let (name, to) = what.split_once('=').unwrap_or((what, "1"));
                    Some((at.parse().ok()?, name.to_string(), to.parse().ok()?))
                };
                o.script = value()?.split(',').map(event).collect::<Option<_>>().ok_or("--pad needs SECONDS:NAME=TO,...")?;
            }
            iso if !iso.starts_with('-') && iso.to_lowercase().ends_with(".iso") => o.disc = Some(iso.into()),
            other => {
                starts = false;
                match other {
                    "--mute" => o.mute = true,
                    "--stats" => o.stats = if value()? == "small" { perf::Panel::Small } else { perf::Panel::Full },
                    "--renderer" => match value()?.as_str() {
                        "gpu" => {}
                        "software" => o.software = true,
                        other => return Err(format!("--renderer {other}: gpu or software")),
                    },
                    "--look" => o.look.push(value()?.into()),
                    "--user" => o.home = value()?.into(),
                    "--cache" => o.cache = Some(value()?.into()),
                    "--snap" => o.snap = Some((value()?, 0.0)),
                    "--after" => after = seconds(value()?)?,
                    "--page" => {
                        o.page = Some(match value()?.as_str() {
                            "library" => app::Page::Library,
                            "console" => app::Page::Setup,
                            "drives" => app::Page::Drives,
                            "settings" => app::Page::Settings,
                            other => return Err(format!("there is no page {other}")),
                        })
                    }
                    "--size" => {
                        let size = value()?;
                        let numbers = size.split_once('x').and_then(|(w, h)| Some([w.parse().ok()?, h.parse().ok()?]));
                        o.size = Some(numbers.ok_or("--size needs WIDTHxHEIGHT")?);
                    }
                    _ => return Err(format!("unknown option {other}\n\n{USAGE}")),
                }
            }
        }
        o.start |= starts;
    }
    // Then the console is started from there, by hand.
    o.start &= o.page.is_none();
    o.alone &= o.start;
    o.bench = length.map(|l| bench::Bench::new(l, warm, out));
    if let Some(s) = &mut o.snap {
        s.1 = after;
    }
    Ok(o)
}

/// Tell the user why there is no window: in the terminal the app was started
/// from, or else in a window of the system's.
fn fail(why: &str) -> ! {
    eprintln!("{why}");
    if !terminal() {
        rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("xbox-eos").set_description(why).show();
    }
    std::process::exit(1)
}

/// Join the terminal the app was started from, if there is one.
#[cfg(windows)]
fn terminal() -> bool {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetConsoleWindow};
    // SAFETY: neither call takes memory of ours.
    unsafe { !GetConsoleWindow().is_null() || AttachConsole(ATTACH_PARENT_PROCESS) != 0 }
}

#[cfg(not(windows))]
fn terminal() -> bool {
    use std::io::IsTerminal;
    std::io::stderr().is_terminal()
}

/// Keep what a broken-down thread says: the app shows it if it was the
/// console's, and it is the last thing written if it was the window's.
fn watch_for_panics(home: PathBuf) {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        usual(info);
        let what = format!("{info}");
        if std::thread::current().name() == Some("main") {
            let log = home.join("crash.txt");
            let _ = std::fs::write(&log, format!("{what}\n\n{}", std::backtrace::Backtrace::force_capture()));
            fail(&format!("xbox-eos broke down, and has to close.\n\n{what}\n\nMore is in {}.", log.display()));
        }
        *console::PANIC.lock().unwrap_or_else(|e| e.into_inner()) = Some(what);
    }));
}

fn main() {
    terminal();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| matches!(a.as_str(), "--help" | "-h")) {
        return println!("{USAGE}");
    }
    let options = parse(args.into_iter()).unwrap_or_else(|e| fail(&e));
    watch_for_panics(options.home.clone());

    // The console draws with the same device as the window, so its picture
    // can go from one to the other.
    let mut wgpu_options = eframe::egui_wgpu::WgpuConfiguration::default();
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(new) = &mut wgpu_options.wgpu_setup {
        new.instance_descriptor.backends = host::BACKENDS;
        let usual = new.device_descriptor.clone();
        new.device_descriptor = std::sync::Arc::new(move |a| if host::suits(a).is_ok() { host::descriptor(a) } else { usual(a) });
        new.native_adapter_selector = Some(std::sync::Arc::new(|all, surface| {
            let shows = |a: &&wgpu::Adapter| surface.is_none_or(|s| a.is_surface_supported(s));
            let best = all.iter().filter(shows).min_by_key(|a| (host::suits(a).is_err(), host::rank(a)));
            best.cloned().ok_or_else(|| "no graphics card found".into())
        }));
    }
    let viewport = egui::ViewportBuilder::default()
        .with_inner_size(options.size.unwrap_or([1240.0, 800.0]))
        .with_min_inner_size([640.0, 480.0])
        .with_icon(theme::mark());
    let native = eframe::NativeOptions { wgpu_options, viewport, ..Default::default() };
    let made = Box::new(move |cc: &eframe::CreationContext| {
        let card = cc.wgpu_render_state.as_ref().and_then(|r| match host::suits(&r.adapter) {
            Ok(()) => Some(host::Card::shared(&r.adapter, &r.device, &r.queue)),
            Err(e) => {
                eprintln!("drawing in software: {e}");
                None
            }
        });
        Ok(Box::new(app::App::new(cc, options, card)) as Box<dyn eframe::App>)
    });
    if let Err(e) = eframe::run_native("xbox-eos", native, made) {
        fail(&format!("The window could not be opened: {e}\n\nxbox-eos needs a graphics card with Vulkan or Direct3D 12, and a current driver."));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(line: &str) -> Result<Options, String> {
        parse(line.split_whitespace().map(str::to_string))
    }

    #[test]
    fn only_options_about_the_console_start_it() {
        assert!(!options("").unwrap().start);
        assert!(!options("--mute --renderer software --stats small").unwrap().start);
        let dropped = options("D:/Games/One.ISO").unwrap();
        assert!(dropped.start && dropped.disc == Some("D:/Games/One.ISO".into()));
        assert!(!options("--page library --snap a.png --after 2").unwrap().start);
        let o = options("--lax --hdd a.img --disc b.iso --after 3 --snap c.png").unwrap();
        assert!(o.start);
        assert_eq!((o.hdd, o.disc, o.snap), (Some("a.img".into()), Some("b.iso".into()), Some(("c.png".into(), 3.0))));
        assert!(!options("--disc b.iso --page library").unwrap().start);
        assert!(options("--console").unwrap().alone);
        assert!(!options("--console --page drives").unwrap().alone);
        assert!(options("--disc").is_err());
        assert!(options("--bogus").is_err());
    }
}
