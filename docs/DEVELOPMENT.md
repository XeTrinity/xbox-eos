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

`launcher/` is the launcher: Tauri, React and Base UI. It starts `xe-view`. It is a
workspace of its own, so the rest builds without web tools. `bun tauri dev` runs it with
changes shown at once, `bun tauri build` makes the program; what a plain `cargo build`
makes there looks for a development server.

## Command line

Run from the project, both programs use its `user/` folder, which git ignores:
[KEYS.md](KEYS.md) says what goes in it. `xeos help` and `xe-view --help`
list all options.

```
target/release/xeos setup PATH... --to user    # find out what files are, and keep what is needed
target/release/xeos nand                       # inspect and verify the dump
target/release/xeos boot --lax --steps 7000000000 --frame out.png   # to the dashboard, no window
target/release/xeos disk create user/hdd.img   # an empty hard drive
target/release/xe-view --hdd user/hdd.img --disc FILE.iso   # straight into the console
```

What is easy to get wrong:

- `xeos boot` stops at the first access to hardware that is not emulated and names the
  device, unless `--lax` is given. `xe-view` goes on, unless `--strict` is given.
- `xe-view` runs the console's six CPU threads side by side, `xeos boot` only with
  `--parallel`. Such a run does not repeat exactly, so look for bugs without it
  (`--one-thread` in `xe-view`).
- `xeos boot` draws in software, `xe-view` on the graphics card; `--renderer` changes it.
- A saved state (`--save`, `--load`) holds the console's memory, **keys included**. It
  fits only the drive contents it was saved with. With `--hdd-scratch` the drive's file
  stays as it is, and what the console writes goes into the state.

## Frame times

F3 shows them over the picture. "1% low" is the rate that 99 of 100 frames reach.

`xe-view --bench SECONDS --warm SECONDS --out FILE` measures after a warm-up, writes a
report and every frame (`FILE.csv`), and exits. With `--load` and `--pad` it plays the
same scene each time.
