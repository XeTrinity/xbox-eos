# xbox-eos

A low-level Xbox 360 emulator in Rust. The goal is to boot a real console's
own NAND (bootloaders, hypervisor, kernel, dashboard) the way the hardware
does, instead of faking the OS like high-level emulators do.

Bring your own console files: a NAND dump, your fuses and your keys. No
Microsoft code or keys are in this repository.

## Status

See [docs/ROADMAP.md](docs/ROADMAP.md) and the running findings in
[docs/BOOT_LOG.md](docs/BOOT_LOG.md).

Today: a real Corona NAND decrypts through CB_A, CB_B and CD, and the
emulator runs the console's own CB_A to completion and into CB_B, which is
initializing on-die hardware.

## Layout

| Crate | What |
|---|---|
| `xe-cpu` | Xenon PowerPC thread: interpreter, disassembler, tiny assembler |
| `xe-crypto` | RC4, HMAC-SHA1 (no keys) |
| `xe-nand` | NAND images: spare/EDC, header, keyvault, boot chain decryption |
| `xe-machine` | SoC address map, devices, boot ROM stand-in |
| `xeos` | Command line |

## Use

```
cargo build --release
# put your files in user/ (gitignored), see user/README.md and docs/KEYS.md
target/release/xeos nand                 # inspect and verify the dump
target/release/xeos nand extract         # decrypted keyvault + bootloaders
target/release/xeos boot                 # run the boot chain until it stops
target/release/xeos disasm FILE --offset 0x3e0
```
