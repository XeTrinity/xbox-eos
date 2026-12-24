# Working on xbox-eos

[ROADMAP.md](ROADMAP.md) says where this is going, [BOOT_LOG.md](BOOT_LOG.md) has the
findings and [GRAPHICS.md](GRAPHICS.md) explains the graphics. The rules for changes,
for people and agents alike, are in [AGENTS.md](../AGENTS.md).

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

`launcher/` is the launcher: Tauri, React and Base UI. It is a workspace of its
own, so the rest builds without web tools. It starts `xe-view`. Build it
with `bun tauri build`; what a plain `cargo build` makes looks for a development
server. `bun tauri dev` runs it with changes shown at once.

## Command line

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

## Frame times

F3 shows them over the picture: small, in full, or not at all. "1% low" is the
rate that 99 of 100 frames reach. The full panel also tells what the emulator
spent its time on, and the rate the game itself draws at.

`xe-view --bench SECONDS --warm SECONDS --out FILE` measures after a warm-up,
writes a report and every frame (`FILE.csv`), and exits. With `--load` and
`--pad` it can play the same scene each time.
