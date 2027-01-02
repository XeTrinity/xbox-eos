# Boot log

What the emulator observed while running real consoles' own software, by topic. It is not copied
from elsewhere; where a fact comes from another source, it says so. Unless it says otherwise, it
was seen on the user's Corona 16 MB dump (CB 13181, CD 13181, kernel 17511), and addresses are
those of that version. Offsets are into the decrypted loader.

## NAND image

- Raw dump: 528-byte pages (512 data + 16 spare). The EDC algorithm described
  on Free60 checks every page of the dump.
- Header: CB at 0x8000, CF/patch area at 0x70000, keyvault 0x4000 (len 0x4000),
  SMC 0x800 (len 0x3800).
- Keyvault: RC4 over bytes 0x10.., keyed with HMAC-SHA1(CPU key, first 16
  bytes). DVD key at KV+0x100, serial at KV+0xB0.
- **Update slots.** An updated console has two, 0x1_0000 apart, each with a CF and
  the start of a CG. The older update stays in its slot, and either slot can have
  the newer one. Byte 0x21F of the decrypted CF is the number of the update; the kernel
  that runs comes from the slot whose number is that of the update fuses burned (a
  digit each, from fuse row 7 on). Seen on three dumps: two Coronas and a Trinity. If a
  slot has the next number, that one starts and burns its digit, see [Fuses](#fuses).
- CF: RC4 from 0x30, keyed with HMAC-SHA1(1BL key, bytes 0x20-0x2F).

### Keys of the loaders

| Loader | Key |
|---|---|
| CB_A | HMAC-SHA1(1BL key, salt) |
| CB_B | HMAC-SHA1(CB_A key, salt ‖ CPU key ‖ CB_A header[0..16] with flags zeroed) |
| CD | HMAC-SHA1(CB_B key, salt) |

Salt is header bytes 0x10-0x1F; RC4 covers everything from 0x20. After a
loader is decrypted, the derived key replaces the salt at header+0x10. The
next stage reads it from there.

## Boot chain

### Boot ROM

- CB is entered at EA `0x0200_0000 + (entry & 0xFFFF)`, through a 64 KB
  translation window onto SRAM (physical 0x200_0001_0000). Data accesses use
  absolute `0x8000_0200_xxxx_xxxx` real addresses.
- r31 = NAND offset of the next loader (CB's offset + its size). r27-r30 are
  loaded from the header pad at SRAM+0x20.
- Fuse rows are 64-bit, 0x200 apart from 0x200_0002_0000. The CPU key is
  (row3 | row4) ‖ (row5 | row6). See [Fuses](#fuses).
- The hardware RNG is read at 0x200_0002_6000.
- The POST register is at 0x200_0006_1010, with the code in the top byte.

### CB_A (13181)

Relocates itself to SRAM+0xC000, reads the fuses, loads the CB_B header from
the mapped NAND (0x200_C800_0000 + r31), checks it, derives the CB_B key,
decrypts, and compares a rotating-sum SHA of CB_B with a hash it carries.

The handoff address comes from XOR-ing values in both headers with the hash,
so only a genuine CB_B gives the right target. Before the jump, CB_A writes
the result of comparing that target into the thread-enable bits of the CTRL
SPR, so a bad target turns the thread off. The emulator gets
`0x0200_03E0` and enters CB_B. About 2.2 M instructions.

### CB_B (13181)

- First action: invalidates a TLB entry, then works from SRAM.
- **Boot ROM data table.** CB_B reads a 32-bit offset at ROM+0xFC. That
  offset points at a table (8-aligned, at most 0x5E98) holding three things:
  the ROM's RSA-2048 public key structure at +0x000 (0x110 bytes), the 1BL
  key at +0x148, and five halfwords at +0x158. The emulator builds the table
  at ROM+0x4000 with the user's 1BL key and zero halfwords. The public key is
  zero unless the user supplies it (see CD below).
- **Fuse/status check.** A status latch at 0x200_0006_1000 must agree with
  fuse row 0. Bit 61 is set when the row has any bits in its low 56. The
  emulator seeds it that way.
- **Cache as RAM.** CB_B sets HID4, zeroes 0x17A_0300_0000 with dcbz128,
  copies itself there and continues with HRMOR = 0x17A_0300_0000. Physical
  0x1KK_xxxx_xxxx turns out to be a protected view of DRAM address
  xxxx_xxxx (KK picks the protection). Before DRAM is trained, those lines
  simply live in L2.
- **HRMOR and instruction fetch.** CB_B writes HRMOR and then executes an
  rfid from the old mapping. Fetch sees a new HRMOR only after a context
  synchronization (isync/rfid/interrupt), the way an I-ERAT behaves.
- **System management controller.** It is reached through a FIFO at
  0xEA00_1080/84 (TX) and 0xEA00_1090/94 (RX). The status registers are
  little-endian (0x4 = ready / data available). Messages are 16 bytes, with
  the command in byte 0. CB_B queries the SMC version (0x12) and sets RTC
  wake (0x9A).
- **Hardware-init interpreter.** Most of CB_B's work is a bytecode script
  in SRAM, run by a small table-driven interpreter. The opcode is
  word >> 26. Branch targets are script base + imm16 × 4. Opcode 0x2C with
  field 2 exits with success and field 3 exits with failure.
- **Indirect port at 0xE400_15E0.** Its control/status register (15EC)
  reports "done" with 0x4 in bits 8-11. Its result register (15E8) must
  read 0 before the script's final success check.
- **DRAM mirror.** Memory training probes above 512 MB (0x2000_1800). The
  emulator wraps DRAM addresses there.
- **Into CD.** CB_B zeroes 64 KB at 0x17C_0400_0000, decrypts CD into it and
  flushes it. It then loads a TLB entry through SPRs 947/949/948 (index,
  RPN, VPN) that maps EA 0x0400_0000 to that page, and blr's to
  EA 0x0400_0310 (CD's entry) with translation still off. So Xenon's
  hypervisor real mode honors TLB entries. CD's first instruction confirms
  this: it is a tlbiel of the page CB_B ran from.

### CD (13181)

- Programs segment 1 (VSID 1, large pages) and maps the following:
  - 16 MB pages: 0x1000_0000 → SoC 0x200_0000_0000, and 0x1800_0000+ →
    NAND 0xC800_0000+.
  - 64 KB pages: 0x10_0000..0x3C_FFFF onto DRAM through protected views
    0x12x..0x17x.
- Turns on data relocation (instruction fetch stays real), zeroes a heap
  and stack, and loads the kernel/hypervisor image from NAND.
- **Signature check with the ROM key.** CD checks the update slot (CF) with
  an RSA routine. The routine first requires the key structure's qword
  count to be 0x20. The key comes from the ROM table, so with a zero key CD
  traps: CD carries 0x00000000 words as deliberate panics. The emulator
  locates that routine by its prologue pattern and reports success, since
  the image is the user's own dump that already booted on their console. If
  the user puts `rom_pubkey` in keys.toml, the real check runs instead.
- Then roughly 217 M instructions of decompression. POST 0x59-0x5B. It
  passes control to the hypervisor at its reset vector with
  HRMOR = 0x100_0000_0000 (DRAM 0, protected view).

### Hypervisor (17511)

- Copies the kernel PE image through physical 0x300_0004_0000. That is
  another DRAM view, for DRAM 0x4_0000 where the kernel's 0x8004_0000 base
  lands.
- POST 0x5C-0x5F. Sets up 16 SLB entries (segments 0-15 map to VSIDs
  0-15; 8 and 9 are the kernel's executable segments). SDR1 = 0 and
  LPCR = 2: no hashed page table. The TLB is reloaded in software.
- Kernel TLB misses raise DSI (DSISR 0x4000_0000, plus 0x0200_0000 for
  stores) or ISI (SRR1 0x4000_0000). With LPCR[LPES1] clear they go to the
  hypervisor, which dispatches per segment through a table at 0x8C0 and
  loads the entry through the TLB SPRs.
- Enters the kernel with rfid to 0x8007_8DC0, in 32-bit mode with IR, DR,
  FP and VMX on, at about 305.9 M instructions.

## Software TLB

These registers follow the Cell PPE layout: 946 index hint, 947 index,
948 VPN, 949 RPN. Writing the VPN commits the entry.

- VPN: (VA >> 23) << 7, L = 0x4 (large page), V = 0x1.
- RPN: real page | attributes. LP = 0x1000 selects 16 MB when set and
  64 KB when clear.
- Index: congruence class in bits 4..12 and way in bits 0..4. VA bits
  20..23 go at bit 45. For 64 KB pages the class is
  (VA >> 16) ^ ((VA >> 24) & 0xF) << 4. For 4 KB pages it is
  (VA >> 12) ^ ((VA >> 24) & 0xF) << 4. The hypervisor's refill routine
  computes these.
- Flushing: the hypervisor empties the whole TLB (0x1838, also a system call)
  with one tlbiel for each of the 256 classes, RB = class << 12 | 0xC00. The
  0xC00 (IS = 3) means all of the class, not a page. Treating it as a page
  leaves old translations behind. Nothing shows until an address range is used
  again: starting a game then stops the kernel with 0x1E.
- The TLB belongs to the core, so tlbiel reaches both of its threads.
- **Software TLB replacement.** The refill handler takes the way to replace
  from SPR 946. If that register always reads the same way, a code page and
  a data page of one class evict each other forever.
- **XeLL's TLB refill** (0x400 and 0x300) writes TLB_INDEX_HINT to TLB_INDEX as it is, with
  the VA bits at 45 left zero, for 64 KB pages. So the hint has to hold the class of the
  page that missed, and that class has to hold VA bits 20..24. It does by the hypervisor's
  own computation above.

## Kernel (17511)

- **CPU clock change.** The hypervisor reprograms the PLL through
  0x200_0006_1188, waits for the lock bit (0x2000) in 0x200_0005_6020 to
  drop and return, and can sleep until the relock interrupt (0x1_0000).
- **On-screen errors.** The routine at 0x800B_ED90 shows the console's Exx
  errors. Its argument's low byte is the number (0x4A = E74), and it also
  sends the code to the SMC with command 0x9A. When a boot goes wrong, break
  there: a second thread reporting another error can crash later code and
  hide the first cause.
- **E77** is the Ethernet PHY. The kernel resets it through the MDIO port at
  0xEA00_1444 and accepts PHY id 1 of 0x15, 0x22, 0x4D, 0x141 or 0x143.
- **Interrupts.** The command processor's INTERRUPT packet raises 0x54 on
  the threads in its mask. The display raises 0x58 for vertical blank and
  the programmable line. Mixing them up hangs the kernel.
- **First title.** Before it starts the first title the kernel sends SMC
  command 0x90 and waits for event 0x83 0x44 (inferred from its wait).
- **USB.** Two OHCI hosts (bridge interrupts 4 and 6) and two EHCI hosts (5
  and 7), whose registers start at their base address. The kernel drops a
  controller that does not complete the security exchange in `xsm3.rs`, which
  uses keys from the console's own keyvault.
- **Clock.** The answer to SMC command 0x04 is five bytes of milliseconds
  since 2001-11-15 UTC, lowest first, then a byte whose bit 0 says the clock
  is set. Without that bit the kernel ignores the time and starts at
  2005-11-22 12:00 (0x8006_95E8, 0x8006_1124). Command 0x85 sets the clock in
  the same format. The emulated clock starts at the host's time or `--rtc`,
  and then runs with the machine, not with the host.

## Graphics and sound (kernel 17511)

- **E74** comes from the EDRAM test at 0x800C_CC00: a state machine that
  programs the memory interface (GPU registers 0x3C04..0x3CB4), draws two
  test images and reads checksums that the hardware link to the EDRAM die
  computes while they are resolved (0x3C48, 0x3CA4, 0x3CA8).
  **Tradeoff:** the checksum algorithm is not documented and not modelled.
  `edram_link.rs` returns the expected checksums only when a hash of the
  pixels this renderer produced matches the known good images, so a
  rendering bug still ends in E74. Changing how the test images render
  (sample positions, rounding) needs a new hash, after checking the image.
  `--blind` from the start leaves the test images out, which gives E74 too.
- **Gamma table.** The kernel polls bit 1 of 0x64A0 after starting a table
  fill.
- **Line on screen.** 0x6530 counts from the first line shown, on through the
  dark ones. Direct3D's raster status, which is part of each game, reads it,
  and games wait for the next picture with that. Inferred from its code, which
  takes lines from the height in 0x6584 on as dark.
- **Tiled rendering.** The animation renders 1280x720 with 4 samples in
  three bands. EVENT_WRITE_EXT is packet 0x5A; the CPU reads the screen
  extents it stores to decide which draws each band needs, so without it
  only the first band has a picture.
- GPU register 0x281C bit 1 follows bit 24 of 0x6028. Registers 0x7950 and
  0x7954 are the video encoder's address and data; the kernel waits for the
  address to change after a write. Both are inferred from its polling loops.
- **Sound.** The kernel starts both output channels before the animation and
  refills them from their completion interrupt. Without that interrupt it
  waits silently: nothing reports an error. Programs drive the XMA decoder's
  registers themselves, with a library of their own; the kernel only hands
  out contexts and acknowledges the interrupt. It writes the address of the
  contexts to 0xEA00_1800 before the first program starts. The library reads
  it once, before it asks for a context, and numbers its contexts by it.

## Flash on an eMMC chip (Corona 4GB, kernel 17511)

Seen on the user's own dump of the chip's first 48 MB. CB, CD and the hypervisor
only use the mapped window at 0xC800_0000 and do not notice the difference.

- **Which one.** At 0x8015_D090 the kernel reads 0xEA00_C0FC if the host
  bridge's revision (PCI 0:0.0) is 0x70 or later. If the register is not 0 it
  sets 0x2_0000 in the hardware flags at 0x8017_0000 and uses the eMMC driver
  (0x8008_E400 to 0x8008_F9EC). Without that it looks for a file system through
  the raw NAND controller, without end, at POST 0x79.
- **The controller** has the raw one's address and interrupt (13), and the
  registers of a standard SD host controller, so 0xC0FC is its version. The
  kernel reads the size with command 8 through the data register, and everything
  else with commands 23 and 18 or 25 and ADMA2 descriptors. libxenon's
  `xenon_emmc.c` uses the same registers. The kernel never writes the interrupt
  enables (0x34, 0x38), so they are taken to be on after a reset.
- **Vendor register 0xF0.** Bit 0x20 says that addresses can be in blocks, 0x10
  that they are in bytes now, 0x20_0000 that a reset is done. All three are inferred
  from what the two drivers do.
- **Which image.** `xe-nand` takes an image of exactly 48 MB without spare data for
  an eMMC chip; no raw NAND has that size. **Tradeoff:** only then does the bridge
  have revision 0x70. For the others it stays 0, on the 16 MB Corona too, which
  probably has a later one.
- **User storage** is the rest of the chip and not in the dump. The emulated chip
  ends after 48 MB, which the kernel accepts: it makes no storage of less than
  0x18_0000 blocks (768 MB, 0x8008_EC08), and storage settings show only the hard
  drive.

## What the console writes to its flash (kernels 17511 and 17559)

- **Settings** are a record of 0x800 bytes. At each change the console adds a new
  copy, in the next free place. On raw NAND its pages have block type 0x31, and
  the block with the highest sequence number in its spare bytes is the newest. On
  eMMC each copy has a block of its own. The sectors at 0x2FE_8000 and 0x2FE_C000
  tell by turns where the newest is: a SHA-1 of the rest, a version at 0x18, then
  block and size of the file system (type 0x30), the settings (0x31) and more.
- **Screen.** The width and height for a VGA screen are at 0x164 of that record.
  Zero or 640x480 is a console that was never on one. It asks the SMC for the
  cable with message 0x0F: 0x54 is composite and S-Video with 480 lines, 0x5B VGA.
  With HDMI (0x1C, 0x1E, 0x1F) it does not start: 17559 stops at POST 0x6A,
  before it draws. What it waits for there is not known; it has not asked for an
  HDMI chip by then.
- **The screen's description.** On a VGA cable too, the kernel reads the 128 bytes
  that a screen tells about itself (EDID), through the HDMI chip at 0xB9 and SMC
  message 0x11. Without an answer it tries for more than three seconds before it
  draws, and again when the dashboard starts. `xe-machine/src/screen.rs` answers
  for a screen that takes every size.
- **Where it goes.** The dump stays as it is, and `xe-boot/src/flash.rs` keeps what
  is different for the next start.
- An image made for a glitch chip writes a file and a new list of files at its
  first start.

## Fuses

A console with a NAND dump starts without a listing of its fuses: `xe-machine/src/fuses.rs` makes
the rows. The names and the use of the rows are from Free60 ("Fusesets"), the rest was observed.

| Rows | What we put there |
|---|---|
| 0, 1 | What our three consoles have |
| 2 | One digit, at the highest position that the last CB in the flash accepts ([positions](#older-kernels)) |
| 3 to 6 | The CPU key, each half twice |
| 7 to 11 | A digit for each update, as many as the number of the newest update slot, or one less if `secdata.bin` is still one behind |

- **Stand-in:** a real console has the fuses it burned, so it refuses loaders and updates from before
  them. The emulated one always has the fuses that fit its flash, so an older image of the same
  console starts too.
- **Burning.** An installation burns nothing. At the next start a slot with the next number runs, and
  the console burns its digit, one bit at a time: it sets bit 63 of 0x200_0002_2018, writes 1 to the
  row's address + 8 for each bit from the highest, reads that back and clears bit 63. What is burned
  here lasts until the console is turned off.
- **`secdata.bin`** has the number of updates, too. The hypervisor raises it in a start with an update whose
  digit is not burned yet. If it is further behind, the hypervisor wipes its copy, and the next update ends
  with status C005-0012 (seen with 16202).

## System updates (from 16202 to 17559)

- **Which console it is.** The update has a list of consoles, in a signed part for the hypervisor: the
  high bytes of the CPU's version (PVR), the graphics chip's ID, the version of the video chip, and fuse
  rows 1 and 2. With no match the update ends with 0xC8101005. The slim consoles have PVR 0x0071_0800
  (libxenon, `xb360.c`). The video chip's version is asked through the SMC, message
  `11 10 05 F0 xx F0 FE`: 0x1_0001 on a Trinity and 0x2_0003 on a Corona fit the list.
- **Steps.** The first writes 1632 pages of 0x200 bytes to the flash, among them the new update slot, and
  restarts the console (reason 0x33). The second writes 7616 and restarts it (0x30). The dashboard then
  writes 32.
- **In the middle of a step** the flash does not start any more. So `xe-boot/src/console.rs` keeps the
  flash of an update only once the console restarts. Turned off before that, it is as before that step.
  After the first step the console goes on with the second at its next start, and asks for the drive with
  the update if that is gone.
- **What is offered.** 17559 does not offer 16202, and an image for a glitch chip with 15574 not 17559.
- **Room.** A console with 16 MB needs a hard drive or USB drive with 190 MB free, or the update stops
  after its first restart and says so.
- **Corona with 4 GB.** Once the console has the versions above, 17559 talks to a chip over the SMC's pins
  (0xEA00_1020 to 0xEA00_1040, `xenon_gpio.c` in libxenon) and waits until pin 11 is high.
  **Stand-in:** that pin is always high.
- **What is installed.** `xboxupd.bin` in the update is CF with CG behind it. They go into the slot that is
  not in use, and what has no room there into the file `sysupdate.xexp1` or `sysupdate.xexp2`, by slot.
  The programs named `$flash_…` go into the flash without that, and patches (`.xexp`, `.xttp`) get the
  slot's number, too. All patches from before are deleted.
- **CF is made for the console.** In the decrypted CF the console fills in the blocks of the `sysupdate`
  file (their number at 0x30, then each, 16 bits), the slot at 0x21B, three bytes at 0x21C that are the
  same in all its CFs, the number of the update at 0x21F, and at 0x220 an HMAC-SHA1 with the CPU key over
  all before that, with CF's own key in place of the salt. With the wrong slot there CD takes a trap.
- **A newer CB.** From 13604 to 17559 the console also puts in CB and CD 9231 (seen on a Trinity).
  `xboxupd.bin` has none. It has to: 14719 and 17559 stop behind CB 9188 and 13121, and 15574 and 17559
  behind 9230 and 13180.

## Drives (kernel 17511)

- **SATA.** The DVD drive is at 0xEA00_1200 (bridge interrupt 1), the hard
  drive at 0xEA00_1300 (interrupt 2).
- **Hard drive signature.** Sector 16 describes the drive and is signed by
  Microsoft; the kernel checks it at 0x8010_ACE0. **Stand-in:** drives made
  here carry a note in place of the signature, and `hle.rs` reports the check
  as passed only when it finds that note. The report lists it each time.
- **USB drives (kernel 17559).** The emulated ones are high-speed mass storage
  devices (Bulk-Only Transport, SCSI) in the first two ports of the second EHCI
  host, so they are served from its asynchronous list. The console uses two at
  a time; FATXplorer's author names the same limit.
  - The console formats them itself: a FAT32 volume without a partition table,
    with its storage in the files of a hidden folder. `usb_volume.rs` has the
    layout. What the first file says about the drive is signed with the console's
    key, so xbox-eos reads and fills such a drive but does not make one.
  - It takes 32 GB at most, also of drives with 64, 500 and 2000 GB, whether they
    call themselves removable or not. Dashboards 9199 to 15574 stop at 16 GB:
    9199 showed 16.0 GB free on a 32 GB drive it formatted. A 32 GB drive formatted by
    17559 worked on 16202, but 9199, 12416, 12625, 13604 and 15574 did not read it. They
    list it like a drive without a format. With our own kernel the update 16091 does the
    same, and 16113 is the first to read it.
  - One that is pulled and plugged in again while the console is on leaves the storage settings
    and comes back. A profile that was signed in from it stays signed in, but its package is not
    opened anew. The storage settings still show its name, which the kernel has in memory: it
    keeps the 4 KB pages of files that were read last, 16 at first and 256 once the dashboard
    asks for them with `FscSetCacheElementCount`. In place of its picture there is an exclamation
    mark until the next start. The package itself is whole.
- **Tray.** SMC command 0x8B with 0x60 opens and 0x62 closes. The SMC sends
  event 0x83 with 0x63 opening, 0x60 open, 0x64 closing, 0x62 closed.

## Game discs (kernel 17511)

- **Drive recognition.** The hypervisor makes a mode page (0x28 on this
  console, 0x3B on older ones) at 0x2_50B8 and checks the drive's answer at
  0x2_68A0, with the DVD key from the keyvault. See `dvd_auth.rs`. **Tradeoff:** the emulated
  drive does not check the console's signature on that page.
- **Questions (page 0x29, or 0x24 on older consoles).** The console asks the drive something it has the
  answer to in its NAND (`fcrt.bin`, encrypted with the CPU key).
  **Stand-in:** a real drive computes the answer with a secret in its
  firmware; the emulated one looks it up in the console's own table.
- **Speed (page 0x20).** The first byte is the disc's speed. While it is 0 the
  kernel asks again without end.
- **Game discs.** The kernel (0x8009_B4B0) recognises the drive again, reads
  page 0x3E, whose last 16 bytes are the vector for everything that follows, and
  reads the disc's security sector with READ DVD STRUCTURE. Bytes 0x11 to 0x661
  of it come encrypted with the session key. The hypervisor (0x2_6B10) checks
  Microsoft's signature on it, decrypts the table of questions at 0x304 and asks
  some of them through page 0x3E (made at 0x2_7CF0, checked at 0x2_7298): number
  in byte 5, question in 6 to 9, answer in 10 to 13. Answers that take less than
  50 ms do not count. The question of type 0xE0 is the last; after it the
  drive has to show the game partition. Then the kernel reads 16 blocks from the
  place at 0x100 in the sector, and the hypervisor compares their hash with the one at
  0x108. **Stand-in:** the emulated drive takes the answers from the table
  itself, see `game_disc.rs`. An answer that is an angle has its lowest byte
  first.
- **More angles (page 0x39).** When Halo: Reach starts, the hypervisor asks for
  the angle between two blocks of the disc, several times. The page has 16 bytes
  encrypted with the session key: the first block in bytes 2 to 5, the second in 6
  to 9, and 360 in 12 and 13, where the angle belongs, highest byte first. If the
  drive refuses the page, the game says "This disc is unreadable". The right angles
  are in the hypervisor's memory in plain form, 8 bytes for each: three for each
  block, two for the angle. One question is about blocks that are in no list, and
  the hypervisor accepts any angle under 360 for it. **Stand-in:** the emulated drive takes
  the angles from that list, see `game_disc.rs`.
- **Images without a security sector.** **Stand-in:** the drive shows them with a
  sector of its own, which has a note in place of Microsoft's signature. When
  `hle.rs` finds that note at the hypervisor's check (0x2_0680) it encrypts the
  sector's questions with the console's key, reports the signature as good and
  says so in the report. The rest of the check runs. What it needs:
  - The table has 2 at 0x300, four questions of types 0x14, 0x15, 0x24 or 0x25, one
    or more of type 1, and one of type 0xE0.
  - The 16 blocks at 0x100 are the first of two tables of hashes, with 16 bytes
    of SHA-1 for each piece of 16 blocks. The hypervisor picks up to 12 pieces in a
    row, and 4 have to match. Repacked images do not have these tables, so the
    drive shows its own after the end of the image.
  - The number at 0x460 is the media ID, which programs on the disc have at 0x140 of
    their security information.
  - READ DVD STRUCTURE has to return the physical format (0). Without it the
    dashboard says "This disc is unreadable".
- **Games made only for downloads.** A program lists the media it may start from at
  0x17C of its security information, and the kernel (0x8007_8ED0 in 17559) compares that
  with where it is: 0x16 for a game disc, and one bit in common is enough. Programs on discs
  have 4, those for downloads only 0x1000. If the kernel refuses one, the dashboard shows the
  game, but says "This disc is unreadable" when it is started. **Stand-in:** `hle.rs` reports
  it as allowed when it is on a disc. It finds the check by shape, in 17511 and 17559.
  xeBuild's images for a glitch chip leave the check out by themselves (its
  [published patches](https://github.com/cOzInABox/XeBuild/blob/main/patches/17559/patches_kernel_17559.S)
  say so, and the memory of such an image shows it).

## Keys and packages (kernel 17511)

- **Keys to games.** The hypervisor reads a 64-bit register of the CPU's security
  engine (0x200_0002_50B8, at 0x2DC0) into address 0x18 and makes the keys to
  programs and question tables from it with HMAC-SHA1 (0x3F88), also described
  in [InvoxiPlayGames' notes](https://github.com/InvoxiPlayGames/x360-research/blob/master/official-software/hypervisor/key_derivation.md).
  With the wrong value the question table decrypts to noise, and the kernel treats
  the disc as a data disc.
- **Packages.** The system software (0x8167_C468) hashes the 16 license entries,
  content id and header size (0x22C to 0x344) and has the kernel check
  Microsoft's signature on that. If it fails, storage settings show the package
  as "Corrupted" and My Games says "Can't launch", without reading the drive
  again. A package as Microsoft's servers send it has empty license entries and
  a signature that does not decrypt to anything well formed. The system update
  on the same game's disc passes with the same key, so the check itself works.
  A first entry of all ones means anyone may use the package.

## Kernel 17559

The newest version (November 2019). It starts to the dashboard and runs game discs
like 17511, on the Corona 16 MB, the Corona 4 GB and the Trinity. The stand-ins look for
their routines by shape and find them. The kernel's addresses above are those of 17511
and differ in 17559; the routines checked in the hypervisor have not moved, but the mode page
(0x2_50B8) is made at 0x2_4D58.

The images were not dumped: xeBuild made them as type `retail` from the same consoles'
17511 dumps and Microsoft's update.

### Region (Trinity)

Seen with values changed in the emulator only, never in a dump.

- **Where it is.** The region for games is 16 bits in the keyvault (0xC8). They reach
  `ExConsoleGameRegion` and address 0x8E03_8602, which the hypervisor shares with programs. The settings
  for television (category 2, number 2), games (3) and DVDs (4) come from the block of settings that
  belongs to the SMC, which has no signature. Changed there, `ExGetXConfigSetting` answers the new
  ones, and `ExConsoleGameRegion` stays.
- **It cannot be changed in a stock image.** With another region in the keyvault, and its hash made again
  with the CPU key, `ExConsoleGameRegion` is 0x8000 and the dashboard does not come up. That is why
  the setting for the region leaves consoles with a NAND dump alone. xeBuild's image for a glitch chip
  takes it.
- **Which titles start.** A program has 32 bits for regions at 0x178 of its security information. The high
  byte of the console's region picks one of those four bytes, counted from the lowest, and one bit in common
  with the low byte is enough. Only the number at 0x8E03_8602 counts. For another region `XexLoadExecutable`
  returns 0xC005_0001, and the dashboard says "Wrong Region". The signature is checked first. An
  exception is 0x0102: such a console starts everything with any bit in the second byte. xeBuild's image
  starts games of all regions.
- **Television.** The seventh word of `VdQueryVideoMode` is 1, 2 or 3 for the settings 0x100 (NTSC-M),
  0x200 (NTSC-J) and 0x300 (PAL). Over VGA there are 59.94 pictures a second with each.
- **A console that nobody has set up** answers 0 for its language (category 3, number 9) and its country
  (3, 0xE), seen with the pages of its settings (type 0x31) blank. The initial setup then goes by the
  region: Japanese and Japan for 0x0101, Korea for 0x01FC, the United Kingdom for 0x02FE and Australia for
  0x0201 (seen with our own kernel and Microsoft's update).

The numbers of each region are in `crates/xe-boot/src/region.rs`, with where they come from.

### What a user sets in the dashboard (17559)

Each was changed in the dashboard and what the console kept was compared, with a system update and on the
Trinity. "Number" is the one in category 3 of `ExGetXConfigSetting`, "at" the place in the record of 0x800
bytes on the console. That record has no checksum: only the error correction of its pages tells that it is whole.

| Setting | Number | At | Values |
|---|---|---|---|
| Time zone | 1 to 7 | 0x08 to 0x20 | minutes to add for Greenwich's time, the two names, when standard time and daylight saving begin (month, week or 5 for the last, weekday, hour), and minutes to add in each |
| Language | 9 | 0x2C | 1 English, 2 Japanese, 3 German, 4 French, 5 Spanish, 6 Italian, 7 Korean, 8 and 17 Chinese, 9 Portuguese, 11 Polish, 12 Russian, 13 Swedish, 14 Turkish, 15 Norwegian, 16 Dutch |
| Screen format | 0xA | 0x30 | 0x1_0000 for a wide screen, only offered with 640x480, 1024x768 and 1280x1024 |
| Digital output | 0xB | 0x34 | |
| Many | 0xC | 0x38 | see below |
| Country | 0xE | 0x40 | as in Xenia's `xconfig.h`, and 111 for "Other" |
| Size of the picture | 0x13 with HDMI | 0x164 with VGA | width and height in 16 bits each; for 1080 lines the height is -1080 |
| Reference levels | 0x29 | 0x1E8 with VGA | 0x200 intermediate, 0x100 expanded (HDMI) |
| Auto-off | 2 of category 7 | 0x20A | 0x003C after an hour, 0x8168 after six, 0x8000 never |

- **The bits of 0xC:** 0x2 no daylight saving, 0x8 a day of 24 hours, 0x40 the initial setup is done, 0x100 no
  sounds in the dashboard, 0x2000 start the disc in the drive, 0x2_0000 start Media Center. 0x8000 comes with
  the answers in the setup.
- **The initial setup** asks for the language, the country, content controls and the network, not for the time
  zone. A console with only the language, the country and 0x40 starts right into the dashboard. Without 0x40
  the setup is there again, but with 0x8000 only its last page.
- **A wide screen with 640x480** makes the console draw 1280x720.
- **Reference levels** say how bright the signal to the screen is. The picture in memory stays the same.

## Older kernels

We tried eight kernels from 9199 to 16202. xeBuild made the images from the three consoles' 17511
backups. [CONSOLES.md](CONSOLES.md#what-we-tried) lists the results for each console.

- **Fuse row 2 picks the loaders.** A loader's header has its type at 0x3B0, a sequence number at
  0x3B1 and a 16-bit mask at 0x3B2. The mask says at which positions the last digit burned in
  row 2 may be. All three consoles are at position 4.

  | CB_B | Positions |
  |---|---|
  | 9188 (Trinity) | 1 |
  | 9230 (Trinity) | 1, 3 |
  | 9231 (Trinity) | 1, 3, 4 |
  | 13121 (Corona) | 2 |
  | 13180 (Corona) | 2, 3 |
  | 13181, 13182 (Corona) | 2, 3, 4 |

  With fuses that a loader does not accept, the boot ends at POST 0xA0, or CB_A refuses CB_B.
- **Kernels up to 14719 do not start behind 9231 or 13181.** Their hypervisor reads CB_B from the
  flash again, decrypts and hashes it. It does not know that these loaders mix CB_A's header into
  the key, so the hash differs and it stops: POST 0x69, then 0xFF. That is the console's own check.
  14719 starts behind 9230 on the Trinity and 13180 on the Coronas. Behind 9188 on the Trinity,
  13604, 13599, 12625, 12416 and 9199 start. Behind 13121 on the Coronas, 13604 and 13599 start.
  On the consoles themselves only 15574 and later would start, because of row 2.
- **12416 and 12625 stop in CD on both Coronas.** CD 12905 stops at POST 0xB9 and CD 13181 takes a
  trap. We do not know why. 9199 was not tried on a Corona.
- **Hard drive signature (9199, 12416, 12625).** These kernels do not call the routine that newer ones
  use. They copy sector 16 to the stack, decrypt the signature there and compare 0x100 bytes.
  `hle.rs` knows both forms.
- **XMA contexts (9199).** Before it changes a context, the kernel waits until the low 9 bits of the
  current context register (physical 0x200_EA00_1818) differ from that context's number. It ignores
  the busy bit. An idle decoder has to report a number that no context has.
- **Boot animation.** The kernels we tried up to 13604 poll without a pause hint. Reaching the
  dashboard took 13 to 26 billion instructions. `--parallel` helps.

## Images for a glitch chip (RGH)

Seen on the images xeBuild made for the user's three consoles (type `glitch2`, 17559).

- **What stops them.** CB_A (10918 on the Coronas, 9188 on the Trinity) hashes CB_B and
  compares the result with the hash it carries, between POST 0xDA and 0xDB. CB_B is
  changed in these images, so CB_A panics with 0xF2. On the console a chip disturbs the
  CPU at that moment. **Stand-in:** `hle.rs` makes the result of the comparison
  "equal", and the report says so. CB_A 13181 and 9231 of the stock images
  do not have this code, so nothing changes for them.
- **Coronas have a stage more.** CB_A loads a CB of 0x400 bytes (15432), which loads
  the real CB_B (13121). It does so by a key scheme `xeos nand` does not know, so
  the tool shows the loaders after CB_A as encrypted.
- **CD's signature check** is the same as in stock images, but built differently: CD
  12905 returns 0 for a valid signature and -1 for a bad one, CD 9452 and 13181 return
  1 and 0. The stand-in goes by what the routine returns for a key of the wrong size.
- After that nothing else is needed. The kernel, DashLaunch and the dashboard run, and so
  do game discs. The kernel has no hard drive signature check that `hle.rs` can find, and
  it takes the drives made here as they are.
- **XeLL** starts instead of the kernel if the SMC says that the eject button turned the
  console on: command 0x01 answers 0x12 instead of 0x11 (values from the Free60 wiki,
  "SMC Command 0x01"). `--eject` does that. Stock images start as usual then.
- XeLL then shows the keys as in the user's files and the fuses [made here](#fuses). It looks for a
  network for about 20 s first. It knows a Trinity and a Corona with 4 GB by their names.
- **Homebrew.** XeXMenu 1.2 starts from the dashboard's list of games, and Freestyle Dash
  3.0.775 from XeXMenu or from `launch.ini` on the hard drive, which DashLaunch reads.
  Both show the drive's files. Call of Duty 4 starts from Freestyle Dash.
