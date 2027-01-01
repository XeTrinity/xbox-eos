# Your files

The app finds out what your files are when you drop them on its console page, and
writes the ones below itself. `xeos setup PATH... --to user` does the same. By hand,
everything goes in `user/`, which git ignores.

The app keeps each further console in a folder of its own in `user/consoles/`, with the same names. `xeos`
uses the one in `user/`, unless you name another with `--nand` and `--keys`.

| File | Needed for |
|---|---|
| `user/nand.bin` | Everything. A raw dump, with or without spare data, or an image made for the same console with a glitch chip (RGH). From a console with 4 GB inside, exactly the first 48 MB. |
| `user/keys.toml` | Keyvault and boot chain decryption |
| `user/fuses.txt` | Optional: the CPU key, if `keys.toml` has none |

`keys.toml`:

```toml
cpu_key = "32 hex digits"    # per console: unlocks the keyvault and later loaders
dvd_key = "32 hex digits"    # optional: used to confirm the keyvault decrypted
onebl_key = "32 hex digits"  # unlocks CB, the first bootloader
security_value = "16 hex digits"  # only for games, see below
```

`fuses.txt` is the `fuseset 00: ...` listing XeLL and J-Runner produce. Only the CPU key in it is
used. The emulator [makes the other rows](BOOT_LOG.md#fuses) to fit your backup, so a
backup from before an update starts too, which a real console would refuse.

The 1BL key lives in the CPU's boot ROM, not the NAND, and this project does not
have it. The ROM is 32 KB at physical address `0x200_0000_0000`, which a program
running on the console through XeLL can read; there is none for it here yet. The
app and `xeos setup` find the key in such a copy.

## security_value

The CPU works out a 64-bit value about itself, and the hypervisor makes the keys
to games and game discs from it. It is in no NAND dump. Without it the console
boots and the dashboard runs, but no game starts. It is the same on every console
whose security fuses are blown, so one read is enough for all of yours.

To get it from a console that starts XeLL:

1. `cd tools/security-value`, then
   `cargo build --release --target-dir ../../target/tools`
   (once before: `rustup target add powerpc-unknown-linux-gnu`).
2. Copy `target/tools/powerpc-unknown-linux-gnu/release/security-value` to a
   FAT32 USB stick as `xenon.elf`.
3. Plug it in and start XeLL (the eject button turns the console on). It shows 16
   digits over a line. Type them in on the app's console page, or into
   `keys.toml` without spaces.
4. Turn the console off and take the stick out.

The program only reads that register and draws; it changes nothing.

With Microsoft's update and [our own kernel](DEVELOPMENT.md#our-own-kernel) you
need neither this value nor any key. No hypervisor makes the key to games there,
so the emulator has that one key itself.
