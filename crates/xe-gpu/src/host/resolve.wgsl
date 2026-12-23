// Copying pixels from the EDRAM buffer to guest memory.

struct Copy {
    surface: Surface,
    // Left, top, right, bottom.
    area: vec4u,
    base: u32,
    pitch: u32,
    height: u32,
    volume: u32,
    slice: u32,
    endian: u32,
    format: u32,
    swap: u32,
    // First sample and number of samples to average.
    first: u32,
    count: u32,
    scale: f32,
    float: u32,
}
@group(0) @binding(0) var<storage, read> edram: array<u32>;
@group(0) @binding(1) var<uniform> c: Copy;
@group(0) @binding(2) var<storage, read_write> mem: array<atomic<u32>>;

fn encode(v: vec4f) -> vec4u {
    switch c.format {
        case 2u, 8u, 9u { return vec4u(put(v.x, 8u), 0u, 0u, 0u); }
        case 3u { return vec4u(put(v.x, 5u) | put(v.y, 5u) << 5u | put(v.z, 5u) << 10u | put(v.w, 1u) << 15u, 0u, 0u, 0u); }
        case 4u { return vec4u(put(v.x, 5u) | put(v.y, 6u) << 5u | put(v.z, 5u) << 11u, 0u, 0u, 0u); }
        case 5u { return vec4u(put(v.x, 5u) | put(v.y, 5u) << 5u | put(v.z, 6u) << 10u, 0u, 0u, 0u); }
        case 6u, 14u, 50u { return vec4u(put(v.x, 8u) | put(v.y, 8u) << 8u | put(v.z, 8u) << 16u | put(v.w, 8u) << 24u, 0u, 0u, 0u); }
        case 7u, 54u { return vec4u(put(v.x, 10u) | put(v.y, 10u) << 10u | put(v.z, 10u) << 20u | put(v.w, 2u) << 30u, 0u, 0u, 0u); }
        case 10u { return vec4u(put(v.x, 8u) | put(v.y, 8u) << 8u, 0u, 0u, 0u); }
        case 15u { return vec4u(put(v.x, 4u) | put(v.y, 4u) << 4u | put(v.z, 4u) << 8u | put(v.w, 4u) << 12u, 0u, 0u, 0u); }
        case 16u, 55u { return vec4u(put(v.x, 11u) | put(v.y, 11u) << 11u | put(v.z, 10u) << 22u, 0u, 0u, 0u); }
        case 17u, 56u { return vec4u(put(v.x, 10u) | put(v.y, 11u) << 10u | put(v.z, 11u) << 21u, 0u, 0u, 0u); }
        case 24u { return vec4u(put(v.x, 16u), 0u, 0u, 0u); }
        case 25u { return vec4u(put(v.x, 16u) | put(v.y, 16u) << 16u, 0u, 0u, 0u); }
        case 26u { return vec4u(put(v.x, 16u) | put(v.y, 16u) << 16u, put(v.z, 16u) | put(v.w, 16u) << 16u, 0u, 0u); }
        case 27u, 30u { return vec4u(to_half(v.x), 0u, 0u, 0u); }
        case 28u, 31u { return vec4u(to_half(v.x) | to_half(v.y) << 16u, 0u, 0u, 0u); }
        case 29u, 32u { return vec4u(to_half(v.x) | to_half(v.y) << 16u, to_half(v.z) | to_half(v.w) << 16u, 0u, 0u); }
        case 36u { return vec4u(bitcast<u32>(v.x), 0u, 0u, 0u); }
        case 37u { return vec4u(bitcast<vec2u>(v.xy), 0u, 0u); }
        default { return bitcast<vec4u>(v); }
    }
}

fn log2_size() -> u32 {
    switch c.format {
        case 2u, 8u, 9u { return 0u; }
        case 3u, 4u, 5u, 10u, 15u, 24u, 27u, 30u { return 1u; }
        case 26u, 29u, 32u, 37u { return 3u; }
        case 38u { return 4u; }
        default { return 2u; }
    }
}

fn pixel(p: vec2u) -> vec4u {
    let samples = 1u << (c.surface.msaa_x + c.surface.msaa_y);
    if c.surface.depth != 0u {
        let at = sample_at(c.surface, p, c.first % samples);
        let raw = edram[word_of(c.surface, at.x, at.y)];
        if c.format != 36u { return vec4u(raw, 0u, 0u, 0u); }
        if c.float != 0u { return vec4u(bitcast<u32>(from_20e4(raw >> 8u)), 0u, 0u, 0u); }
        return vec4u(bitcast<u32>(from_depth24(raw >> 8u)), 0u, 0u, 0u);
    }
    var v = vec4f();
    for (var n = 0u; n < c.count; n++) {
        let at = sample_at(c.surface, p, (c.first + n) % samples);
        let w = word_of(c.surface, at.x, at.y);
        v += load_target(c.surface.format, vec2u(edram[w], edram[w + c.surface.words - 1u])) / f32(c.count);
    }
    // The gamma format is copied still encoded.
    if c.surface.format == 1u { v = vec4f(to_gamma(v.x), to_gamma(v.y), to_gamma(v.z), v.w); }
    v *= c.scale;
    if c.swap != 0u { v = v.zyxw; }
    return encode(v);
}

@compute @workgroup_size(8, 8)
fn resolve(@builtin(global_invocation_id) id: vec3u) {
    // Groups start on multiples of 8.
    let p = id.xy + (c.area.xy & vec2u(~7u));
    if any(p < c.area.xy) || any(p >= c.area.zw) { return; }
    let v = pixel(p);
    let log2 = log2_size();
    var at = 0u;
    if c.volume != 0u { at = tiled_3d(p.x, p.y, c.slice, c.pitch, c.height, log2); } else { at = tiled_2d(p.x, p.y, c.pitch, log2); }
    at = (c.base + at) & 0x1FFFFFFFu;
    if log2 < 2u {
        // Several pixels share the word; each changes its own bits.
        let bits = 8u << log2;
        let shift = (at & 3u) * 8u;
        let mask = swap(((1u << bits) - 1u) << shift, c.endian);
        atomicAnd(&mem[at >> 2u], ~mask);
        atomicOr(&mem[at >> 2u], swap(v.x << shift, c.endian));
        return;
    }
    let words = 1u << (log2 - 2u);
    // 8-in-64 and 8-in-128 also reverse the words, and leave smaller
    // pixels alone.
    var turn = 0u;
    var mode = c.endian;
    if c.endian >= 4u {
        turn = select(1u, 3u, c.endian == 5u);
        mode = 2u;
        if words <= turn { turn = 0u; mode = 0u; }
    }
    for (var n = 0u; n < words; n++) {
        atomicStore(&mem[(at >> 2u) + n], swap(v[n ^ turn], mode));
    }
}
