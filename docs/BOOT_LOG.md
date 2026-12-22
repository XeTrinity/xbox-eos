# Boot log

Findings from running a real console's boot chain, newest last. Each one is
what the emulator observed on the user's own Corona 16MB dump (CB 13181,
CD 13181, CF 17502), not copied from elsewhere. Offsets are into the decrypted
loader.

## NAND format (verified)

- Raw dump: 528-byte pages (512 data + 16 spare). The EDC algorithm described
  on Free60 checks every page of the dump.
- Header: CB at 0x8000, CF/patch area at 0x70000, keyvault 0x4000 (len 0x4000),
  SMC 0x800 (len 0x3800).
- Keyvault: RC4 over bytes 0x10.., keyed with HMAC-SHA1(CPU key, first 16
  bytes). DVD key at KV+0x100, serial at KV+0xB0.

## Key chain (verified)

| Loader | Key |
|---|---|
| CB_A | HMAC-SHA1(1BL key, salt) |
| CB_B | HMAC-SHA1(CB_A key, salt ‖ CPU key ‖ CB_A header[0..16] with flags zeroed) |
| CD | HMAC-SHA1(CB_B key, salt) |

Salt is header bytes 0x10-0x1F; RC4 covers everything from 0x20. After a
loader is decrypted, the derived key replaces the salt at header+0x10. The
next stage reads it from there.

## Boot ROM contract (observed)

- CB is entered at EA `0x0200_0000 + (entry & 0xFFFF)`, through a 64 KB
  translation window onto SRAM (physical 0x200_0001_0000). Data accesses use
  absolute `0x8000_0200_xxxx_xxxx` real addresses.
- r31 = NAND offset of the next loader (CB's offset + its size). r27-r30 are
  loaded from the header pad at SRAM+0x20.
- Fuse rows are 64-bit, 0x200 apart from 0x200_0002_0000. The CPU key is
  (row3 | row4) ‖ (row5 | row6).
- The hardware RNG is read at 0x200_0002_6000.
- The POST register is at 0x200_0006_1010, with the code in the top byte.

## CB_A (13181)

Relocates itself to SRAM+0xC000, reads the fuses, loads the CB_B header from
the mapped NAND (0x200_C800_0000 + r31), checks it, derives the CB_B key,
decrypts, and compares a rotating-sum SHA of CB_B with a hash it carries.

The handoff address comes from XOR-ing values in both headers with the hash,
so only a genuine CB_B gives the right target. Before the jump, CB_A writes
the result of comparing that target into the thread-enable bits of the CTRL
SPR, so a bad target turns the thread off. The emulator gets
`0x0200_03E0` and enters CB_B. About 2.2 M instructions.

## CB_B (13181), in progress

- First action: invalidates a TLB entry, then works from SRAM.
- Writes on-die blocks: 0x30020, 0x611A0, 0x60xxx (0x430/0x530/0x630 and
  0x8xx), 0x28xxx, 0x250A8/B0, 0x43xxx and 0x33xxx (similar patterns, likely
  per-core), 0x61060. These are modeled as logged latches for now.
- **Current stop:** reads a 32-bit pointer at boot ROM +0xFC to a data table
  inside the ROM (8-aligned, ≤ 0x5E98). Copies 5 halfwords from +0x158 and 16
  bytes from +0x148. Depending on a header nibble, it uses those 16 bytes
  directly or runs them through HMAC with the halfwords. Likely the ROM's own
  key material. Next: synthesize this table (HLE) and let CB_B's own hash
  checks confirm it.
