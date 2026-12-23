// Adding up the samples that passed, and writing the sum to guest memory.

struct Tally {
    // Counts to add.
    count: u32,
    // Where in memory the report goes, in words, if anywhere.
    at: u32,
}
@group(0) @binding(0) var<storage, read> counts: array<vec2u>;
@group(0) @binding(1) var<uniform> t: Tally;
@group(0) @binding(2) var<storage, read_write> total: array<u32>;
@group(0) @binding(3) var<storage, read_write> memory: array<u32>;

@compute @workgroup_size(1)
fn tally() {
    var sum = total[0];
    for (var n = 0u; n < t.count; n++) { sum += counts[n].x; }
    total[0] = sum;
    if t.at == 0xFFFFFFFFu { return; }
    for (var n = 0u; n < 8u; n++) { memory[t.at + n] = 0u; }
    memory[t.at + 4u] = sum;
}
