//! Shows a console its own `security_value` (see docs/KEYS.md): 16 hex digits
//! across the screen. XeLL loads it from a USB stick as `xenon.elf`.
//!
//! It only reads: one register of the CPU and where XeLL's picture is.

#![no_std]
#![no_main]

use core::arch::global_asm;
use core::ptr::write_volatile;

// XeLL starts thread 0 at the first byte and the others at 0x60, all in real
// mode, after writing the program's name and arguments at 8.
// `.long`s are 64-bit instructions, which the assembler does not take for a
// 32-bit target.
global_asm!(
    r#"
    .section .start, "ax"
    .globl _start
_start:
    b 1f
    . = 0x40
1:  mfmsr 9
    .long 0x79290040            # clrldi 9, 9, 1: 32-bit mode
    .long 0x7D200164            # mtmsrd 9
    isync
    b 6f
    . = 0x60
2:  or 31, 31, 31
    b 2b
6:  lis 1, 0x12
    addi 1, 1, -64
    li 0, 0
    stw 0, 0(1)
    b main

    # Both take the low half of an address in the CPU's register space.
    .globl register32
register32:
    li 4, 0
    b 3f
    .globl register64
register64:
    li 4, 1
3:  mfmsr 9
    li 10, 1
    .long 0x794AF806            # sldi 10, 10, 63
    or 10, 10, 9
    .long 0x7D400164            # mtmsrd 10
    isync
    lis 11, 0x8000
    ori 11, 11, 0x0200
    .long 0x796B07C6            # sldi 11, 11, 32
    .long 0x78630020            # clrldi 3, 3, 32
    or 11, 11, 3
    cmpwi 4, 0
    beq 4f
    # A narrower load of the security engine locks the console up.
    .long 0xE8AB0000            # ld 5, 0(11)
    sync
    mr 4, 5
    .long 0x78A30022            # srdi 3, 5, 32
    b 5f
4:  lwz 3, 0(11)
    sync
5:  .long 0x7D200164            # mtmsrd 9
    isync
    blr
"#
);

unsafe extern "C" {
    fn register32(at: u32) -> u32;
    fn register64(at: u32) -> u64;
}

const SECURITY_VALUE: u32 = 0x0002_50B8;
const PICTURE: u32 = 0xEC80_6110;
const WIDTH: u32 = 0xEC80_6134;
const HEIGHT: u32 = 0xEC80_6138;

/// Rows of five dots, for 0 to F.
const DIGITS: [[u8; 7]; 16] = [
    [14, 17, 19, 21, 25, 17, 14],
    [4, 12, 4, 4, 4, 4, 14],
    [14, 17, 1, 2, 4, 8, 31],
    [31, 2, 4, 2, 1, 17, 14],
    [2, 6, 10, 18, 31, 2, 2],
    [31, 16, 30, 1, 1, 17, 14],
    [6, 8, 16, 30, 17, 17, 14],
    [31, 1, 2, 4, 8, 8, 8],
    [14, 17, 17, 14, 17, 17, 14],
    [14, 17, 17, 15, 1, 2, 12],
    [14, 17, 17, 31, 17, 17, 17],
    [30, 17, 17, 30, 17, 17, 30],
    [14, 17, 16, 16, 16, 17, 14],
    [30, 17, 17, 17, 17, 17, 30],
    [31, 16, 16, 30, 16, 16, 31],
    [31, 16, 16, 30, 16, 16, 16],
];

struct Screen {
    base: u32,
    width: u32,
    height: u32,
}

impl Screen {
    fn dot(&self, x: u32, y: u32, color: u32) {
        let pitch = (self.width + 31) & !31;
        let tile = (y >> 5) * 32 * pitch + ((x >> 5) << 10);
        let within = (x & 3) + ((y & 1) << 2) + (((x & 31) >> 2) << 3) + (((y & 31) >> 1) << 6);
        let at = self.base + 4 * ((tile + within) ^ ((y & 8) << 2));
        // SAFETY: inside the picture XeLL shows, in memory nothing else uses.
        unsafe {
            write_volatile(at as *mut u32, color);
            core::arch::asm!("dcbst 0, {}", in(reg_nonzero) at);
        }
    }

    fn fill(&self, x: u32, y: u32, w: u32, h: u32, color: u32) {
        for y in y..(y + h).min(self.height) {
            for x in x..(x + w).min(self.width) {
                self.dot(x, y, color);
            }
        }
    }
}

const WHITE: u32 = 0xFFFF_FFFF;

#[unsafe(no_mangle)]
extern "C" fn main() -> ! {
    // SAFETY: these registers can be read at any time.
    let s = unsafe { Screen { base: register32(PICTURE) & 0x1FFF_FFFF, width: register32(WIDTH), height: register32(HEIGHT) } };
    s.fill(0, 0, s.width, s.height, 0);
    // Sixteen digits six dots wide, with a digit's room between groups of
    // four and at both ends.
    let dot = s.width / (21 * 6);
    let y = s.height / 2 - 4 * dot;
    // A line to show that the program runs, in case the register does not answer.
    s.fill(6 * dot, y + 10 * dot, s.width - 12 * dot, dot, WHITE);
    // SAFETY: read with one 64-bit load, twice like the console's own code.
    let value = unsafe {
        register64(SECURITY_VALUE);
        register64(SECURITY_VALUE)
    };
    for n in 0..16 {
        let digit = &DIGITS[(value >> (60 - 4 * n) & 15) as usize & 15];
        let left = (1 + n + n / 4) * 6 * dot;
        for (row, dots) in digit.iter().enumerate() {
            for column in 0..5 {
                if dots >> (4 - column) & 1 != 0 {
                    s.fill(left + column * dot, y + row as u32 * dot, dot, dot, WHITE);
                }
            }
        }
    }
    loop {}
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
