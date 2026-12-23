// Pixel formats and memory layouts, as in format.rs, fetch.rs and edram.rs.

const MAX = 3.40282347e+38f;

fn swap(v: u32, mode: u32) -> u32 {
    switch mode {
        case 1u { return (v & 0x00FF00FFu) << 8u | (v >> 8u) & 0x00FF00FFu; }
        case 2u { let h = v << 16u | v >> 16u; return (h & 0x00FF00FFu) << 8u | (h >> 8u) & 0x00FF00FFu; }
        case 3u { return v << 16u | v >> 16u; }
        default { return v; }
    }
}

fn un(v: u32, at: u32, n: u32) -> f32 {
    return f32(extractBits(v, at, n)) / f32((1u << n) - 1u);
}

fn half(v: u32) -> f32 {
    let e = v >> 10u & 31u;
    let m = v & 0x3FFu;
    var mag = f32(m) * 5.9604644775390625e-8;
    if e != 0u { mag = bitcast<f32>((e + 112u) << 23u | m << 13u); }
    return bitcast<f32>(bitcast<u32>(mag) | (v & 0x8000u) << 16u);
}

fn pow2(e: i32) -> f32 {
    return bitcast<f32>(u32(clamp(e, -126, 127) + 127) << 23u);
}

// Unsigned small float with `m` mantissa and `e` exponent bits.
fn small(a: f32, m: u32, e: u32, bias: i32) -> u32 {
    if !(a > 0.0) { return 0u; }
    let exp = max(i32(bitcast<u32>(a) >> 23u & 255u) - 127, 1 - bias);
    let scaled = u32(round(a * pow2(i32(m) - exp)));
    return min((u32(max(exp + bias - 1, 0)) << m) + scaled, (1u << (m + e)) - 1u);
}

fn to_half(v: f32) -> u32 {
    return bitcast<u32>(v) >> 16u & 0x8000u | small(abs(v), 10u, 5u, 15);
}

fn from_7e3(v: u32) -> f32 {
    let e = v >> 7u & 7u;
    let m = f32(v & 0x7Fu) / 128.0;
    if e == 0u { return m * 0.25; }
    return (1.0 + m) * pow2(i32(e) - 3);
}

fn from_20e4(v: u32) -> f32 {
    let e = v >> 20u & 15u;
    let m = f32(v & 0xFFFFFu) / 1048576.0;
    if e == 0u { return m * 6.103515625e-5; }
    return (1.0 + m) * pow2(i32(e) - 15);
}

fn from_gamma(v: f32) -> f32 {
    let g = v * 255.0;
    var s = vec2f(8.0, 1024.0);
    if g < 64.0 { s = vec2f(1.0, 0.0); } else if g < 96.0 { s = vec2f(2.0, 64.0); } else if g < 192.0 { s = vec2f(4.0, 256.0); }
    let l = g * s.x - s.y;
    return (l + floor(l * s.x / 1024.0)) / 1023.0;
}

fn to_gamma(v: f32) -> f32 {
    var l = clamp(v, 0.0, 1.0) * 1023.0;
    var s = vec2f(8.0, 1024.0);
    if l < 64.0 { s = vec2f(1.0, 0.0); } else if l < 128.0 { s = vec2f(2.0, 64.0); } else if l < 514.0 { s = vec2f(4.0, 256.0); }
    if s.x > 2.0 { l = l / (1.0 + s.x / 1024.0); }
    return min((l + s.y) / s.x / 255.0, 1.0);
}

fn put(v: f32, n: u32) -> u32 {
    return u32(floor(clamp(v, 0.0, 1.0) * f32((1u << n) - 1u) + 0.5));
}

fn put_signed(v: f32) -> u32 {
    let i = clamp(v / 32.0 * 32767.0, -32767.0, 32767.0);
    return u32(i32(sign(i) * floor(abs(i) + 0.5))) & 0xFFFFu;
}

fn fixed(v: u32, at: u32) -> f32 {
    return max(f32(extractBits(bitcast<i32>(v), at, 16u)) / 32767.0, -1.0) * 32.0;
}

// Render target words.
fn load_target(format: u32, v: vec2u) -> vec4f {
    let a = v.x;
    let b = v.y;
    switch format {
        case 0u { return vec4f(un(a, 0u, 8u), un(a, 8u, 8u), un(a, 16u, 8u), un(a, 24u, 8u)); }
        case 1u { return vec4f(from_gamma(un(a, 0u, 8u)), from_gamma(un(a, 8u, 8u)), from_gamma(un(a, 16u, 8u)), un(a, 24u, 8u)); }
        case 2u, 10u { return vec4f(un(a, 0u, 10u), un(a, 10u, 10u), un(a, 20u, 10u), un(a, 30u, 2u)); }
        case 3u, 12u { return vec4f(from_7e3(a & 0x3FFu), from_7e3(a >> 10u & 0x3FFu), from_7e3(a >> 20u & 0x3FFu), un(a, 30u, 2u)); }
        case 4u { return vec4f(fixed(a, 0u), fixed(a, 16u), 0.0, 1.0); }
        case 5u { return vec4f(fixed(a, 0u), fixed(a, 16u), fixed(b, 0u), fixed(b, 16u)); }
        case 6u { return vec4f(half(a), half(a >> 16u), 0.0, 1.0); }
        case 7u { return vec4f(half(a), half(a >> 16u), half(b), half(b >> 16u)); }
        case 14u { return vec4f(bitcast<f32>(a), 0.0, 0.0, 1.0); }
        case 15u { return vec4f(bitcast<f32>(a), bitcast<f32>(b), 0.0, 1.0); }
        default { return vec4f(); }
    }
}

fn store_target(format: u32, c: vec4f) -> vec2u {
    switch format {
        case 0u { return vec2u(put(c.x, 8u) | put(c.y, 8u) << 8u | put(c.z, 8u) << 16u | put(c.w, 8u) << 24u, 0u); }
        case 1u { return vec2u(put(to_gamma(c.x), 8u) | put(to_gamma(c.y), 8u) << 8u | put(to_gamma(c.z), 8u) << 16u | put(c.w, 8u) << 24u, 0u); }
        case 2u, 10u { return vec2u(put(c.x, 10u) | put(c.y, 10u) << 10u | put(c.z, 10u) << 20u | put(c.w, 2u) << 30u, 0u); }
        case 3u, 12u { return vec2u(small(c.x, 7u, 3u, 3) | small(c.y, 7u, 3u, 3) << 10u | small(c.z, 7u, 3u, 3) << 20u | put(c.w, 2u) << 30u, 0u); }
        case 4u { return vec2u(put_signed(c.x) | put_signed(c.y) << 16u, 0u); }
        case 5u { return vec2u(put_signed(c.x) | put_signed(c.y) << 16u, put_signed(c.z) | put_signed(c.w) << 16u); }
        case 6u { return vec2u(to_half(c.x) | to_half(c.y) << 16u, 0u); }
        case 7u { return vec2u(to_half(c.x) | to_half(c.y) << 16u, to_half(c.z) | to_half(c.w) << 16u); }
        case 14u { return vec2u(bitcast<u32>(c.x), 0u); }
        case 15u { return vec2u(bitcast<u32>(c.x), bitcast<u32>(c.y)); }
        default { return vec2u(); }
    }
}

fn tiled_2d(x: u32, y: u32, pitch: u32, log2: u32) -> u32 {
    let outer = ((x >> 5u) + (y >> 5u) * (pitch >> 5u)) << (log2 + 7u);
    let inner = ((x & 7u) + ((y & 0xEu) << 2u)) << log2;
    let at = outer + ((inner & ~15u) << 1u) + (inner & 15u) + ((y & 1u) << 4u);
    let bank = (((y & 8u) >> 2u) + (x >> 3u)) & 3u;
    return ((at & ~0x1FFu) << 3u) + ((y & 16u) << 7u) + ((at & 0x1C0u) << 2u) + (bank << 6u) + (at & 0x3Fu);
}

fn tiled_3d(x: u32, y: u32, z: u32, pitch: u32, height: u32, log2: u32) -> u32 {
    let row = ((y >> 4u) + (z >> 2u) * (height >> 4u)) * (pitch >> 5u);
    let outer = (((x >> 5u) + row) << (log2 + 6u) & 0xFFFFFFFu) << 1u;
    let inner = ((x & 7u) + ((y & 6u) << 2u)) << (log2 + 6u) >> 6u;
    let bank = ((y >> 3u) + (z >> 2u)) & 1u;
    let pipe = bank + ((((x >> 3u) + (bank << 1u)) & 3u) << 1u);
    let at = ((outer + (inner & ~15u)) << 1u) + (inner & 15u) + ((z & 3u) << (log2 + 6u)) + ((y & 1u) << 4u);
    var out = (pipe & 1u) << 3u;
    out += at >> 6u & 7u;
    out <<= 3u;
    out += pipe & ~1u;
    out <<= 2u;
    out += at & ~0x1FFu;
    out <<= 3u;
    return out + (at & 63u);
}

struct Surface {
    base: u32,
    // Row length in tiles.
    pitch: u32,
    // 32-bit words per sample.
    words: u32,
    depth: u32,
    format: u32,
    // log2 samples in x and y.
    msaa_x: u32,
    msaa_y: u32,
    // Row length in samples.
    width: u32,
}

fn tile_of(s: Surface, x: u32, y: u32) -> u32 {
    return (s.base + y / 16u * s.pitch + x * s.words / 80u) % 2048u;
}

fn word_of(s: Surface, x: u32, y: u32) -> u32 {
    let col = (x * s.words % 80u + s.depth * 40u) % 80u;
    return tile_of(s, x, y) * 1280u + y % 16u * 80u + col;
}

// Where guest sample `n` of a pixel is, in samples.
fn sample_at(s: Surface, p: vec2u, n: u32) -> vec2u {
    return vec2u((p.x << s.msaa_x) + (n & ((1u << s.msaa_x) - 1u)), (p.y << s.msaa_y) + (n >> s.msaa_x));
}

// The host sample in the place of guest sample `n`, and the other way
// around: with two samples the host has the lower one first.
fn host_sample(s: Surface, n: u32) -> u32 {
    return select(n, n ^ 1u, s.msaa_x + s.msaa_y == 1u);
}

// v / 0xFFFFFF, rounded right, which is always one step above v / 0x1000000.
// Floating point would do for this if drivers did not rearrange it.
fn from_depth24(v: u32) -> f32 {
    return bitcast<f32>(bitcast<u32>(f32(v) * 5.9604644775390625e-8) + u32(v != 0u));
}

// A 24-bit depth from the float the host makes of it.
fn depth24(z: f32) -> u32 {
    let k = u32(z * 16777216.0);
    return k - u32(z >= 0.5);
}
