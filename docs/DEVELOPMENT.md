# Working on xbox-eos

[ROADMAP.md](ROADMAP.md) says where this is going, [BOOT_LOG.md](BOOT_LOG.md) has the
findings and [GRAPHICS.md](GRAPHICS.md) explains the graphics. The rules for changes,
for people and agents alike, are in [AGENTS.md](../AGENTS.md).

## Build

Install [Rust](https://rustup.rs) and [Bun](https://bun.sh), then:

```
cd launcher
bun install
bun tauri build --no-bundle
```

This makes `launcher/src-tauri/target/release/xbox-eos`, the whole program. For work on
the emulator, `cargo build --release` in the project's folder is quicker: it makes the
console's window without the launcher, `target/release/xe-view`, and the command line,
`target/release/xeos`.

### Linux

Install these first. On Ubuntu 24.04:

```
sudo apt install build-essential pkg-config libasound2-dev libudev-dev libwebkit2gtk-4.1-dev
sudo apt install libxkbcommon-x11-0 mesa-vulkan-drivers pipewire-alsa
```

The second line is for running it, and a desktop has most of that. NVIDIA's own driver
takes the place of Mesa's.

- Without a graphics card with Vulkan the console draws in software, which is far too
  slow to play. `xe-view` says so in the terminal.
- Choosing files takes `xdg-desktop-portal` with a part for the desktop, or `zenity`.
- Sound goes through ALSA. `pipewire-alsa` hands it to PipeWire; with PulseAudio that is
  `libasound2-plugins`.
- WSL has no Vulkan driver for the graphics card in Ubuntu's packages, and no `default`
  device in ALSA. It is good for building, the tests, and seeing that the windows open.

## Layout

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

`launcher/` is the launcher: Tauri, React and Base UI. `xe-view` is built into it: to
start the console it runs itself again with `--console`, which takes the options of
`xe-view`. It is a workspace of its own, so the rest builds without web tools.
`bun tauri dev` runs it with changes shown at once, `bun tauri build` makes the program;
what a plain `cargo build` makes there looks for a development server.

## Command line

Run from the project, both programs use its `user/` folder, which git ignores:
[KEYS.md](KEYS.md) says what goes in it. `xeos help` and `xe-view --help`
list all options.

```
target/release/xeos setup PATH... --to user    # find out what files are, and keep what is needed
target/release/xeos nand                       # inspect and verify the dump
target/release/xeos boot --lax --steps 7000000000 --frame out.png   # to the dashboard, no window
target/release/xeos disk create user/hdd.img   # an empty hard drive
target/release/xeos disk copy user/hdd.img FOLDER   # with a folder of yours on it
target/release/xe-view --hdd user/hdd.img --disc FILE.iso   # straight into the console
```

What is easy to get wrong:

- `xeos boot` stops at the first access to hardware that is not emulated and names the
  device, unless `--lax` is given. `xe-view` goes on, unless `--strict` is given.
- `xe-view` runs the console's six CPU threads side by side, `xeos boot` only with
  `--parallel`. Such a run does not repeat exactly, so look for bugs without it
  (`--one-thread` in `xe-view`).
- In `xe-view` they also run in real time: if the host is too slow, a game makes fewer
  pictures, but its time and sound go on. That takes a host with more than six logical
  processors. With fewer, and in `xeos boot`, time goes by the instructions, so all of
  the console gets slower.
- `xeos boot` draws in software, `xe-view` on the graphics card; `--renderer` changes it.
- A saved state (`--save`, `--load`) holds the console's memory, **keys included**. It
  fits only the drive contents it was saved with. With `--hdd-scratch` the drive's file
  stays as it is, and what the console writes goes into the state.

## Frame times

F3 shows them over the picture. "1% low" is the rate that 99 of 100 frames reach.

`xe-view --bench SECONDS --warm SECONDS --out FILE` measures after a warm-up, writes a
report and every frame (`FILE.csv`), and exits. With `--load` and `--pad` it plays the
same scene each time.

## Checks and releases

GitHub runs the format check, clippy and the tests for every pull request, on Windows
and Linux. Its computers have no real graphics card, so do not rely on them for the
drawing tests: run those on your own computer after a change to drawing.

To release, set the same version in `Cargo.toml` and `launcher/src-tauri/Cargo.toml`,
build once so that both `Cargo.lock` files follow, and push a tag such as `v0.1.0`.
GitHub then makes a draft release with the download. Try that before you publish it.
Do not hand out a program built on your own computer: it has your folder names in it.

The launcher opens a text file with the licenses of all libraries, from
`THIRD-PARTY-LICENSES.txt`. After
a change to the libraries, install [cargo-about](https://github.com/EmbarkStudios/cargo-about)
(`cargo install cargo-about --locked --version 0.9.3 --features cli`), run `bun scripts/licenses.ts` and
commit the file. GitHub checks it. `about.toml` lists the licenses that are allowed.

### The AppImage

The download for Linux is one file that brings the web view and GTK along; the graphics
driver and sound come from the system. `bun scripts/appimage.ts` makes it, on Ubuntu
22.04, so that it runs on that and everything later. The workflow `AppImage` does the
same on GitHub.

- Besides the packages above it needs `librsvg2-dev`, `patchelf`, `file` and `xdg-utils`.
  Use a container or a system with little else: it takes in what it finds.
- `scripts/system-libraries.txt` lists the packages it may bring and their licenses. When
  the script says that one is missing there, look up its license and ask first.
- A folder `user` next to the file makes it portable, as on Windows.
- Give it paths in full on the command line, as in `xbox-eos.AppImage --console --disc
  /home/me/game.iso`: it starts in a folder of its own.
