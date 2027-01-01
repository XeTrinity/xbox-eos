//! The console in a window. The launcher has it inside and runs it as a process
//! of its own; for development there is `xe-view`, with the same [`USAGE`].

mod app;
mod bar;
mod bench;
mod console;
mod guide;
mod input;
mod job;
mod machine;
mod memory;
mod mouse;
mod overlay;
mod perf;
mod pointer;
mod remote;
mod sound;
mod step;
mod theme;
mod timeline;
mod worker;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui;
use winit::error::EventLoopError;
use winit::event_loop::EventLoop;
use winit::platform::run_on_demand::EventLoopExtRunOnDemand;
use xe_boot::region::{NEEDS_UPDATE, Region};
use xe_boot::settings::Settings;
use xe_gpu::host;

use crate::step::{InStep, Step};

const USAGE: &str = "\
xe-view: the console in a window

It starts your console as the launcher has set it up. Options for this once:
  FILE.iso             with this disc in the drive (or: --disc FILE.iso)
  --play               and start that disc at once, also after a restart, whatever the
                       console's own setting says
  --hdd FILE           with this hard drive
  --usb FILE           with this USB drive, twice for two. With either of these
                       the USB drives in the settings are left out
  --hdd-scratch        and leave the files of the drives and the console's settings
                       as they are, and keep what it writes in saved states. What
                       it wrote to a USB drive is gone once that is disconnected
  --fast-drives        with drives quicker than real ones, for shorter loads
  --load FILE.state    from a state saved with F5 or `xeos boot --save`
  --nand FILE  --keys FILE  --fuses FILE
                       from these files instead of the ones in the user's folder
  --update FILE.zip    with our own kernel from Microsoft's system update for USB
                       sticks. Of a NAND dump, if there is one, only the fonts
                       are used
  --region NAME        with such a kernel, a console for games of this region:
                       free (any), north-america, europe, australia, japan or
                       korea
  --eject              turned on with the eject button, which starts XeLL on a
                       console with a glitch chip
  --paused             but do not let it run yet
  --one-thread         with the CPU threads taking turns, so that runs repeat
  --strict             and stop at the first access to missing hardware
  --dev                in the developer view
  --pad AT:NAME=TO,... and move controls at these seconds of the console's time
  --bench SECONDS [--warm SECONDS] [--out FILE]
                       and measure frame times after a while, leave a report at
                       FILE and every frame in FILE.csv, and exit
  --record SECONDS     and record after so long what every part did in the last
                       10 seconds, as Shift+F3 does

  --renderer software  draw without the graphics card (or: gpu)
  --mute               no sound this time
  --stats small|full   show over the picture how it runs, as F3 does
  --user DIR           keep settings and console files there
  --cache DIR          keep translated code and shaders there instead of in the user's folder
  --snap FILE.png [--after SECONDS]
                       save a picture of the window after a while and exit
  --size WIDTHxHEIGHT  open the window like that
  --remote             do what is written to its input, one thing a line: pause, run,
                       restart, off, connect FILE or disconnect FILE for a USB
                       drive. Its output then tells how the console is: starting,
                       running, paused, stopped; and what became of the drives:
                       connected FILE, disconnected FILE, or refused and why";

/// What the command line asks for.
#[derive(Default)]
struct Options {
    pub home: PathBuf,
    pub cache: Option<PathBuf>,
    pub nand: Option<PathBuf>,
    pub keys: Option<PathBuf>,
    pub fuses: Option<PathBuf>,
    pub update: Option<PathBuf>,
    pub region: Option<Region>,
    pub hdd: Option<PathBuf>,
    pub usb: Vec<PathBuf>,
    pub hdd_scratch: bool,
    pub fast_drives: bool,
    pub disc: Option<PathBuf>,
    pub play: bool,
    pub resume: Option<PathBuf>,
    pub paused: bool,
    pub remote: bool,
    pub mute: bool,
    pub software: bool,
    pub one_thread: bool,
    pub strict: bool,
    pub eject: bool,
    pub developer: bool,
    pub stats: perf::Panel,
    pub script: Vec<(f64, String, i32)>,
    pub bench: Option<bench::Bench>,
    pub record: Option<f32>,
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
        match a.as_str() {
            "--nand" => o.nand = Some(value()?.into()),
            "--keys" => o.keys = Some(value()?.into()),
            "--fuses" => o.fuses = Some(value()?.into()),
            "--update" => o.update = Some(value()?.into()),
            "--region" => o.region = Some(value()?.parse()?),
            "--hdd" => o.hdd = Some(value()?.into()),
            "--usb" => o.usb.push(value()?.into()),
            "--hdd-scratch" => o.hdd_scratch = true,
            "--fast-drives" => o.fast_drives = true,
            "--disc" => o.disc = Some(value()?.into()),
            "--play" => o.play = true,
            "--load" => o.resume = Some(value()?.into()),
            "--paused" => o.paused = true,
            "--remote" => o.remote = true,
            "--one-thread" => o.one_thread = true,
            // What used to be asked for with these is the rule now.
            "--lax" | "--boot" => {}
            "--strict" => o.strict = true,
            "--eject" => o.eject = true,
            "--dev" => o.developer = true,
            "--bench" => length = Some(seconds(value()?)?),
            "--warm" => warm = seconds(value()?)?,
            "--record" => o.record = Some(seconds(value()?)?),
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
            "--mute" => o.mute = true,
            "--stats" => o.stats = if value()? == "small" { perf::Panel::Small } else { perf::Panel::Full },
            "--renderer" => match value()?.as_str() {
                "gpu" => {}
                "software" => o.software = true,
                other => return Err(format!("--renderer {other}: gpu or software")),
            },
            "--user" => o.home = value()?.into(),
            "--cache" => o.cache = Some(value()?.into()),
            "--snap" => o.snap = Some((value()?, 0.0)),
            "--after" => after = seconds(value()?)?,
            "--size" => {
                let size = value()?;
                let numbers = size.split_once('x').and_then(|(w, h)| Some([w.parse().ok()?, h.parse().ok()?]));
                o.size = Some(numbers.ok_or("--size needs WIDTHxHEIGHT")?);
            }
            other => return Err(format!("unknown option {other}\n\n{USAGE}")),
        }
    }
    o.bench = length.map(|l| bench::Bench::new(l, warm, out));
    if let Some(s) = &mut o.snap {
        s.1 = after;
    }
    let own_files = || o.nand.is_some() || Settings::load(&o.home).0.update.is_none();
    if o.region.is_some() && o.update.is_none() && own_files() {
        return Err(NEEDS_UPDATE.into());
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

/// Without this, Windows saves power on a program whose window is not in front, and games
/// lose half their frames. Allowing its threads only a processor's fast cores loses some
/// too: they wait for each other and for other programs there.
#[cfg(windows)]
fn full_speed() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetProcessInformation,
    };
    let never = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    // SAFETY: the call reads `never`, whose size it is given, and keeps nothing. If it
    // fails, Windows goes on choosing.
    unsafe {
        SetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, (&raw const never).cast(), size_of_val(&never) as u32);
    }
}

#[cfg(not(windows))]
fn full_speed() {}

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

/// Open the window as the arguments say, and return once it is closed.
pub fn run(args: impl Iterator<Item = String>) {
    terminal();
    let args: Vec<String> = args.collect();
    if args.iter().any(|a| matches!(a.as_str(), "--help" | "-h")) {
        return println!("{USAGE}");
    }
    let options = parse(args.into_iter()).unwrap_or_else(|e| fail(&e));
    watch_for_panics(options.home.clone());
    full_speed();

    let mut events = match EventLoop::with_user_event().build() {
        Ok(e) => e,
        Err(e) => fail(&format!("The window could not be opened: {e}")),
    };
    let step = Step::new(events.create_proxy());
    let options = Arc::new(Mutex::new(Some(options)));
    // Best is a frame that does not wait for the display. Waiting was seen to take up to
    // 60 ms a frame while Windows moves the window, and to have NVIDIA's driver slow the
    // whole desktop down to the console. The driver settles that with the first frame the
    // window can have, so a card that has to wait gets another window.
    for mode in [wgpu::PresentMode::Mailbox, wgpu::PresentMode::AutoVsync] {
        let ended = open(&mut events, &step, mode, options.clone());
        if step.is_open() && ended.is_ok() {
            return;
        }
        if let Err(e) = ended {
            fail(&format!("The window could not be kept open: {e}"));
        }
    }
    fail("The window could not be opened.\n\nxbox-eos needs a graphics card with Vulkan or Direct3D 12, and a current driver.");
}

fn suits(adapter: &wgpu::Adapter) -> Result<(), String> {
    let i = adapter.get_info();
    if i.device_type == wgpu::DeviceType::Cpu {
        return Err(format!("{} is not a graphics card", i.name));
    }
    host::suits(adapter)
}

/// Open the window and stay until it is closed. The app takes the `options`, unless the
/// graphics card cannot show frames in this `mode`.
fn open(
    events: &mut EventLoop<eframe::UserEvent>,
    step: &Arc<Step>,
    mode: wgpu::PresentMode,
    options: Arc<Mutex<Option<Options>>>,
) -> Result<(), EventLoopError> {
    // The console draws with the same device as the window, so its picture
    // can go from one to the other.
    let mut wgpu_options = eframe::egui_wgpu::WgpuConfiguration::default();
    wgpu_options.surface.present_mode = mode;
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(new) = &mut wgpu_options.wgpu_setup {
        new.instance_descriptor.backends = host::BACKENDS;
        let usual = new.device_descriptor.clone();
        new.device_descriptor = Arc::new(move |a| if host::suits(a).is_ok() { host::descriptor(a) } else { usual(a) });
        new.native_adapter_selector = Some(Arc::new(move |all, surface| {
            let shows = |a: &&wgpu::Adapter| surface.is_none_or(|s| a.is_surface_supported(s));
            let best = all.iter().filter(shows).min_by_key(|a| (host::suits(a).is_err(), host::rank(a)));
            let best = best.ok_or("no graphics card found")?;
            let can = |s: &wgpu::Surface| s.get_capabilities(best).present_modes.contains(&mode);
            if mode == wgpu::PresentMode::Mailbox && !surface.is_some_and(can) {
                return Err("frames have to wait for the display".into());
            }
            Ok(best.clone())
        }));
    }
    let size = options.lock().unwrap().as_ref().and_then(|o| o.size);
    let viewport = egui::ViewportBuilder::default()
        .with_inner_size(size.unwrap_or([1240.0, 800.0]))
        .with_min_inner_size([640.0, 480.0])
        .with_icon(theme::mark());
    let native = eframe::NativeOptions { wgpu_options, viewport, ..Default::default() };
    let its = step.clone();
    let made = Box::new(move |cc: &eframe::CreationContext| {
        let card = match &cc.wgpu_render_state {
            Some(r) => suits(&r.adapter).map(|()| host::Card::shared(&r.adapter, &r.device, &r.queue)),
            None => Err("no graphics card found".into()),
        };
        if let Err(e) = &card {
            eprintln!("no graphics card to draw with: {e}");
        }
        let options = options.lock().unwrap().take().ok_or("the app is open already")?;
        Ok(Box::new(app::App::new(cc, options, card, its)) as Box<dyn eframe::App>)
    });
    let window = eframe::create_native("xbox-eos", native, made, events);
    events.run_app_on_demand(&mut InStep { window, step: step.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(line: &str) -> Result<Options, String> {
        parse(line.split_whitespace().map(str::to_string))
    }

    #[test]
    fn the_command_line_is_understood() {
        assert_eq!(options("D:/Games/One.ISO").unwrap().disc, Some("D:/Games/One.ISO".into()));
        let o = options("--lax --hdd a.img --disc b.iso --after 3 --snap c.png --size 800x600").unwrap();
        assert_eq!((o.hdd, o.disc, o.snap), (Some("a.img".into()), Some("b.iso".into()), Some(("c.png".into(), 3.0))));
        assert_eq!(o.size, Some([800.0, 600.0]));
        assert_eq!(options("--region europe --update a.zip").unwrap().region, Some(Region::Europe));
        assert!(options("--region mars").is_err_and(|e| e.contains("north-america")));
        assert!(options("--disc").is_err());
        assert!(options("--bogus").is_err());
    }

    #[test]
    fn a_region_is_refused_for_a_console_that_has_its_own() {
        let home = std::env::temp_dir().join(format!("xe-view-regions-{}", std::process::id()));
        let refused = |more: &str| options(&format!("--region japan --user {} {more}", home.display())).is_err();
        assert!(refused("") && refused("--nand a.bin"));
        assert!(!refused("--update a.zip") && !refused("--nand a.bin --update a.zip"));
        // The update may be the launcher's choice.
        Settings::change(&home, |s| s.update = Some(17559)).unwrap();
        let (chosen, own) = (refused(""), refused("--nand a.bin"));
        std::fs::remove_dir_all(&home).unwrap();
        assert!(!chosen && own);
    }
}
