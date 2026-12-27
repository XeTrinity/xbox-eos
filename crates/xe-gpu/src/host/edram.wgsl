// Moving tiles between the EDRAM buffer and the host's render targets. The
// mask says which tiles: others in the same rows may be newer elsewhere.
//
// SOURCE stands for the texture type, SAMPLE for how to index it.

struct Transfer {
    surface: Surface,
    // First pixel row and the pixels per row.
    top: u32,
    width: u32,
    // Bits for a stencil pass. For one that loads depth, 1 if the draw needs
    // the highest value that rounds to the bits.
    bit: u32,
    // Depth is 20e4 float.
    float: u32,
    mask: array<vec4u, 16>,
}
@group(0) @binding(0) var<storage, EDRAM_ACCESS> edram: array<u32>;
@group(0) @binding(1) var<uniform> t: Transfer;

fn wanted(x: u32, y: u32) -> bool {
    if x >= t.surface.width { return false; }
    let tile = tile_of(t.surface, x, y);
    return (t.mask[tile / 128u][tile / 32u % 4u] >> (tile % 32u) & 1u) != 0u;
}

fn depth_bits(z: f32) -> u32 {
    // The host keeps float depth at half its value, to reach 2.
    if t.float != 0u { return small(2.0 * z, 20u, 4u, 15) & 0xFFFFFFu; }
    return depth24(z);
}

// Whether a clear came after this depth (fill.wgsl). It may be -0.
fn aside(z: f32) -> bool {
    return bitcast<u32>(z) >> 31u != 0u;
}

fn stands_for(z: f32, v: u32) -> bool {
    return !aside(z) && depth_bits(z) == v;
}

fn from_depth_bits(v: u32) -> f32 {
    if t.float != 0u { return 0.5 * from_20e4(v); }
    return from_depth24(v);
}

// The highest or lowest float depth that rounds to these bits.
fn end_of(v: u32, high: bool) -> f32 {
    let z = from_depth_bits(v);
    if v == select(0u, 0xFFFFFFu, high) { return z; }
    let half = 0.5 * (z + from_depth_bits(select(v - 1u, v + 1u, high)));
    // What is halfway goes to the even one.
    if (v & 1u) == 0u { return half; }
    return bitcast<f32>(select(bitcast<u32>(half) + 1u, bitcast<u32>(half) - 1u, high));
}

fn loaded(z: f32, v: u32) -> bool {
    if t.float != 0u { return z == end_of(v, false) || z == end_of(v, true); }
    return z == from_depth_bits(v);
}

//#store_color
@group(0) @binding(2) var source: SOURCE<f32>;
@group(0) @binding(3) var<storage, read_write> depths: array<f32>;

fn put_word(w: u32, v: u32) {
    // A game may clear depth and then draw a copy of it back as colour. The
    // depth that was set aside then stands for the same bits as before. Tiles
    // also pass through here unchanged, and those stay cleared.
    let z = depths[w];
    if aside(z) && (edram[w] ^ v) >> 8u != 0u { depths[w] = abs(z); }
    edram[w] = v;
}

@compute @workgroup_size(8, 8)
fn store_color(@builtin(global_invocation_id) id: vec3u) {
    let p = vec2u(id.x, id.y + t.top);
    if p.x >= t.width { return; }
    for (var n = 0u; n < 1u << (t.surface.msaa_x + t.surface.msaa_y); n++) {
        let at = sample_at(t.surface, p, n);
        if !wanted(at.x, at.y) { continue; }
        let v = store_target(t.surface.format, textureLoad(source, p, SAMPLE));
        let w = word_of(t.surface, at.x, at.y);
        put_word(w, v.x);
        if t.surface.words == 2u { put_word(w + 1u, v.y); }
    }
}

//#store_depth
@group(0) @binding(2) var source: DEPTH_SOURCE;
@group(0) @binding(3) var stencil: SOURCE<u32>;
@group(0) @binding(4) var<storage, read_write> depths: array<f32>;
@compute @workgroup_size(8, 8)
fn store_depth(@builtin(global_invocation_id) id: vec3u) {
    let p = vec2u(id.x, id.y + t.top);
    if p.x >= t.width { return; }
    for (var n = 0u; n < 1u << (t.surface.msaa_x + t.surface.msaa_y); n++) {
        let at = sample_at(t.surface, p, n);
        if !wanted(at.x, at.y) { continue; }
        let z = textureLoad(source, p, SAMPLE);
        let w = word_of(t.surface, at.x, at.y);
        let v = depth_bits(z);
        edram[w] = v << 8u | textureLoad(stencil, p, SAMPLE).x & 0xFFu;
        // Tiles pass through surfaces with the other kind of depth unchanged
        // when a draw's scissor is open: leave them what they had.
        let cleared = aside(depths[w]) && z == from_depth_bits(v);
        if !cleared && !loaded(z, v) || stands_for(depths[w], v) { depths[w] = z; }
    }
}

//#load
@group(0) @binding(2) var<storage, read> depths: array<f32>;

@vertex
fn cover(@builtin(vertex_index) n: u32) -> @builtin(position) vec4f {
    return vec4f(f32(n & 1u) * 4.0 - 1.0, f32(n >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

fn word_at(p: vec4f, sample: u32) -> u32 {
    let at = sample_at(t.surface, vec2u(p.xy), host_sample(t.surface, sample));
    if !wanted(at.x, at.y) { discard; }
    return word_of(t.surface, at.x, at.y);
}

fn fetch(p: vec4f, sample: u32) -> vec2u {
    let w = word_at(p, sample);
    return vec2u(edram[w], edram[w + t.surface.words - 1u]);
}

@fragment
fn load_color(@builtin(position) p: vec4f, @builtin(sample_index) sample: u32) -> @location(0) vec4f {
    return load_target(t.surface.format, fetch(p, sample));
}

@fragment
fn load_depth(@builtin(position) p: vec4f, @builtin(sample_index) sample: u32) -> @builtin(frag_depth) f32 {
    let w = word_at(p, sample);
    let v = edram[w] >> 8u;
    // A surface that is drawn again must find the depth it left, not that
    // depth in 24 bits, or half its pixels are behind themselves.
    let z = depths[w];
    if stands_for(z, v) { return z; }
    // Something else was in its place in between, as happens to the rows that
    // Halo 4 draws a picture's second part over. The console compares rounded
    // depth, and so does this: what rounds to v is not below its lowest value.
    // A clear is exact.
    if t.float != 0u && !aside(z) { return end_of(v, t.bit != 0u); }
    return from_depth_bits(v);
}

@fragment
fn load_stencil(@builtin(position) p: vec4f, @builtin(sample_index) sample: u32) {
    if (fetch(p, sample).x & t.bit) == 0u { discard; }
}
