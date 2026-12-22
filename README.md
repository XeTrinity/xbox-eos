# xbox-eos

A low-level Xbox 360 emulator in Rust. The goal is to boot a real console's
own NAND (bootloaders, hypervisor, kernel, dashboard) the way the hardware
does, instead of faking the OS like high-level emulators do.

Bring your own console files: a NAND dump, your fuses and your keys. No
Microsoft code or keys are in this repository.

## Status

See [docs/ROADMAP.md](docs/ROADMAP.md) and the running findings in
[docs/BOOT_LOG.md](docs/BOOT_LOG.md).

Today the emulator boots a real Corona NAND through the console's own
CB_A, CB_B (hardware init), CD and hypervisor into the kernel, with all six
hardware threads running. The kernel passes its GPU memory self-test and
starts the boot animation, which the emulated GPU renders at 1280x720 from
the console's own shaders and geometry. It is software rendering and runs
well below real time.

## Layout

| Crate | What |
|---|---|
| `xe-cpu` | Xenon PowerPC thread: interpreter, disassembler, tiny assembler |
| `xe-crypto` | RC4, HMAC-SHA1 (no keys) |
| `xe-nand` | NAND images: spare/EDC, header, keyvault, boot chain decryption |
| `xe-gpu` | Xenos GPU: shader interpreter, textures, rasterizer, EDRAM, resolves |
| `xe-machine` | SoC address map, devices, boot ROM stand-in, HLE hooks |
| `xe-boot` | Builds a ready-to-boot machine from the user's files |
| `xe-view` | Live viewer: watch the boot (egui) |
| `xeos` | Command line |

## Use

`user/nand.bin` is used if present, otherwise the first `nanddump*.bin`
found under `user/`.

```
cargo build --release
# put your files in user/ (gitignored), see user/README.md and docs/KEYS.md
target/release/xeos nand                 # inspect and verify the dump
target/release/xeos nand extract         # decrypted keyvault + bootloaders
target/release/xe-view                   # watch it boot (Space run/pause, S step, R restart)
target/release/xeos boot --steps 400000000   # same boot, headless, with a report
target/release/xeos boot --steps 1100000000 --frame out.png   # save the screen
target/release/xeos disasm FILE --offset 0x3e0
```
