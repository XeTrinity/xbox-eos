# Working on xbox-eos

The rules for changes are in [AGENTS.md](../AGENTS.md).

## Build

Install [Rust](https://rustup.rs) and [Bun](https://bun.sh), then run `build.bat` on Windows or
`./build.sh` on Linux. They do this:

```
cd launcher
bun install
bun tauri build --no-bundle
```

This makes `launcher/src-tauri/target/release/xbox-eos`, the whole program. For work on the
emulator, `cargo build --release` in the project's folder is quicker. It makes the console's window
without the launcher (`target/release/xe-view`) and the command line (`target/release/xeos`).

For the launcher's page, `bun tauri dev` shows changes at once. A plain `cargo build` in
`launcher/src-tauri` makes a program that looks for that development server.

On Ubuntu 24.04, install these first. The second line is for running it:

```
sudo apt install build-essential pkg-config libasound2-dev libudev-dev libwebkit2gtk-4.1-dev
sudo apt install libxkbcommon-x11-0 mesa-vulkan-drivers pipewire-alsa
```

Choosing files also takes `xdg-desktop-portal` or `zenity`. WSL is good for building and the tests,
but Ubuntu's packages have no Vulkan driver for the graphics card there, and there is no sound.
Without a card, `xe-view` only starts the console with `--renderer software`.

## Layout

| Folder | What |
|---|---|
| `crates/xe-cpu`, `xe-jit` | PowerPC interpreter and recompiler |
| `crates/xe-gpu`, `xe-xma` | Graphics and XMA audio |
| `crates/xe-nand`, `xe-crypto` | NAND images and their decryption |
| `crates/xe-machine` | Devices, boot ROM stand-in, `hle.rs` |
| `crates/xe-boot` | What all programs share: the user's files, library, drives, settings |
| `crates/xe-view`, `xeos` | The console's window, and the command line |
| `crates/xe-probe` | Records what each thread did in the last seconds |
| `launcher` | Tauri and React, a workspace of its own. It has `xe-view` built in and runs itself again with `--console` to start it |

## Command line

Run from the project, both programs use its `user/` folder ([what goes in it](KEYS.md)).
`xeos help` and `xe-view --help` list all options.

```
target/release/xeos setup PATH... --to user    # find out what files are, and keep what is needed
target/release/xeos boot --lax --steps 7000000000 --frame out.png   # to the dashboard, no window
target/release/xe-view --hdd user/hdd.img --disc FILE.iso   # straight into the console
```

What is easy to get wrong:

- `xeos boot` stops at the first access to hardware that is not emulated, unless `--lax` is given.
  `xe-view` goes on, unless `--strict` is given.
- `xe-view` runs the six CPU threads side by side, `xeos boot` only with `--parallel`. Such a run
  does not repeat exactly. Use `--one-thread` in `xe-view` to look for a bug.
- With more than six logical processors, `xe-view` keeps real time: a slow host makes fewer
  pictures. With fewer, and in `xeos boot`, time goes by the instructions and everything slows down.
- `xeos boot` draws in software, `xe-view` on the graphics card. `--renderer` changes it.
- A saved state holds the console's memory, **keys included**, and fits only the drive contents it
  was saved with. `--hdd-scratch` leaves the drive's file as it is.
- `xe-view --bench SECONDS --warm SECONDS --out FILE` measures frame times. Add `--load` and `--pad`
  to play the same scene each time. It also tells how long the console, the threads that draw and
  submit and the graphics card worked for a frame: they work side by side, so the longest is the
  limit. Reading the drives' files is part of the console's time, and holds it up. Games that wait for
  the display show 60, 30 or 20 pictures a second, so compare these times, not only the rate. F3 shows
  the same while you play.
- Shift+F3 writes the last 10 seconds to `recordings` in the `user/` folder, and `--record SECONDS` does
  so after that time. The Timeline page of the developer view (F12) shows what each thread did around a
  hitch, and [ui.perfetto.dev](https://ui.perfetto.dev) opens the file too. Start with the `.txt` beside it:
  it tells what each thread did, and what was unusual about the longest pictures. The graphics card is
  in it with `--record`, and otherwise only if F3 was on. Both files have only names and times, nothing
  out of the console. To see something new there, call `xe_probe::record` or `xe_probe::span`.

## Checking games

`bun scripts/games.ts` plays saved scenes of your games without a window. Each leaves one picture to
look at, with eight moments of the scene and its sound drawn below them, and is compared with how it
was. The start of the file has all options and tells how to describe a scene.

- **"As it was" does not mean right.** What was kept can have faults: look at the picture. Known ones
  are listed with the scene.
- **Wrong picture:** `--renderers` tells which draws differ between the two renderers. If both draw the
  fault, it is not the graphics card's part. [GRAPHICS.md](GRAPHICS.md) has harmless differences.
- **Slow, or sound that stutters:** `--speed` measures it in a window, and names what takes the time.
  `--against DIR` measures another checkout in turn, and tells what got worse by more than chance.
  "Same, give or take 5%" means that it cannot see less: add `--rounds`. The same code built in
  another folder can differ by 2%. The other runs say nothing about speed.
- A change to timing moves what is in the pictures and the sound without being wrong. Look at both,
  then approve the new ones with `--keep`.
- It runs `target/release/xeos`, and `xe-view` for `--speed`: build them first.
- Worktrees share the scenes and the drive in `user/test`. Only one run at a time has the graphics card.
- Three games at a time fill 8 GB of graphics memory. With less, use `--jobs`.
- Installing something on the test drive makes its scenes useless. Make them again with `--make`.
- A scene also keeps what the version that saved it got wrong in memory. If a fix does not show, make
  the scene again before you look for another cause.

## Known gaps

- **CPU:** exact inexact flags (XX, FR, FI) and floating-point traps.
- **Kernel and devices:** digital audio, network, Kinect, and page protection (a store to a
  read-only page succeeds).
- **Graphics:** anisotropic filtering, and the gamma ramp on scan-out.
- **Mouse:** the menus are found by what they draw. That was checked with dashboards 9199, 12416, 12625,
  13599, 13604, 14719, 15574, 16202, 17511 and 17559. Pages with a layout of their own only have the
  buttons, such as the tabs in the network settings.
- **`xeos nand`:** does not decrypt CG.
- **Consoles:** the emulator has the devices of a slim Xbox 360 and supports 16 MB of flash or
  the Corona's 4 GB. See [which consoles and dashboards we tried](CONSOLES.md#what-we-tried).

## Releases

GitHub's computers have no real graphics card, so run the drawing tests on your own.

1. Set the same version in `Cargo.toml` and `launcher/src-tauri/Cargo.toml`, and build once so that
   both `Cargo.lock` files follow.
2. Start the `Release` workflow by hand on that commit, and try the Windows program it makes.
3. Push a tag such as `v0.1.0` on the same commit. GitHub makes a draft release with that program,
   or builds one, to try now, if step 2 was skipped.
4. Publish it. Do not hand out one built on your own computer: it has your folder names in it.

After a change to the libraries, install cargo-about
(`cargo install cargo-about --locked --version 0.9.3 --features cli`), run `bun scripts/licenses.ts`
and commit `THIRD-PARTY-LICENSES.txt`.

### The AppImage

The `AppImage` workflow makes it, or `bun scripts/appimage.ts` on Ubuntu 22.04, so that it runs on
that and everything later.

- It also needs `librsvg2-dev`, `patchelf`, `file` and `xdg-utils`. Use a container with little else:
  it takes in what it finds.
- If the script says that a package is missing in `scripts/system-libraries.txt`, look up its license
  and ask first.
- Give the AppImage full paths on the command line, since it starts in a folder of its own.
