# Your files

Everything goes in `user/`, which git ignores.

| File | Needed for |
|---|---|
| `user/nand.bin` | Everything. A raw dump, with or without spare data. |
| `user/keys.toml` | Keyvault and boot chain decryption |
| `user/fuses.txt` | `xeos boot`: the fuse rows the boot code reads |

`keys.toml`:

```toml
cpu_key = "32 hex digits"    # per console: unlocks the keyvault and later loaders
dvd_key = "32 hex digits"    # per console: used to confirm the keyvault decrypted
onebl_key = "32 hex digits"  # unlocks CB, the first bootloader
security_value = "16 hex digits"  # only for games, see below
```

`fuses.txt` is the `fuseset 00: ...` listing XeLL and J-Runner produce.

The 1BL key lives in the CPU's boot ROM, not the NAND. NAND tools such as
J-Runner/xeBuild carry it; this project does not.

## security_value

The CPU works out a 64-bit value about itself, and the hypervisor makes the keys
to games and game discs from it. It is in no NAND dump. Without it the console
boots and the dashboard runs, but no game starts.

To get it from a console that starts XeLL:

1. `cd tools/security-value`, then
   `cargo build --release --target-dir ../../target/tools`
   (once before: `rustup target add powerpc-unknown-linux-gnu`).
2. Copy `target/tools/powerpc-unknown-linux-gnu/release/security-value` to a
   FAT32 USB stick as `xenon.elf`.
3. Plug it in and start XeLL (the eject button turns the console on). It shows 16
   digits over a line. Type them into `keys.toml` without spaces.
4. Turn the console off and take the stick out.

The program only reads that register and draws; it changes nothing.
