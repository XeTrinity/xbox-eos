//! Signatures of the traffic between the GPU and its embedded DRAM die.
//!
//! Both ends of the link checksum what crosses it, per memory channel, and
//! the kernel's start-up test compares those checksums with known answers
//! for a fixed pattern. The checksum itself is undocumented, so it is not
//! computed here. The renderer keeps its own hash of the pixels that went
//! through embedded DRAM; when that is the hash of a pattern whose real
//! signature is known, the real signature is returned, and otherwise a value
//! derived from the hash, which fails the test like corrupted data would.

/// Hash of the resolved pixels, signatures towards the EDRAM, and back.
type Known = (u64, [u32; 4], [u32; 4]);

const KNOWN: [Known; 2] = [
    (0xAE57_4611_CAE4_DF53, [0xEBBC_B7D0, 0xB759_9E02, 0x0AEA_2A7A, 0x2CAB_D6B8], [0xE57C_27BE, 0x43FA_90AA, 0x9D06_5F66, 0x360A_6AD8]),
    (0x49BF_5C72_DF8C_5209, [0xE401_B0D5, 0x2C08_1B28, 0x586B_D0A8, 0x95C9_D7BE], [0x3DCE_3042, 0x8EA4_33FC, 0x1A60_7013, 0x9951_02F9]),
];

/// The four places a signature can be read, in the order the driver reads
/// them. Each gives six words per pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Port {
    /// The EDRAM die's own registers, words 0-3.
    DieIn,
    DieOut,
    /// The GPU's end of the link, words 1-4.
    GpuOut,
    GpuIn,
}

#[derive(Debug, Default)]
pub struct Link {
    pos: [u32; 4],
}

impl Link {
    /// Next word from a port, and whether that ends the pass: the hash
    /// starts over once every port has been read out.
    pub fn read(&mut self, port: Port, hash: u64) -> (u32, bool) {
        let pos = &mut self.pos[port as usize];
        let n = *pos;
        *pos = (n + 1) % 6;
        let channel = match port {
            Port::DieIn | Port::DieOut => n,
            Port::GpuOut | Port::GpuIn => n.wrapping_sub(1),
        };
        let out = matches!(port, Port::DieIn | Port::GpuOut);
        let word = if channel > 3 {
            0
        } else if let Some(k) = KNOWN.iter().find(|k| k.0 == hash) {
            (if out { k.1 } else { k.2 })[channel as usize]
        } else {
            (hash.rotate_left(16 * channel + 8 * out as u32) as u32).wrapping_mul(0x9E37_79B1)
        };
        (word, port == Port::GpuIn && n == 5)
    }
}

xe_state::state!(Link { pos });
