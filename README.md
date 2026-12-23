# xbox-eos

A low-level Xbox 360 emulator in Rust. The goal is to boot a real console's
own NAND (bootloaders, hypervisor, kernel, dashboard) the way the hardware
does, instead of faking the OS like high-level emulators do.

Bring your own console files: a NAND dump, your fuses and your keys. No
Microsoft code or keys are in this repository.

## Status

See [docs/ROADMAP.md](docs/ROADMAP.md) and the running findings in
[docs/BOOT_LOG.md](docs/BOOT_LOG.md).

A real Corona NAND boots from power-on through the console's own bootloaders,
hypervisor and kernel, plays the boot animation and reaches the dashboard,
which can be used with a controller. A hard drive can be formatted and holds
profiles. PowerPC code is recompiled to host code, and drawing is done on the
computer's graphics card or in software ([docs/GRAPHICS.md](docs/GRAPHICS.md)).

Sound plays. Call of Duty 4 starts from a dump of its disc and gets into the
first mission, which runs at about full speed on a fast computer. No other
game has been tried.

## Layout

| Crate | What |
|---|---|
| `xe-cpu` | Xenon PowerPC thread: interpreter, disassembler, tiny assembler |
| `xe-jit` | Recompiler from PowerPC to host code (Cranelift) |
| `xe-crypto` | RC4, HMAC-SHA1 (no keys) |
| `xe-nand` | NAND images: spare/EDC, header, keyvault, boot chain decryption |
| `xe-gpu` | Xenos GPU: shaders, textures, EDRAM and resolves, in software and on the graphics card |
| `xe-machine` | SoC address map, devices, boot ROM stand-in, HLE hooks |
| `xe-boot` | Builds a ready-to-boot machine from the user's files |
| `xe-xma` | XMA audio decoder |
| `xe-view` | The console in a window, with controller input and a look inside (egui) |
| `xeos` | Command line |

## Use

`user/nand.bin` is used if present, otherwise the first `nanddump*.bin`
found under `user/`.

```
cargo build --release
# put your files in user/ (gitignored), see user/README.md and docs/KEYS.md
target/release/xeos nand                 # inspect and verify the dump
target/release/xeos nand extract         # decrypted keyvault + bootloaders
target/release/xe-view --lax             # boot it in a window; the keys are listed there
target/release/xeos boot --lax --steps 7000000000 --frame out.png   # to the dashboard, no window
target/release/xeos disasm FILE --offset 0x3e0
target/release/xeos disk create user/hdd.img   # a blank hard drive
target/release/xeos disk install user/hdd.img PACKAGE   # after formatting it on the console
target/release/xe-view --lax --hdd user/hdd.img --disc FILE.iso
```

`--lax` lets the console touch hardware that is not emulated yet; without it
the first such access stops the machine and names the device.

A gamepad on the computer works as the console's controller, and so does the
keyboard. `--renderer software` draws without the graphics card.
`xeos boot --pad` presses buttons and moves sticks at given times.
`--save FILE.state` and `--load FILE.state` skip the boot. A state
holds the console's memory, keys included, so treat it like the NAND dump.

The viewer runs the console's six CPU threads side by side on several host
threads, and `xeos boot` does with `--parallel`. Such a run does not repeat
exactly, so look for bugs without it (`--one-thread` in the viewer).

### Frame times

F3 shows them over the picture: small, in full, or not at all. "1% low" is the
rate that 99 of 100 frames reach. The full panel also tells what the emulator
spent its time on, and the rate the game itself draws at.

`xe-view --bench SECONDS --warm SECONDS --out FILE` measures after a warm-up,
writes a report and every frame (`FILE.csv`), and exits. With `--load` and
`--pad` it can play the same scene each time.

### Sound

The viewer plays the console's sound: M mutes, `-` and `=` change the volume,
`--mute` starts it silent. When the emulator runs more than 5% slower than the
console, the sound has gaps. `xeos boot --wav FILE.wav` writes
the same sound without either.

The first time a game does something, its code and shaders have to be
translated, which can make it stutter, and an object may be missing for a few
frames. They are kept in `user/cache` for the next launch. It can be deleted at
any time.

### Hard drive and discs

`xeos disk create` makes a blank 20 GB drive that takes only the space the
console uses. Attach it with `--hdd`, then format it on the console: settings,
System, Storage, Hard Drive, Y, Format. It asks for the console's serial
number. Profiles and saves then stay on the drive.

- Only drives made by `xeos disk create` can be attached; any other file is
  refused, so a dump of a real drive cannot be overwritten.
- A saved state fits only the drive contents it was saved with, and loading it
  later fails with a message. With `--hdd-scratch` the drive's file stays as it
  is, and what the console writes is kept in saved states instead.

`xeos disk install` copies a signed package (a game, demo or add-on) to a
formatted drive: the file from a console's drive, with its `.data` folder next
to it if it has one, or an `.xcp`. The console itself decides whether it may be
played. A purchased game names the console or profile that bought it. An `.xcp`
straight from Microsoft's servers names nobody and its signature is not valid
yet, so the console lists it but does not start it.

`--disc` takes an image of 2048 byte blocks and never writes to it. In the
viewer, drop an `.iso` on the window to change discs, and press E for the
eject button. Data discs can be read. A game disc needs its security
sector (2048 bytes) next to the image, as `FILE.security` or `FILE.ss`, an image
of the whole disc (redumper with an OmniDrive makes both), and `security_value` in
`keys.toml` ([docs/KEYS.md](docs/KEYS.md)).
