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
    number: u32,
}
@group(0) @binding(0) var<storage, read> edram: array<u32>;
@group(0) @binding(1) var<uniform> c: Copy;
@group(0) @binding(2) var<storage, read_write> mem: array<atomic<u32>>;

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
    return encode_as(v, c.format, c.number);
}

@compute @workgroup_size(8, 8)
fn resolve(@builtin(global_invocation_id) id: vec3u) {
    // Groups start on multiples of 8.
    let p = id.xy + (c.area.xy & vec2u(~7u));
    if any(p < c.area.xy) || any(p >= c.area.zw) { return; }
    let v = pixel(p);
    let log2 = log2_size(c.format);
    var at = 0u;
    if c.volume != 0u { at = tiled_3d(p.x, p.y, c.slice, c.pitch, c.height, log2); } else { at = tiled_2d(p.x, p.y, c.pitch, log2); }
    at = (c.base + at) & 0x1FFFFFFFu;
    store(at, v, log2, c.endian);
}
