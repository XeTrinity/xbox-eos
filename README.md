# xbox-eos

An Xbox 360 emulator that runs your own console's system software: its
bootloaders, hypervisor, kernel and dashboard, the way the hardware does,
instead of imitating them. Written in Rust.

You bring the files of a console you own. **No keys, no Microsoft code and no
games are in this project**, and it does not say where to download any.

**What to expect.** The dashboard works, with sound, a controller, profiles and
a hard drive, from the backups of a Corona with 16 MB, a Corona with 4 GB and a
Trinity; other consoles have not been tried. Call of Duty 4 starts from a dump
of its disc and gets into the first mission, at about full speed on a fast
computer. No other game has been tried, so expect most to have problems. There
is no network, and no Kinect.

## Play

You need a 64-bit computer with a graphics card and a current driver for
Vulkan or Direct3D 12. There are no finished downloads yet: install
[Rust](https://rustup.rs) and [Bun](https://bun.sh), then

```
cargo build --release
cd launcher
bun install
bun tauri build --no-bundle
```

This makes two programs: the console, `target/release/xe-view`, and the launcher,
`launcher/src-tauri/target/release/xbox-eos` (both `.exe` on Windows). Open the
launcher with a double click. To keep them somewhere else, put both in one folder.

The launcher has your games, hard drives, console files and settings. The console
runs in a window of its own.

### 1. Set up your console

"Set up your console" opens the console files page. Drop the folder with your
backups on it. Every file is looked at, and the page says what is right, what is wrong
and what is still missing.

| What | Where it comes from |
|---|---|
| NAND backup | The console's built-in memory, 16 MB or more; 48 MB from a console with 4 GB inside. XeLL offers it over the network; J-Runner reads it. |
| Fuses | Twelve rows of digits, which XeLL shows and J-Runner saves. The CPU key is worked out from them. |
| 1BL key | It is in the processor's boot ROM, which a program running on the console can copy. |
| Security value | Only for games. A small program in this project reads it from the console. |

[docs/KEYS.md](docs/KEYS.md) has more on each. Everything stays on your
computer; copies are kept in the folder that the settings page names. Treat that
folder, saved states included, like your keys.

### 2. Start it

"Dashboard" starts the console without a disc. A gamepad works as soon as it is
plugged in. On the keyboard:

| Console | Keys | | Console | Keys |
|---|---|---|---|---|
| A, B | Enter or Space, Backspace | | Left stick | W A S D, F to click |
| X, Y | X, Y | | Right stick | I J K L, H to click |
| Start, Back | Tab, ` | | Bumpers | Q, O |
| D-pad | Arrow keys | | Triggers | E, U |

The settings page has a controller that shows what you press, and changes any of
these before you start the console. It also has the accent colour, full screen,
and what to turn off if a game misbehaves.

Move the mouse, or press Esc, for the bar at the top of the console's window. It
pauses, restarts, saves and loads, changes the disc, sets the volume and turns the
console off. It goes away by itself; after Esc it stays until you press Esc again.

| Key | |
|---|---|
| F5, F9 | Quick save, quick load: one for each disc |
| F8 | Pause |
| F11 | Full screen |
| F3 | Frame times over the picture |
| F12 | Developer view: what the machine is doing |

A quick save fits the hard drive as it was. Once the console has written to its
drive, for example because the game saved, an older quick save is refused.

The first time a game does something, its code and shaders have to be
translated, which can make it stutter, and an object may be missing for a few
frames. They are kept for the next time.

### 3. Add games

In the launcher, add the folder with your disc images, then press Play on one. An
image that cannot work says why.

You can use an `.iso` of the whole disc or only of the game's part. One made from
a download instead of a disc does not start. Your dump must come with the security value from step 1, because
the console needs it to decrypt games.

A real console checks that a disc is genuine. For an image that has no security
sector the emulated drive makes one up, and the check is told to accept it. If you
have the real one, put it next to the image under the same name with `.security` or
`.ss` (redumper with an OmniDrive makes it), and the console does the real check.

Play turns the console on with the disc in its drive. When the
dashboard is there, the game is already chosen: press A (Enter) to start it.

The buttons beside the search show the games as cards, covers or a list. A disc has
only a small icon, so for a cover right-click the game and choose a picture of your
own.

Many games have their name and picture encrypted on the disc. The library learns
them the first time the game runs.

### Hard drives

Setting up a console gives it an empty hard drive. On the hard drives page you
can make others from 8 to 2000 GB, choose the one in the console, see what is on
them, copy files out, and install packages: games, demos and add-ons as a
console's drive has them (with the `.data` folder next to the file, if there is
one), or as an `.xcp`. A drive is a file that starts small and grows with what is
on it. Only drives made here can be used, so that a dump of a real one is never
written to.

The console decides whether a package may be played. A purchased game names the
console or profile that bought it, and starts only there. An `.xcp` straight from
Microsoft's servers names nobody: the console lists it but does not start it.

### Taking it with you

Make a folder called `user` next to the programs. Settings, console files and
drives are then kept in there, instead of in your account.

## For developers

See [docs/ROADMAP.md](docs/ROADMAP.md) for where this is going,
[docs/BOOT_LOG.md](docs/BOOT_LOG.md) for the findings and
[docs/GRAPHICS.md](docs/GRAPHICS.md) for the graphics. PowerPC code is recompiled
to host code, and drawing is done on the graphics card or in software.

### Layout

| Crate | What |
|---|---|
| `xe-cpu` | Xenon PowerPC thread: interpreter, disassembler, tiny assembler |
| `xe-jit` | Recompiler from PowerPC to host code (Cranelift) |
| `xe-crypto` | RC4, HMAC-SHA1 (no keys) |
| `xe-nand` | NAND images: spare/EDC, header, keyvault, boot chain decryption |
| `xe-gpu` | Xenos GPU: shaders, textures, EDRAM and resolves, in software and on the graphics card |
| `xe-machine` | SoC address map, devices, boot ROM stand-in, HLE hooks |
| `xe-boot` | Builds a ready-to-boot machine from the user's files; the library, hard drives, controls and settings |
| `xe-xma` | XMA audio decoder |
| `xe-view` | The console in a window (egui) |
| `xeos` | Command line |

`launcher/` is the launcher: Tauri, React and Base UI. It is a workspace of its
own, so the rest builds without web tools. It starts `xe-view`. Build it
with `bun tauri build`; what a plain `cargo build` makes looks for a development
server. `bun tauri dev` runs it with changes shown at once.

### Command line

Run from the project, both programs use its `user/` folder (gitignored):
`user/nand.bin`, or else the first `nanddump*.bin` found there, `user/keys.toml`
and `user/fuses.txt`.

```
target/release/xeos setup PATH... --to user    # find out what files are, and keep what is needed
target/release/xeos nand                       # inspect and verify the dump
target/release/xeos nand extract               # decrypted keyvault + bootloaders
target/release/xeos boot --lax --steps 7000000000 --frame out.png   # to the dashboard, no window
target/release/xeos disasm FILE --offset 0x3e0
target/release/xeos disk create user/hdd.img   # an empty hard drive
target/release/xeos disk list user/hdd.img
target/release/xeos disk install user/hdd.img PACKAGE
target/release/xe-view --hdd user/hdd.img --disc FILE.iso   # straight into the console
```

`xe-view` starts the console with what the launcher has set up; `--help` lists
options that change that for once.

`xeos boot` stops at the first access to hardware that is not emulated and names
the device, unless `--lax` is given. The app goes on by default, and stops with
`--strict`.

`xeos boot --pad` presses buttons and moves sticks at given times.
`--save FILE.state` and `--load FILE.state` skip the boot. A state holds the
console's memory, keys included. It fits only the drive contents it was saved
with; with `--hdd-scratch` the drive's file stays as it is, and what the console
writes is kept in saved states instead.

The app runs the console's six CPU threads side by side on several host threads,
and `xeos boot` does with `--parallel`. Such a run does not repeat exactly, so
look for bugs without it (`--one-thread` in the app). `--renderer software` draws
without the graphics card.

`xeos boot --wav FILE.wav` writes the console's sound. In the app it has gaps when
the emulator runs more than 5% slower than the console.

### Frame times

F3 shows them over the picture: small, in full, or not at all. "1% low" is the
rate that 99 of 100 frames reach. The full panel also tells what the emulator
spent its time on, and the rate the game itself draws at.

`xe-view --bench SECONDS --warm SECONDS --out FILE` measures after a warm-up,
writes a report and every frame (`FILE.csv`), and exits. With `--load` and
`--pad` it can play the same scene each time.
