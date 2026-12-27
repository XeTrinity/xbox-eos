// Decoding one mip level of a guest texture (Texture::decode, format.rs).
//
// TARGET stands for the storage texture type, PLACE for the coordinate.

struct Level {
    base: u32,
    // In blocks.
    pitch: u32,
    height: u32,
    // Bytes from one slice to the next, outside volumes.
    slice: u32,
    // Position in a packed mip tail.
    tail: vec2u,
    tiled: u32,
    volume: u32,
    size: vec3u,
    format: u32,
    // log2 of the block's width, height and bytes.
    block: vec3u,
    endian: u32,
    signs: vec4u,
    widths: vec4u,
    integer: u32,
    no_zero: u32,
    // The format has this many; the last one takes the place of the others.
    components: u32,
}
@group(0) @binding(0) var<storage, read> mem: array<u32>;
@group(0) @binding(1) var<uniform> l: Level;
@group(0) @binding(2) var target_: TARGET;

fn rgb565(c: u32) -> vec3f {
    return vec3f(un(c, 11u, 5u), un(c, 5u, 6u), un(c, 0u, 5u));
}

fn dxt_color(b: vec2u, n: u32, four: bool) -> vec4f {
    let c0 = b.x & 0xFFFFu;
    let c1 = b.x >> 16u;
    let p = vec4f(rgb565(c0), 1.0);
    let q = vec4f(rgb565(c1), 1.0);
    let s = b.y >> (2u * n) & 3u;
    switch s {
        case 0u { return p; }
        case 1u { return q; }
        case 2u { if four || c0 > c1 { return vec4f(p.xyz * (2.0 / 3.0) + q.xyz * (1.0 / 3.0), 1.0); } return vec4f(p.xyz * 0.5 + q.xyz * 0.5, 1.0); }
        default { if four || c0 > c1 { return vec4f(p.xyz * (1.0 / 3.0) + q.xyz * (2.0 / 3.0), 1.0); } return vec4f(); }
    }
}

fn dxt_channel(b: vec2u, n: u32) -> f32 {
    let i0 = b.x & 0xFFu;
    let i1 = b.x >> 8u & 0xFFu;
    let at = 16u + 3u * n;
    var k = 0u;
    if at < 32u { k = b.x >> at; if at > 29u { k |= b.y << (32u - at); } } else { k = b.y >> (at - 32u); }
    k &= 7u;
    let a0 = f32(i0) / 255.0;
    let a1 = f32(i1) / 255.0;
    if k == 0u { return a0; }
    if k == 1u { return a1; }
    if i0 > i1 { return (a0 * f32(8u - k) + a1 * f32(k - 1u)) / 7.0; }
    if k == 6u { return 0.0; }
    if k == 7u { return 1.0; }
    return (a0 * f32(6u - k) + a1 * f32(k - 1u)) / 5.0;
}

fn nibble(b: vec2u, n: u32) -> u32 {
    return b[n >> 3u] >> (4u * (n & 7u)) & 15u;
}

// Texel (x, y) of a block, by the format's components.
fn decode(b: vec4u, x: u32, y: u32) -> vec4f {
    let v = b.x;
    let n = 4u * y + x;
    switch l.format {
        case 0u { return vec4f(f32(v >> (7u - x) & 1u), 0.0, 0.0, 0.0); }
        case 1u { return vec4f(f32(v >> x & 1u), 0.0, 0.0, 0.0); }
        case 2u, 8u, 9u { return vec4f(un(v, 0u, 8u), 0.0, 0.0, 0.0); }
        case 3u { return vec4f(un(v, 0u, 5u), un(v, 5u, 5u), un(v, 10u, 5u), un(v, 15u, 1u)); }
        case 4u { return vec4f(un(v, 0u, 5u), un(v, 5u, 6u), un(v, 11u, 5u), 0.0); }
        case 5u { return vec4f(un(v, 0u, 5u), un(v, 5u, 5u), un(v, 10u, 6u), 0.0); }
        case 6u, 14u, 50u { return vec4f(un(v, 0u, 8u), un(v, 8u, 8u), un(v, 16u, 8u), un(v, 24u, 8u)); }
        case 7u, 54u { return vec4f(un(v, 0u, 10u), un(v, 10u, 10u), un(v, 20u, 10u), un(v, 30u, 2u)); }
        case 10u { return vec4f(un(v, 0u, 8u), un(v, 8u, 8u), 0.0, 0.0); }
        case 11u { return vec4f(un(v, 0u, 8u), un(v, 8u + 16u * x, 8u), un(v, 16u, 8u), 1.0); }
        case 12u { return vec4f(un(v, 8u, 8u), un(v, 16u * x, 8u), un(v, 24u, 8u), 1.0); }
        case 15u { return vec4f(un(v, 0u, 4u), un(v, 4u, 4u), un(v, 8u, 4u), un(v, 12u, 4u)); }
        case 16u, 55u { return vec4f(un(v, 0u, 11u), un(v, 11u, 11u), un(v, 22u, 10u), 0.0); }
        case 17u, 56u { return vec4f(un(v, 0u, 10u), un(v, 10u, 11u), un(v, 21u, 11u), 0.0); }
        case 18u, 51u { return dxt_color(b.xy, n, false); }
        case 19u, 52u { return vec4f(dxt_color(b.zw, n, true).xyz, f32(nibble(b.xy, n)) / 15.0); }
        case 20u, 53u { return vec4f(dxt_color(b.zw, n, true).xyz, dxt_channel(b.xy, n)); }
        case 22u { return vec4f(from_depth24(v >> 8u), un(v, 0u, 8u), 0.0, 0.0); }
        case 23u { return vec4f(from_20e4(v >> 8u), un(v, 0u, 8u), 0.0, 0.0); }
        case 24u { return vec4f(un(v, 0u, 16u), 0.0, 0.0, 0.0); }
        case 25u { return vec4f(un(v, 0u, 16u), un(v, 16u, 16u), 0.0, 0.0); }
        case 26u { return vec4f(un(v, 0u, 16u), un(v, 16u, 16u), un(b.y, 0u, 16u), un(b.y, 16u, 16u)); }
        case 27u, 30u { return vec4f(half(v), 0.0, 0.0, 0.0); }
        case 13u, 28u, 31u { return vec4f(half(v), half(v >> 16u), 0.0, 0.0); }
        case 21u, 29u, 32u { return vec4f(half(v), half(v >> 16u), half(b.y), half(b.y >> 16u)); }
        case 33u { return vec4f(f32(v) / 4294967295.0, 0.0, 0.0, 0.0); }
        case 34u { return vec4f(vec2f(b.xy) / 4294967295.0, 0.0, 0.0); }
        case 35u { return vec4f(b) / 4294967295.0; }
        case 36u { return vec4f(bitcast<f32>(v), 0.0, 0.0, 0.0); }
        case 37u { return vec4f(bitcast<vec2f>(b.xy), 0.0, 0.0); }
        case 38u { return bitcast<vec4f>(b); }
        case 49u { return vec4f(dxt_channel(b.xy, n), dxt_channel(b.zw, n), 0.0, 0.0); }
        case 58u { return vec4f(f32(nibble(b.xy, n)) / 15.0, 0.0, 0.0, 0.0); }
        case 59u { return vec4f(dxt_channel(b.xy, n), 0.0, 0.0, 0.0); }
        case 60u {
            var k = array(0.0, 1.0, 1.0 / 3.0, 2.0 / 3.0);
            let t = k[b.y >> (2u * n) & 3u];
            return vec4f(mix(un(v, 0u, 8u), un(v, 16u, 8u), t), mix(un(v, 8u, 8u), un(v, 24u, 8u), t), 0.0, 0.0);
        }
        case 61u { let k = nibble(b.xy, n); return vec4f((vec4u(k) >> vec4u(0u, 1u, 2u, 3u)) & vec4u(1u)); }
        default { return vec4f(); }
    }
}

fn convert(v: f32, n: u32, how: u32) -> f32 {
    if n == 0u { return v; }
    let top = pow(2.0, f32(n)) - 1.0;
    // Back to the integer, which v only comes close to.
    let raw = select(v * top, round(v * top), n <= 16u);
    switch how {
        case 1u {
            let middle = pow(2.0, f32(n - 1u)) - 1.0;
            let s = select(raw, raw - top - 1.0, raw > middle);
            if l.integer != 0u { return s; }
            if l.no_zero != 0u { return (2.0 * s + 1.0) / top; }
            return max(s / middle, -1.0);
        }
        case 2u { return 2.0 * v - 1.0; }
        case 3u { return from_gamma(v); }
        default { return select(v, raw, l.integer != 0u); }
    }
}

@compute @workgroup_size(8, 8)
fn level(@builtin(global_invocation_id) id: vec3u) {
    if any(id >= l.size) { return; }
    let p = id.xy + l.tail;
    let b = p >> l.block.xy;
    var at = 0u;
    if l.tiled == 0u {
        let row = ((l.pitch << l.block.z) + 255u) & ~255u;
        at = b.y * row + (b.x << l.block.z) + id.z * l.slice;
    } else if l.volume != 0u {
        at = tiled_3d(b.x, b.y, id.z, l.pitch, l.height, l.block.z);
    } else {
        at = tiled_2d(b.x, b.y, l.pitch, l.block.z) + id.z * l.slice;
    }
    at = (l.base + at) & 0x1FFFFFFFu;
    var words = vec4u();
    for (var n = 0u; n < max(1u << l.block.z >> 2u, 1u); n++) {
        words[n] = swap(mem[(at >> 2u) + n], l.endian);
    }
    if l.block.z < 2u { words.x >>= 8u * (at & 3u); }
    let inside = p & ((vec2u(1u) << l.block.xy) - 1u);
    var v = decode(words, inside.x, inside.y);
    if l.components == 1u { v = v.xxxx; }
    if l.components == 2u { v = v.xyyy; }
    if l.components == 3u { v = v.xyzz; }
    let out = vec4f(
        convert(v.x, l.widths.x, l.signs.x), convert(v.y, l.widths.y, l.signs.y),
        convert(v.z, l.widths.z, l.signs.z), convert(v.w, l.widths.w, l.signs.w));
    textureStore(target_, PLACE, out);
}
