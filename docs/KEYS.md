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
```

`fuses.txt` is the `fuseset 00: ...` listing XeLL and J-Runner produce.

The 1BL key lives in the CPU's boot ROM, not the NAND. NAND tools such as
J-Runner/xeBuild carry it; this project does not.
